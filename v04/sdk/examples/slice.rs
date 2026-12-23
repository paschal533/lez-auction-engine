//! The liquidation slice end to end on a live LEZ v0.4.1 sequencer, through the SDK:
//! `init → set collateral → open an unsafe position (mock host) → liquidate → partial bid →
//! final bid → claim leftover`, printing each transaction's hash, simulated cycles, declared
//! `gas_limit` and the fee charged (the payer's balance before and after), and asserting the end
//! state (auction `Settled`, auction vault empty after the claim).
//!
//! Driven by `v04/scripts/e2e.sh`, which deploys the guests and sets:
//! - `SEQUENCER_URL` (default `http://127.0.0.1:3040`);
//! - `TOKEN_PROGRAM`, `ORACLE_PROGRAM`, `HOST_PROGRAM`, `RELAY_PROGRAM`, `ENGINE_PROGRAM`: the
//!   deployed program accounts (the loader's header accounts);
//! - `PAYER`: the fee payer, whose key the wallet (`LEE_WALLET_HOME_DIR`) holds;
//! - optional `RUN_TAG` (fresh actor keys per tag), `SLACK_MS` (the config's clock slack),
//!   `CLOCK_GRANULARITY_MS` (the config's clock granularity, default 1 000 ms) and
//!   `TIMED_RESENDS` (how often `Liquidate` or a `Bid` that reverted on its time claim is sent
//!   again with a fresh claim, default 0).
//!
//! Every other actor (admin, host params, token definitions, owners, keeper, bidder) signs with a
//! key derived from `RUN_TAG` and its label; only the payer pays fees. The token is upstream's
//! (ADR-089): an account is the holding of one definition, so the owner and the keeper hold the
//! collateral in their own accounts, and the bidder pays stablecoin from one account and is paid
//! collateral at another (`sdk::session::Bidder`).

//!
//! The session, signers and token/oracle/host fixtures are `sdk::session`'s, shared with
//! `examples/system.rs`.

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use engine_core::{
    actors::record_actor,
    state::{AuctionPhase, AuctionState, LiquidationRecordState},
};
use lee::AccountId;
use mock_host_core::is_unsafe;
use sdk::{
    BidArgs, Deployment, InitArgs, LiquidateArgs,
    session::{Live, MIN_CR_RAY, Programs, RAY, Res, Setup, clock, print_summary},
};
use sequencer_service_rpc::RpcClient as _;

/// The oracle price the run starts at.
const SAFE_PRICE_RAY: u128 = 2 * RAY;
const SALT: u64 = 1;
/// The scenario of `harness/tests/cycles.rs` (CYCLES.md): collateral 500_000, debt 600_000,
/// redemption price and oracle 0.5.
const COLLATERAL: u128 = 500_000;
const DEBT: u128 = 600_000;
const PARTIAL: u128 = 100_000;
const TARGET: u128 = 660_000;
const FUNDS: u128 = 1_000_000;

/// The factor of `debt / collateral` published as the unsafe price (the harness's
/// `SCENARIO_PRICE_FACTOR_RAY`).
const SCENARIO_PRICE_FACTOR_RAY: u128 = RAY * 3 / 4;

/// The price at which `(collateral, debt)` is unsafe at [`MIN_CR_RAY`]: the scenario factor, or,
/// if that leaves the position safe, a price 25 % past the threshold.
fn unsafe_price(collateral: u128, debt: u128) -> Res<u128> {
    let scenario = debt
        .checked_mul(SCENARIO_PRICE_FACTOR_RAY)
        .and_then(|scaled| scaled.checked_div(collateral))
        .ok_or("unsafe price overflows")?
        .max(1);
    let price = if is_unsafe(collateral, debt, scenario, MIN_CR_RAY) {
        scenario
    } else {
        let required = debt
            .checked_mul(MIN_CR_RAY)
            .and_then(|needed| needed.checked_div(RAY))
            .filter(|required| *required > 0)
            .ok_or("unsafe price overflows")?;
        collateral
            .checked_mul(RAY)
            .map(|scaled| scaled.div_ceil(required))
            .and_then(|threshold| threshold.checked_mul(5))
            .and_then(|raised| raised.checked_div(4))
            .and_then(|raised| raised.checked_add(1))
            .ok_or("unsafe price overflows")?
    };
    if !is_unsafe(collateral, debt, price, MIN_CR_RAY) {
        return Err("the position is not unsafe at the published price".into());
    }
    Ok(price)
}

/// `Init`, `SetCollateral` and the host bound to the config actor.
async fn engine_up(live: &mut Live, s: &Setup, slack_ms: u64) -> Res<Deployment> {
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

    let config = engine_core::actors::config_actor(s.p.engine, admin.account, SALT);
    let snapshot = live.snapshot(&[config.account_id]).await?;
    let d = Deployment::load(&snapshot, s.p.engine, config.account_id)?;
    let now = live.claim_ms().await?;
    let set = sdk::plan_set_collateral(
        &d,
        s.collateral_def,
        CollateralArgs::defaults_for_tests(),
        now,
    )?;
    live.run("engine: SetCollateral", &set).await?;
    s.bind(live, d.config).await?;
    Ok(d)
}

