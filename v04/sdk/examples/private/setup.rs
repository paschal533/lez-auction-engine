//! What the private bid needs before it starts: the engine on the session's fixtures, a funded
//! holder whose stablecoin and native money are shielded into the bidder's key set (its private
//! account `P` and its holding `H`), and an owner's position liquidated as auction 0.
//!
//! The holder is a public account that pays its own shield fees; the shields are proved and sent
//! by the SDK's live prover like every other private transaction of the stage.

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use engine_core::actors::{config_actor, record_actor};
use engine_core::state::LiquidationRecordState;
use lee::{AccountId, Actor, native_token};
use mock_host_core::is_unsafe;
use sdk::{
    Deployment, InitArgs, LiquidateArgs,
    private::{Asset, PrivateAccount, PrivateFee, PrivatePlan},
    session::{
        Live, MIN_CR_RAY, RAY, Res, Setup, Signer, clock, plan,
        private::{PrivateSent, Prover},
    },
};
use token_core::{TokenMsg, holding_seed};

/// The engine config's salt.
const SALT: u64 = 1;
/// The liquidated position (the slice's scenario): collateral 500,000, debt 600,000.
pub const COLLATERAL: u128 = 500_000;
pub const DEBT: u128 = 600_000;
/// What the holder's own position mints it, and what it shields of that.
const HOLDER_FUNDS: u128 = 1_000_000;
pub const SHIELDED: u128 = 300_000;
/// The native money the payer gives the holder, and what the holder shields of it: enough for
/// the deshields' in-proof fees, `F`'s fees and the native reshield's fee, at the base fees of
/// `networks/local.json` (a few million each).
const HOLDER_NATIVE: u128 = 1_200_000_000;
pub const SHIELDED_NATIVE: u128 = 1_000_000_000;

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
    let keeper = live.signer("keeper");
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

/// The holder: its own position mints it stablecoin, the payer gives it native money, and it
/// shields [`SHIELDED_NATIVE`] into `P` and [`SHIELDED`] stablecoin into `P`'s holding `H`.
/// Returns the two shields.
pub async fn shield(
    live: &mut Live,
    s: &Setup,
    d: &Deployment,
    prover: &mut Prover,
) -> Res<[PrivateSent; 2]> {
    let holder = live.signer("holder");
    s.open_position(live, &holder, HOLDER_FUNDS, HOLDER_FUNDS)
        .await?;
    let (payer, to) = (
        Actor::native_balance(live.payer),
        Actor::native_balance(holder.account),
    );
    let transfer = native_token::Message::Transfer {
        to: holder.account,
        amount: HOLDER_NATIVE,
    };
    let pl = plan(payer, vec![payer, to], vec![payer], vec![], &transfer)?;
    // The payer's balance falls by the transfer as well as the fee.
    live.run_moving("native: fund holder", &pl, HOLDER_NATIVE)
        .await?;

    let p = prover.keys().account();
    let native = Actor::native_balance(holder.account);
    let native_shield = PrivatePlan {
        asset: Asset::Native,
        root: native,
        message: borsh::to_vec(&native_token::Message::Transfer {
            to: p,
            amount: SHIELDED_NATIVE,
        })?,
        public: vec![native],
        signer_marks: vec![native],
        signers: vec![holder.account],
        evidence: Vec::new(),
        admitted: None,
        private: vec![PrivateAccount::Regular {
            account: p,
            signer_programs: Vec::new(),
            openings: Vec::new(),
        }],
        presented: Vec::new(),
        promoted: vec![Actor::native_balance(p)],
        fee: PrivateFee::Declared {
            payer: holder.account,
        },
    };
    let native_sent = prover
        .send(
            &live.client,
            live.wallet(),
            &native_shield,
            Some(&holder.key),
        )
        .await
        .map_err(|err| format!("the native shield: {err}"))?;

    let (token, sdef) = (d.token, d.stable_def);
    let h = prover.keys().holding(token, p, sdef);
    let proxy = Actor::new(holder.account, token);
    let from = d.holding_of(holder.account, sdef);
    let token_shield = PrivatePlan {
        asset: Asset::Stable,
        root: proxy,
        message: borsh::to_vec(&TokenMsg::TransferHeld {
            definition: sdef,
            from_holding: from.account_id,
            to: p,
            to_holding: h,
            amount: SHIELDED,
        })?,
        public: vec![proxy, from],
        signer_marks: vec![proxy],
        signers: vec![holder.account],
        evidence: Vec::new(),
        admitted: None,
        private: vec![PrivateAccount::Holding {
            address: h,
            holder: p,
            binding: (token, holding_seed(p, sdef)),
            openings: Vec::new(),
        }],
        presented: Vec::new(),
        promoted: Vec::new(),
        fee: PrivateFee::Declared {
            payer: holder.account,
        },
    };
    let token_sent = prover
        .send(
            &live.client,
            live.wallet(),
            &token_shield,
            Some(&holder.key),
        )
        .await
        .map_err(|err| format!("the stablecoin shield: {err}"))?;
    let shielded = prover.notes().holding(h, token)?.map(|held| held.balance);
    if prover.notes().native(p)? != SHIELDED_NATIVE || shielded != Some(SHIELDED) {
        return Err("the shields did not leave what they moved in the key set's notes".into());
    }
    Ok([native_sent, token_sent])
}
