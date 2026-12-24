//! What the private bid needs before it starts: the engine on the session's fixtures, a funded
//! holder whose native money and stablecoin are shielded into the bidder's private account `P`,
//! and an owner's position liquidated as auction 0.
//!
//! The holder is a public account that pays its own shield fees. Between its two shields `P`
//! makes itself a stablecoin holding, which upstream's token wants before it can be paid. All
//! three are proved and sent by the SDK's live prover like every other private transaction of the
//! stage.

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use engine_core::actors::{config_actor, record_actor};
use engine_core::state::LiquidationRecordState;
use lee::{AccountId, Actor, native_token};
use mock_host_core::is_unsafe;
use sdk::{
    Deployment, InitArgs, LiquidateArgs,
    private::{
        Asset, Entry, InboxFee, PrivateAccount, PrivateFee, PrivateKeys, PrivatePlan, Role,
        plan_open_private,
    },
    session::{
        Live, MIN_CR_RAY, RAY, Res, Setup, Signer, clock, plan,
        private::{PrivateSent, Prover, fee_inbox},
    },
};
use upstream_token_core::Message;

use crate::shared::fresh;

/// The engine config's salt.
const SALT: u64 = 1;
/// The liquidated position (the slice's scenario): collateral 500,000, debt 600,000.
pub const COLLATERAL: u128 = 500_000;
pub const DEBT: u128 = 600_000;
/// What the holder's own position mints it, and what it shields of that.
const HOLDER_FUNDS: u128 = 1_000_000;
pub const SHIELDED: u128 = 300_000;
/// Native money for the bidder: what the payer gives the holder, and what the holder shields of
/// it, the rest being for the holder's own two fees.
#[derive(Debug, Clone, Copy)]
pub struct Native {
    pub given: u128,
    pub shielded: u128,
}

/// `Init`, `SetCollateral` and the host bound to the config actor.
pub async fn engine_up(live: &mut Live, s: &Setup, slack_ms: u64) -> Res<Deployment> {
    let admin = live.signer("admin");
    let args = InitArgs {
        salt: SALT,
        params: EngineParamsArgs::defaults_for_tests(),
        host: s.params,
        token: s.p.token,
        stable_def: s.stable_def,
        oracle: s.oracle,
        clock: clock(),
        slack_ms,
        ref_oracle: None,
        protocol_genesis: None,
        ext: risk_core::EngineExtArgs::legacy(),
        clock_granularity_ms: live.clock_granularity_ms,
        host_kind: sdk::HostKind::Mock,
    };
    let init = sdk::plan_init(s.p.engine, admin.account, args)?;
    live.run("engine: Init", &init).await?;
    let config = config_actor(s.p.engine, admin.account, SALT);
    let snapshot = live.snapshot(&[config.account_id]).await?;
    let d = Deployment::load(&snapshot, s.p.engine, config.account_id)?;
    let set_at = |now_ms| {
        let collateral = CollateralArgs::defaults_for_tests();
        sdk::plan_set_collateral(&d, s.collateral_def, collateral, now_ms)
    };
    live.run_timed("engine: SetCollateral", slack_ms, set_at)
        .await?;
    s.bind(live, d.config).await?;
    Ok(d)
}

/// The owner's position, opened at the safe price.
pub async fn open_owner(live: &mut Live, s: &Setup) -> Res<(Signer, AccountId)> {
    let owner = live.signer("owner");
    let position = s.open_position(live, &owner, COLLATERAL, DEBT).await?;
    Ok((owner, position))
}

/// The unsafe price, then 0.5, then the keeper liquidates `owner`'s position. Returns the
/// auction's nonce.
pub async fn liquidate(
    live: &mut Live,
    s: &Setup,
    d: &Deployment,
    owner: &Signer,
    position: AccountId,
    slack_ms: u64,
) -> Res<u64> {
    // The slice's scenario price, `debt / collateral * 3/4`.
    let price = DEBT
        .checked_mul(RAY)
        .and_then(|scaled| scaled.checked_mul(3))
        .and_then(|scaled| scaled.checked_div(4))
        .and_then(|scaled| scaled.checked_div(COLLATERAL))
        .ok_or("the unsafe price overflows")?;
    if !is_unsafe(COLLATERAL, DEBT, price, MIN_CR_RAY) {
        return Err("the position is not unsafe at the scenario price".into());
    }
    s.publish(live, "oracle: unsafe price", price).await?;
    s.publish(live, "oracle: price 0.5", RAY / 2).await?;
    let record = record_actor(d.engine, d.config.account_id, position);
    let nonce = match live.raw_state(record).await? {
        None => 0,
        Some(bytes) => {
            LiquidationRecordState::decode(&bytes)
                .ok_or("the record does not decode")?
                .count
        }
    };
    // The keeper's own account is the collateral holding its reward is paid to.
    let keeper = live.signer("keeper");
    s.ensure_holding(live, &keeper, s.collateral_def).await?;
    let host_actors = s.seized_actors(owner.account);
    let liquidate_at = |now_ms| {
        let args = LiquidateArgs {
            keeper: keeper.account,
            collateral_def: s.collateral_def,
            position,
            nonce,
            now_ms,
        };
        sdk::plan_liquidate(d, &args, &host_actors)
    };
    live.run_timed("engine: Liquidate", slack_ms, liquidate_at)
        .await?;
    Ok(nonce)
}