/// The record's auction count for `position`: the nonce the next liquidation must name.
async fn next_nonce(live: &Live, d: &Deployment, position: AccountId) -> Res<u64> {
    let record = record_actor(d.engine, d.config.account_id, position);
    Ok(match live.raw_state(record).await? {
        None => 0,
        Some(bytes) => {
            LiquidationRecordState::decode(&bytes)
                .ok_or("the record does not decode")?
                .count
        }
    })
}

async fn auction_state(
    live: &Live,
    d: &Deployment,
    position: AccountId,
    nonce: u64,
) -> Res<AuctionState> {
    let bytes = live
        .raw_state(d.auction(position, nonce))
        .await?
        .ok_or("no auction state")?;
    Ok(AuctionState::decode(&bytes).ok_or("the auction does not decode")?)
}

/// Liquidate, two bids and the leftover claim; asserts the end state.
async fn auction(live: &mut Live, s: &Setup, d: &Deployment, slack_ms: u64) -> Res<()> {
    let owner = live.signer("owner");
    let position = s.open_position(live, &owner, COLLATERAL, DEBT).await?;
    let unsafe_price = unsafe_price(COLLATERAL, DEBT)?;
    s.publish(live, "oracle: unsafe price", unsafe_price)
        .await?;
    s.publish(live, "oracle: price 0.5", RAY / 2).await?;

    // The keeper's own account is the collateral holding its reward is paid to.
    let keeper = live.signer("keeper");
    s.ensure_holding(live, &keeper, s.collateral_def).await?;
    let nonce = next_nonce(live, d, position).await?;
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

    let bidder = s.fund_bidder(live, "bidder", FUNDS).await?;
    for (label, max_debt_in) in [
        ("engine: Bid (partial)", PARTIAL),
        ("engine: Bid (final)", TARGET),
    ] {
        let bid_at = |now_ms| {
            let args = BidArgs {
                bidder: bidder.payer.account,
                collateral_to: bidder.collateral_to,
                collateral_def: s.collateral_def,
                position,
                nonce,
                max_debt_in,
                min_collateral_out: 0,
                now_ms,
            };
            sdk::plan_bid(d, &args)
        };
        live.run_timed(label, slack_ms, bid_at).await?;
    }
    let settled = auction_state(live, d, position, nonce).await?;
    if settled.phase != AuctionPhase::Settled {
        return Err(format!("auction phase {:?}, expected Settled", settled.phase).into());
    }
    if settled.leftover_claimable == 0 {
        return Err("no leftover to claim".into());
    }

    let claim = sdk::plan_claim_leftover(d, (owner.account, owner.account), position, nonce)?;
    live.run("engine: ClaimLeftover", &claim).await?;
    let vault = live
        .balance(d.vault(position, nonce), s.collateral_def)
        .await?;
    // The owner deposited all it was funded with, so its own account holds the leftover alone.
    let owner_got = live
        .balance(d.holding(owner.account), s.collateral_def)
        .await?;
    let claimed = auction_state(live, d, position, nonce).await?;
    println!(
        "auction: Settled, debt_raised {}, penalty_raised {}, collateral_sold {}, leftover {} claimed by the owner; vault {vault}",
        claimed.debt_raised,
        claimed.penalty_raised,
        claimed.collateral_sold,
        claimed.leftover_claimed
    );
    if vault != 0
        || owner_got != settled.leftover_claimable
        || claimed.leftover_claimed != settled.leftover_claimable
    {
        return Err(format!(
            "after the claim: vault {vault}, owner {owner_got}, claimed {} of {}",
            claimed.leftover_claimed, settled.leftover_claimable
        )
        .into());
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Res<()> {
    let programs = Programs::from_env()?;
    let slack_ms = sdk::session::slack_ms_from_env()?;
    let tag = std::env::var("RUN_TAG").unwrap_or_else(|_| "slice".into());
    let granularity_ms = sdk::session::clock_granularity_ms_from_env()?;
    let mut live = Live::connect(tag, granularity_ms)?;
    println!(
        "payer {} balance {}",
        live.payer,
        live.client.get_account_balance(live.payer).await?
    );
    println!(
        "head clock {} ms, slack {slack_ms} ms, clock granularity {granularity_ms} ms",
        live.now_ms().await?
    );
    let first_price = ("oracle: safe price", SAFE_PRICE_RAY);
    let setup = Setup::deploy(&mut live, programs, first_price).await?;
    let d = engine_up(&mut live, &setup, slack_ms).await?;
    let outcome = auction(&mut live, &setup, &d, slack_ms).await;
    print_summary(&live.rows);
    outcome?;
    println!("slice complete");
    Ok(())
}