/// A shield from `holder`: `message` at its actor `from`, whose credit reaches `p` at `to` inside
/// the proof, signed and paid by the holder.
fn shield_plan(
    asset: Asset,
    holder: AccountId,
    p: AccountId,
    (from, to): (Actor, Actor),
    message: Vec<u8>,
) -> PrivatePlan {
    PrivatePlan {
        asset,
        entry: Entry::Call { to: from, message },
        public: vec![from],
        signer_marks: vec![from],
        signers: vec![holder],
        private_signers: Vec::new(),
        evidence: Vec::new(),
        admitted: None,
        private: vec![PrivateAccount {
            account: p,
            role: Role::IsPaid,
            openings: Vec::new(),
        }],
        also_claimed: Vec::new(),
        presented: Vec::new(),
        promoted: vec![to],
        bound: Vec::new(),
        fee: PrivateFee::Declared { payer: holder },
    }
}

/// The holder's own account is minted stablecoin by a position of its own and gets native money
/// from the payer; it shields `money.shielded` and [`SHIELDED`] stablecoin into `P`, which
/// opens its stablecoin holding in between. Returns the three transactions.
pub async fn shield(
    live: &mut Live,
    s: &Setup,
    d: &Deployment,
    (prover, keys): (&mut Prover, &PrivateKeys),
    money: Native,
) -> Res<[PrivateSent; 3]> {
    let holder = live.signer("holder");
    s.fund_stable(live, &holder, "holder/position", HOLDER_FUNDS)
        .await?;
    let (payer, to) = (
        Actor::native_balance(live.payer),
        Actor::native_balance(holder.account),
    );
    let transfer = native_token::Message::Transfer {
        to: holder.account,
        amount: money.given,
    };
    let pl = plan(payer, vec![payer, to], vec![payer], vec![], &transfer)?;
    // The payer's balance falls by the transfer as well as the fee.
    live.run_moving("native: fund holder", &pl, money.given)
        .await?;

    let p = keys.account();
    let message = borsh::to_vec(&native_token::Message::Transfer {
        to: p,
        amount: money.shielded,
    })?;
    let actors = (to, Actor::native_balance(p));
    let native = shield_plan(Asset::Native, holder.account, p, actors, message);
    let (client, wallet) = (live.client.clone(), live.wallet());
    let native_sent = prover
        .send(&client, wallet, &native, Some(&holder.key))
        .await
        .map_err(|err| format!("the native shield: {err}"))?;

    let seed = fresh();
    let open = |amount| {
        let fee = InboxFee {
            inbox: fee_inbox(),
            amount,
        };
        plan_open_private(d, (keys, d.stable_def), keys, &seed, fee)
    };
    let amount = prover
        .price_in_proof(&client, wallet, &open(0)?, None)
        .await?;
    let opened = prover
        .send(&client, wallet, &open(amount)?, None)
        .await
        .map_err(|err| format!("opening P's stablecoin holding: {err}"))?;

    let message = borsh::to_vec(&Message::Transfer {
        to: p,
        amount: SHIELDED,
    })?;
    let actors = (d.holding(holder.account), d.holding(p));
    let stable = shield_plan(Asset::Stable, holder.account, p, actors, message);
    let stable_sent = prover
        .send(&client, wallet, &stable, Some(&holder.key))
        .await
        .map_err(|err| format!("the stablecoin shield: {err}"))?;
    let shielded = prover.notes().holding(p, d.token)?.map(|held| held.balance);
    let native_left = money.shielded.checked_sub(amount);
    if Some(prover.notes().native(p)?) != native_left || shielded != Some(SHIELDED) {
        return Err("the shields did not leave what they moved in P's note".into());
    }
    Ok([native_sent, opened, stable_sent])
}
