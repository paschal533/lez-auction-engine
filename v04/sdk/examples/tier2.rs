//! The Tier 2 risk features end to end on a live LEZ v0.4.1 sequencer, through the SDK (Plan 9
//! Task 12), with the time-compressed values of Plan 9 ruling R9-13 (its spacing raised from 10 s
//! to 40 s, so the window is at most 8 spacings, the ring's capacity) and Plan 10 ruling R10-13
//! (a 30 s grace after an outage of at least 30 s):
//!
//! 1. `Init` (legacy engine params), then `SetCollateral` with the R9-13 `RiskArgs` (window
//!    300_000 ms, spacing 40_000 ms, `min_obs` 3, breaker 2_000 bps, stale window 600_000 ms),
//!    grace 30_000 ms after a gap of at least 30_000 ms, and collateral (`max_oracle_age_ms`
//!    180_000, `max_conf_bps` 100, `band_hi_bps` 15_000).
//! 2. A large unsafe position P1, two tiny ones P2 (the lot-3 case) and P3, and a funded bidder.
//! 3. `Liquidate` P1 is refused during the TWAP warm-up (6070, `TwapUnavailable`): simulated, not
//!    sent. A fresh price is published and observed first, so the refusal is the warm-up and not
//!    a stale feed. Opening the positions outlasts the first price's 180 s age by more than 30 s,
//!    so that observation may open a grace (6072 comes before 6070); the step waits it out.
//! 4. Three prices at least one spacing apart, each with `confidence = price / 200` (50 bps) and
//!    each followed by `ObserveFeed`, so the ring's newest three samples are those prices.
//! 5. `Liquidate` P1 and P2 right after the third `ObserveFeed`.
//! 6. `SetPauseLevel 1`, then a partial bid on P1 fills (level 1 stops liquidations, not bids).
//! 7. No more publishing until the feed is stale (`now + slack > ts + 180_000`); a final bid on P1
//!    fills as a D4 fallback bid at the last-good TWAP and settles the auction. R9-3 makes D4
//!    reachable: 300_000 > 180_000 + (3 - 2) · 40_000, and 600_000 > 180_000. The bid records
//!    when the outage began.
//! 8. `SetPauseLevel 0`, then, at least 30 s after the outage began, a fresh price and
//!    `ObserveFeed`, which opens the grace; `Liquidate` P3 inside it is refused with 6072
//!    (`GracePeriod`): simulated, not sent.
//! 9. A fresh observed price, then, once the grace has ended, `SetCollateral` turns on the health
//!    cap (slope 10_000, floor 500) and a chunk size of 400_000 debt (Plan 11). Three more samples
//!    warm the ring, and P4 (collateral 599_000, debt 600_000: 16 bps under the host's ratio, so
//!    the cap is its floor) is liquidated twice: 400_000 debt, then the remaining 200_000. The
//!    first auction's last discount is the floor (`health_cap ok: 500`), the second auction has
//!    nonce 1 (`chunks ok: nonces 0,1`), and P4 is left at `(0, 0)`.
//! 10. A delayed loosening (Plan 12, `tier2/delay.rs`): `SetEngineParams` raises `loosen_delay_ms`
//!     from 0 to 180_000 (a tightening: instant), `SetPauseLevel 1` applies at once, `SetPauseLevel 0`
//!     queues, `ApplyPending` before the eta is refused with 6080 (`ChangeNotDue`, simulated), and
//!     once the head clock reaches the eta it applies and both stored levels read 0
//!     (`delay ok: queued <eta_ms>, applied at <now_ms>`).
//! 11. `SetPauseLevel 3`: `ClaimLeftover` on P1 and `SettleEmpty` on P2 still run.
//!
//! Prints each transaction's hash, simulated cycles, `gas_limit` and fee, and `tier2 complete` on
//! success; any failed check exits non-zero. Driven by `v04/scripts/e2e.sh` (stage `tier2`, after
//! `system`), with the environment of `examples/slice.rs` (including `SLACK_MS` and
//! `CLOCK_GRANULARITY_MS`) and the optional `TIER2_MAX_AGE_MS`, `TIER2_SPACING_MS`, `TIER2_GRACE_MS`,
//! `TIER2_GRACE_MIN_GAP_MS` (ms) and `TIER2_WAIT_LIMIT_S` (s), which stretch the scenario's timing
//! for a chain with slower blocks (defaults as in the text above; checked before anything is
//! sent). Its keys derive from `RUN_TAG` +
//! `/tier2`, so it never collides with the other stages' configs on the same sequencer.

use std::time::{Duration, Instant};

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use engine_core::{
    check::fail_text,
    state::{AuctionPhase, AuctionState, CollateralState},
};
use lee::{AccountId, Actor};
use mock_host_core::{Position, is_unsafe};
use oracle_core::OracleState;
use risk_core::RiskError;
use sdk::{
    BidArgs, Deployment, InitArgs, LiquidateArgs, Plan, RiskArgs, SdkError,
    live::Wallet,
    session::{
        Live, MIN_CR_RAY, Programs, REDEMPTION_PRICE_RAY, Res, Setup, Signer, clock, env_ms,
        print_summary,
    },
};
use sequencer_service_rpc::RpcClient as _;

#[path = "tier2/delay.rs"]
mod delay;

/// Every publication's price: the redemption price, inside the band and the breaker.
const PRICE_RAY: u128 = REDEMPTION_PRICE_RAY;
/// `confidence = price / 200`: 50 bps, inside `max_conf_bps` 100.
const CONFIDENCE: u128 = PRICE_RAY / 200;
const SALT: u64 = 1;
/// P1: the scenario of `harness/tests/cycles.rs`, collateral 500_000, debt 600_000.
const COLLATERAL: u128 = 500_000;
const DEBT: u128 = 600_000;
/// P1's target: the debt plus the 10 % penalty.
const TARGET: u128 = 660_000;
const PENALTY: u128 = TARGET - DEBT;
/// The level 1 partial bid's coin in.
const PARTIAL: u128 = 100_000;
/// P2: Plan 5's lot-3 case, where the keeper reward takes the whole seizure; P3, refused in the
/// grace, has the same size.
const SMALL_COLLATERAL: u128 = 3;
const SMALL_DEBT: u128 = 10_000;
/// P4 (Plan 11): 16 bps under the host's ratio at the feed's price, so the health cap is its
/// floor.
const P4_COLLATERAL: u128 = 599_000;
const P4_DEBT: u128 = 600_000;
/// The health cap's floor, bps: the last discount of P4's first auction.
const HEALTH_FLOOR_BPS: u16 = 500;
/// The chunk size of step 9: P4's debt of 600_000 is liquidated as 400_000 and 200_000.
const CHUNK_DEBT: u128 = 400_000;
/// The bidder's stablecoin.
const FUNDS: u128 = 1_000_000;
/// How often a wait reads the head clock.
const POLL: Duration = Duration::from_secs(5);
/// The TWAP window, ms: at most 8 spacings, the ring's capacity.
const TWAP_WINDOW_MS: u64 = 300_000;
/// How many spacings the TWAP window may span (the ring's capacity).
const WINDOW_SPACINGS: u64 = 8;
/// Waits that fit one scenario step, in spacings, on top of the max age and the grace (the
/// 4 spacings of waits between the first publication and the last in step 4 and step 9).
const WAIT_SPACINGS: u64 = 4;

/// The scenario's timing, read once from `TIER2_*` variables (milliseconds, `TIER2_WAIT_LIMIT_S`
/// in seconds); the defaults are the R9-13 / R10-13 values for a chain with 15 s blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Timing {
    /// The feed max age, ms (`TIER2_MAX_AGE_MS`, default 180_000).
    max_age_ms: u64,
    /// The sample spacing, ms (`TIER2_SPACING_MS`, default 40_000).
    spacing_ms: u64,
    /// The R10-13 grace, ms: `Liquidate` waits this long after the feed returns from an outage of
    /// at least `grace_min_gap_ms` (`TIER2_GRACE_MS`, default 30_000).
    grace_ms: u64,
    /// The R10-13 shortest outage that opens a grace, ms (`TIER2_GRACE_MIN_GAP_MS`, default
    /// 30_000).
    grace_min_gap_ms: u64,
    /// The longest a wait for the head clock may take, s (`TIER2_WAIT_LIMIT_S`, default 900).
    wait_limit_s: u64,
}

impl Timing {
    /// The timing from the environment, checked before anything is sent.
    fn from_env() -> Res<Self> {
        let timing = Self {
            max_age_ms: env_ms("TIER2_MAX_AGE_MS", 180_000)?,
            spacing_ms: env_ms("TIER2_SPACING_MS", 40_000)?,
            grace_ms: env_ms("TIER2_GRACE_MS", 30_000)?,
            grace_min_gap_ms: env_ms("TIER2_GRACE_MIN_GAP_MS", 30_000)?,
            wait_limit_s: env_ms("TIER2_WAIT_LIMIT_S", 900)?,
        };
        timing.check()?;
        Ok(timing)
    }

    /// The window fits the ring, a feed outlives one spacing, and the wait limit covers the
    /// longest wait of a step. Each failure names the variable to change.
    fn check(&self) -> Res<()> {
        if TWAP_WINDOW_MS > self.spacing_ms.saturating_mul(WINDOW_SPACINGS) {
            return Err(format!(
                "TIER2_SPACING_MS={}: the {TWAP_WINDOW_MS} ms window must be at most \
                 {WINDOW_SPACINGS} spacings",
                self.spacing_ms
            )
            .into());
        }
        if self.max_age_ms <= self.spacing_ms {
            return Err(format!(
                "TIER2_MAX_AGE_MS={} must be greater than TIER2_SPACING_MS={}",
                self.max_age_ms, self.spacing_ms
            )
            .into());
        }
        let needed = self
            .spacing_ms
            .saturating_mul(WAIT_SPACINGS)
            .saturating_add(self.max_age_ms)
            .saturating_add(self.grace_ms);
        if self.wait_limit_s.saturating_mul(1_000) <= needed {
            return Err(format!(
                "TIER2_WAIT_LIMIT_S={} s must exceed TIER2_MAX_AGE_MS + TIER2_GRACE_MS + \
                 {WAIT_SPACINGS} * TIER2_SPACING_MS = {needed} ms",
                self.wait_limit_s
            )
            .into());
        }
        Ok(())
    }

    /// The longest a wait for the head clock may take.
    const fn wait_limit(&self) -> Duration {
        Duration::from_secs(self.wait_limit_s)
    }
}

/// The R9-13 `RiskArgs` with the R10-13 grace.
const fn risk_args(t: &Timing) -> RiskArgs {
    RiskArgs {
        twap_window_ms: TWAP_WINDOW_MS,
        twap_min_spacing_ms: t.spacing_ms,
        twap_min_obs: 3,
        max_spot_twap_dev_bps: 2_000,
        stale_bid_max_age_ms: 600_000,
        grace_ms: t.grace_ms,
        grace_min_gap_ms: t.grace_min_gap_ms,
        ..RiskArgs::legacy()
    }
}

/// [`risk_args`] with the health cap on (slope 10_000, floor [`HEALTH_FLOOR_BPS`]) and chunks of
/// [`CHUNK_DEBT`] (Plan 11).
const fn health_chunk_risk_args(t: &Timing) -> RiskArgs {
    RiskArgs {
        health_slope_bps: 10_000,
        health_floor_bps: HEALTH_FLOOR_BPS,
        max_liquidation_debt: CHUNK_DEBT,
        ..risk_args(t)
    }
}

/// The R9-13 collateral parameters: the test defaults with a 180 s feed max age, a 100 bps
/// confidence bound and a 150 % upper band.
fn collateral_args(t: &Timing) -> CollateralArgs {
    CollateralArgs {
        max_oracle_age_ms: t.max_age_ms,
        max_conf_bps: 100,
        band_hi_bps: 15_000,
        ..CollateralArgs::defaults_for_tests()
    }
}

/// The live session with its fixtures, the deployment and a wallet to simulate refusals with.
struct Run {
    live: Live,
    s: Setup,
    d: Deployment,
    wallet: Wallet,
    slack_ms: u64,
    timing: Timing,
}

/// A position and the signer that owns it.
struct Pos {
    owner: Signer,
    position: AccountId,
}

/// `Init` with the legacy engine params, `SetCollateral` with the R9-13 values and the host
/// bound to the config actor.
async fn engine_up(live: &mut Live, s: &Setup, slack_ms: u64, t: &Timing) -> Res<Deployment> {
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
    };
    let init = sdk::plan_init(s.p.engine, admin.account, args)?;
    live.run("engine: Init", &init).await?;

    let config = engine_core::actors::config_actor(s.p.engine, admin.account, SALT);
    let snapshot = live.snapshot(&[config.account_id]).await?;
    let d = Deployment::load(&snapshot, s.p.engine, config.account_id)?;
    let now = live.claim_ms().await?;
    let set =
        sdk::plan_set_collateral_with(&d, s.collateral_def, collateral_args(t), risk_args(t), now)?;
    live.run("engine: SetCollateral (R9-13)", &set).await?;
    s.bind(live, d.config).await?;
    Ok(d)
}

async fn auction(run: &Run, p: &Pos) -> Res<AuctionState> {
    auction_n(run, p, 0).await
}

/// `p`'s auction `nonce`.
async fn auction_n(run: &Run, p: &Pos, nonce: u64) -> Res<AuctionState> {
    let actor = run.d.auction(p.position, nonce);
    run.live.state(actor, "auction", AuctionState::decode).await
}

async fn collateral(run: &Run) -> Res<CollateralState> {
    let actor = run.d.collateral(run.s.collateral_def);
    run.live
        .state(actor, "collateral", CollateralState::decode)
        .await
}

/// The oracle's newest publish time, ms.
async fn oracle_ts(run: &Run) -> Res<u64> {
    let oracle = run.live.state(run.s.oracle, "oracle", OracleState::decode);
    Ok(oracle.await?.timestamp_ms)
}

/// Waits until the time claim at the head (the head clock rounded down to the config's
/// granularity, what the engine compares with) reaches `at_ms`; returns it.
async fn wait_for_head(run: &Run, at_ms: u64, what: &str) -> Res<u64> {
    let started = Instant::now();
    loop {
        let now = run.live.claim_ms().await?;
        if now >= at_ms {
            return Ok(now);
        }
        if started.elapsed() > run.timing.wait_limit() {
            return Err(format!("{what}: the head clock {now} did not reach {at_ms}").into());
        }
        tokio::time::sleep(POLL).await;
    }
}

/// `label` opens a position unsafe at [`PRICE_RAY`].
async fn open_unsafe(run: &mut Run, label: &str, collateral: u128, debt: u128) -> Res<Pos> {
    if !is_unsafe(collateral, debt, PRICE_RAY, MIN_CR_RAY) {
        return Err(format!("{label}'s position is not unsafe at the price").into());
    }
    let owner = run.live.signer(label);
    let position = run
        .s
        .open_position(&mut run.live, &owner, collateral, debt)
        .await?;
    Ok(Pos { owner, position })
}

/// The positions of step 2 and the funded bidder.
struct Positions {
    p1: Pos,
    p2: Pos,
    p3: Pos,
    bidder: Signer,
}

/// Step 2: P1 (large), P2 (lot 3), P3 (P2's size), and the funded bidder.
async fn open_positions(run: &mut Run) -> Res<Positions> {
    let p1 = open_unsafe(run, "owner-large", COLLATERAL, DEBT).await?;
    let p2 = open_unsafe(run, "owner-small", SMALL_COLLATERAL, SMALL_DEBT).await?;
    let p3 = open_unsafe(run, "owner-grace", SMALL_COLLATERAL, SMALL_DEBT).await?;
    let bidder = run.live.signer("bidder");
    run.s
        .open_position(&mut run.live, &bidder, FUNDS, FUNDS)
        .await?;
    Ok(Positions { p1, p2, p3, bidder })
}

/// The keeper's `Liquidate` of `p`'s auction 0 at the head clock.
async fn liquidate_plan(run: &mut Run, p: &Pos) -> Res<Plan> {
    let now_ms = run.live.claim_ms().await?;
    liquidate_plan_at(run, p, now_ms)
}

/// The keeper's `Liquidate` of `p`'s auction 0 with the clock claim `now_ms`.
fn liquidate_plan_at(run: &mut Run, p: &Pos, now_ms: u64) -> Res<Plan> {
    liquidate_plan_nth(run, p, 0, now_ms)
}

/// The keeper's `Liquidate` of `p`'s auction `nonce` with the clock claim `now_ms`.
fn liquidate_plan_nth(run: &mut Run, p: &Pos, nonce: u64, now_ms: u64) -> Res<Plan> {
    let keeper = run.live.signer("keeper");
    let args = LiquidateArgs {
        keeper: keeper.account,
        collateral_def: run.s.collateral_def,
        position: p.position,
        nonce,
        now_ms,
    };
    let host_actors = run.s.seized_actors(p.owner.account);
    Ok(sdk::plan_liquidate(&run.d, &args, &host_actors)?)
}

/// The program error code `NNNN` of a revert reason's `Program error [NNNN]`, if it has one.
fn refusal_code(reason: &str) -> Option<u32> {
    const MARK: &str = "Program error [";
    let start = reason.find(MARK)?.checked_add(MARK.len())?;
    let rest = reason.get(start..)?;
    rest.get(..rest.find(']')?)?.parse().ok()
}

/// Simulates `plan` (nothing is sent), prints the refusal code it saw, and requires `err`'s code
/// and text.
async fn expect_refusal(run: &Run, label: &str, plan: &Plan, err: RiskError) -> Res<()> {
    let needle = fail_text(err);
    let expected = err.code().checked_add(6000).ok_or("the code overflows")?;
    match sdk::simulate(&run.live.client, &run.wallet, plan, run.live.payer).await {
        Err(SdkError::WouldRevert(reason)) => {
            let code = refusal_code(&reason);
            println!("{label}: refusal code {code:?}");
            if code == Some(expected) && reason.contains(&needle) {
                println!("{label}: refused as expected: {needle}");
                Ok(())
            } else {
                Err(format!("{label}: expected {needle:?}, got {reason}").into())
            }
        }
        Err(other) => Err(format!("{label}: expected {needle:?}, got {other}").into()),
        Ok(cycles) => {
            Err(format!("{label}: expected {needle:?}, but it simulates ({cycles} cycles)").into())
        }
    }
}

/// Publishes a fresh price and observes it; returns its publish time.
async fn publish_observed(run: &mut Run, publish: &str, observe: &str) -> Res<u64> {
    run.s
        .publish_with_confidence(&mut run.live, publish, PRICE_RAY, CONFIDENCE)
        .await?;
    let published = oracle_ts(run).await?;
    let now = run.live.claim_ms().await?;
    let plan = sdk::plan_observe_feed(&run.d, run.s.collateral_def, now)?;
    run.live.run(observe, &plan).await?;
    Ok(published)
}

/// Step 3: with a fresh feed, outside any grace and with fewer than `min_obs` weighted samples,
/// `Liquidate` P1 is refused with 6070. Returns the fresh price's publish time.
async fn warm_up_refused(run: &mut Run, p1: &Pos) -> Res<u64> {
    let fresh = publish_observed(
        run,
        "oracle: fresh price (warm-up check)",
        "engine: ObserveFeed (warm-up)",
    )
    .await?;
    let until = collateral(run).await?.ext.grace_until_ms;
    let now = wait_for_head(run, until, "the end of the grace").await?;
    println!("warm-up: grace until {until}, head {now}");
    let liq = liquidate_plan(run, p1).await?;
    let label = "engine: Liquidate P1 (warm-up)";
    expect_refusal(run, label, &liq, RiskError::TwapUnavailable).await?;
    Ok(fresh)
}

/// Step 4: three publications at least `TIER2_SPACING_MS` apart, the first one spacing after the
/// warm-up price `after` (which the ring took), each observed; checks the ring's newest three
/// samples are exactly those publications. Returns the newest publish time.
async fn warm_twap(run: &mut Run, after: u64) -> Res<u64> {
    let mut published: Vec<u64> = Vec::new();
    for (publish, observe) in [
        ("oracle: sample 1", "engine: ObserveFeed 1"),
        ("oracle: sample 2", "engine: ObserveFeed 2"),
        ("oracle: sample 3", "engine: ObserveFeed 3"),
    ] {
        let prev = published.last().copied().unwrap_or(after);
        let at = prev
            .checked_add(run.timing.spacing_ms)
            .ok_or("time overflows")?;
        wait_for_head(run, at, "the sample spacing").await?;
        published.push(publish_observed(run, publish, observe).await?);
    }
    let ring = collateral(run).await?.ext.ring;
    let newest: Vec<u64> = ring.samples.iter().rev().take(3).map(|s| s.ts_ms).collect();
    let expected: Vec<u64> = published.iter().rev().copied().collect();
    println!(
        "ring: {} samples, newest {newest:?}, last confidence {} bps",
        ring.samples.len(),
        ring.last_conf_bps
    );
    if newest != expected {
        return Err(format!("the ring's newest samples {newest:?}, expected {expected:?}").into());
    }
    published
        .last()
        .copied()
        .ok_or_else(|| "nothing was published".into())
}

/// Step 5: both liquidations, then P1 auctioning with a stored stale cap (D4 on) and P2's lot
/// fully taken by the keeper reward.
async fn liquidate_both(run: &mut Run, p1: &Pos, p2: &Pos) -> Res<()> {
    let liq = liquidate_plan(run, p1).await?;
    run.live.run("engine: Liquidate P1", &liq).await?;
    let liq = liquidate_plan(run, p2).await?;
    run.live.run("engine: Liquidate P2 (lot 3)", &liq).await?;
    let a1 = auction(run, p1).await?;
    let a2 = auction(run, p2).await?;
    println!(
        "P1: {:?}, lot {}, stale cap {}; P2: {:?}, lot {}",
        a1.phase, a1.collateral_left, a1.stale_cap_ray, a2.phase, a2.collateral_left
    );
    if a1.phase != AuctionPhase::Auctioning || a1.stale_cap_ray == 0 {
        return Err("P1 is not auctioning with a stale cap".into());
    }
    if a2.collateral_left != 0 {
        return Err("P2's lot is not empty".into());
    }
    Ok(())
}

/// The admin sets the pause level, which must be stored.
async fn set_level(run: &mut Run, level: u8) -> Res<()> {
    let now = run.live.claim_ms().await?;
    let plan = sdk::plan_set_pause_level(&run.d, run.s.collateral_def, level, now)?;
    let label = format!("engine: SetPauseLevel {level}");
    run.live.run(&label, &plan).await?;
    let stored = collateral(run).await?.ext.pause_level;
    if stored != level {
        return Err(format!("pause level {stored} stored, expected {level}").into());
    }
    Ok(())
}

/// `bidder` bids up to `max_debt_in` on P1's auction 0 at the head clock.
async fn bid(run: &mut Run, bidder: &Signer, p1: &Pos, max_debt_in: u128, label: &str) -> Res<()> {
    let args = BidArgs {
        bidder: bidder.account,
        collateral_def: run.s.collateral_def,
        position: p1.position,
        nonce: 0,
        max_debt_in,
        min_collateral_out: 0,
        now_ms: run.live.claim_ms().await?,
    };
    let plan = sdk::plan_bid(&run.d, &args)?;
    run.live.run(label, &plan).await
}

/// Step 6: at level 1, a partial bid on P1 fills on the live feed.
async fn level_1_partial(run: &mut Run, p1: &Pos, bidder: &Signer, newest: u64) -> Res<()> {
    set_level(run, 1).await?;
    let now = run.live.claim_ms().await?;
    let stale_at = newest
        .checked_add(run.timing.max_age_ms)
        .ok_or("time overflows")?;
    if now.saturating_add(run.slack_ms) > stale_at {
        return Err(format!(
            "the feed went stale before the level 1 bid (head {now}, newest publish {newest}): the blocks ran slower than 15 s"
        )
        .into());
    }
    bid(run, bidder, p1, PARTIAL, "engine: Bid P1 (partial, live)").await?;
    let a = auction(run, p1).await?;
    let raised = a.debt_raised.checked_add(a.penalty_raised);
    println!("P1 after the partial bid: {:?}, raised {raised:?}", a.phase);
    if a.phase != AuctionPhase::Auctioning || raised != Some(PARTIAL) {
        return Err("the partial bid did not fill as expected".into());
    }
    Ok(())
}

/// Step 7: waits until the feed is stale at the head (`now + slack > newest + max_age`), then a
/// final bid on P1 fills at the D4 fallback price and settles the auction.
async fn fallback_final(run: &mut Run, p1: &Pos, bidder: &Signer, newest: u64) -> Res<()> {
    let stale_from = newest
        .checked_add(run.timing.max_age_ms)
        .and_then(|t| t.checked_add(1))
        .map(|t| t.saturating_sub(run.slack_ms))
        .ok_or("time overflows")?;
    let now = wait_for_head(run, stale_from, "the stale feed").await?;
    println!(
        "feed stale at head {now} (newest publish {newest}, slack {})",
        run.slack_ms
    );
    bid(run, bidder, p1, TARGET, "engine: Bid P1 (final, D4)").await?;
    let a = auction(run, p1).await?;
    let coll = collateral(run).await?;
    println!(
        "P1 after the fallback bid: {:?}, debt {}, penalty {}, leftover {}; pause open since {:?}",
        a.phase, a.debt_raised, a.penalty_raised, a.leftover_claimable, coll.paused_since_ms
    );
    let settled = a.phase == AuctionPhase::Settled
        && a.debt_raised == DEBT
        && a.penalty_raised == PENALTY
        && a.leftover_claimable > 0;
    if !settled || coll.paused_since_ms.is_none() {
        return Err("the fallback bid did not settle P1 on a stale feed".into());
    }
    Ok(())
}

/// Step 8: back at level 0, the feed returns at least `TIER2_GRACE_MIN_GAP_MS` after the outage that
/// step 7 recorded began; the `ObserveFeed` that sees it opens the grace, and `Liquidate` P3
/// inside it is refused with 6072.
async fn grace_refused(run: &mut Run, p3: &Pos) -> Res<()> {
    set_level(run, 0).await?;
    let since = collateral(run)
        .await?
        .ext
        .feed_invalid_since_ms
        .ok_or("no outage is recorded after the stale feed")?;
    let back_at = since
        .checked_add(run.timing.grace_min_gap_ms)
        .ok_or("time overflows")?;
    wait_for_head(run, back_at, "the shortest outage").await?;
    let back = publish_observed(
        run,
        "oracle: price (feed back)",
        "engine: ObserveFeed (feed back)",
    )
    .await?;
    let ext = collateral(run).await?.ext;
    let now = run.live.claim_ms().await?;
    println!(
        "grace: outage since {since}, feed back at {back}, grace until {}, head {now}",
        ext.grace_until_ms
    );
    if ext.feed_invalid_since_ms.is_some() || ext.grace_until_ms <= back {
        return Err("the feed's return opened no grace".into());
    }
    if now >= ext.grace_until_ms {
        return Err(format!(
            "the grace ended at {} before the Liquidate (head {now}): the blocks ran slower than 15 s",
            ext.grace_until_ms
        )
        .into());
    }
    let liq = liquidate_plan_at(run, p3, now)?;
    let label = "engine: Liquidate P3 (grace)";
    expect_refusal(run, label, &liq, RiskError::GracePeriod).await
}

/// `p`'s position state at the host.
async fn position_state(run: &Run, p: &Pos) -> Res<Position> {
    let actor = Actor::new(p.position, run.s.p.host);
    run.live.state(actor, "position", Position::decode).await
}

/// Liquidates P4's auction `nonce` at the head clock.
async fn liquidate_chunk(run: &mut Run, p4: &Pos, nonce: u64) -> Res<AuctionState> {
    let now = run.live.claim_ms().await?;
    let liq = liquidate_plan_nth(run, p4, nonce, now)?;
    let label = format!("engine: Liquidate P4 (chunk {nonce})");
    run.live.run(&label, &liq).await?;
    auction_n(run, p4, nonce).await
}

/// Step 9: P4 opens, a fresh price is observed, and once the grace has ended `SetCollateral` turns
/// on the health cap and chunks of [`CHUNK_DEBT`]. Three more samples warm the ring (the outage
/// left it thin), then two `Liquidate`s take P4 in two chunks.
async fn health_cap_and_chunks(run: &mut Run) -> Res<()> {
    let p4 = open_unsafe(run, "owner-chunks", P4_COLLATERAL, P4_DEBT).await?;
    let fresh = publish_observed(
        run,
        "oracle: price (before the health cap)",
        "engine: ObserveFeed (before the health cap)",
    )
    .await?;
    let until = collateral(run).await?.ext.grace_until_ms;
    let now = wait_for_head(run, until, "the end of the grace").await?;
    println!("health cap: grace until {until}, head {now}");

    let at = run.live.claim_ms().await?;
    let set = sdk::plan_set_collateral_with(
        &run.d,
        run.s.collateral_def,
        collateral_args(&run.timing),
        health_chunk_risk_args(&run.timing),
        at,
    )?;
    run.live
        .run("engine: SetCollateral (health cap, chunks)", &set)
        .await?;
    let stored = collateral(run).await?.ext.risk;
    if stored.health_slope_bps != 10_000
        || stored.health_floor_bps != HEALTH_FLOOR_BPS
        || stored.max_liquidation_debt != CHUNK_DEBT
    {
        return Err("SetCollateral did not store the health cap and the chunk size".into());
    }
    warm_twap(run, fresh).await?;

    let first = liquidate_chunk(run, &p4, 0).await?;
    let last = first
        .schedule
        .last()
        .map(|point| point.discount_bps)
        .ok_or("the first auction has no schedule")?;
    println!(
        "P4 chunk 0: debt {}, last discount {last} bps",
        first.debt_principal
    );
    if last != HEALTH_FLOOR_BPS || first.debt_principal != CHUNK_DEBT {
        return Err(format!(
            "chunk 0: expected debt {CHUNK_DEBT} capped at {HEALTH_FLOOR_BPS} bps, got debt {} at {last} bps",
            first.debt_principal
        )
        .into());
    }
    println!("health_cap ok: {last}");

    let second = liquidate_chunk(run, &p4, 1).await?;
    let end = position_state(run, &p4).await?;
    println!(
        "P4 chunk 1: debt {}; position ({}, {})",
        second.debt_principal, end.collateral, end.normalized_debt
    );
    if (end.collateral, end.normalized_debt) != (0, 0) {
        return Err(format!(
            "P4 is not at (0, 0) after the second chunk: ({}, {})",
            end.collateral, end.normalized_debt
        )
        .into());
    }
    let debts = first.debt_principal.checked_add(second.debt_principal);
    if debts != Some(P4_DEBT) {
        return Err(format!("the two chunks' debts {debts:?} are not P4's {P4_DEBT}").into());
    }
    if (first.nonce, second.nonce) != (0, 1) {
        return Err(format!(
            "the chunks' auction nonces are ({}, {}), not (0, 1)",
            first.nonce, second.nonce
        )
        .into());
    }
    println!("chunks ok: nonces {},{}", first.nonce, second.nonce);
    Ok(())
}

/// Step 10: at level 3, P1's owner claims the leftover and P2 settles empty.
async fn level_3_settles(run: &mut Run, p1: &Pos, p2: &Pos) -> Res<()> {
    set_level(run, 3).await?;
    let cdef = run.s.collateral_def;
    let claimable = auction(run, p1).await?.leftover_claimable;
    let claim = sdk::plan_claim_leftover(&run.d, cdef, p1.owner.account, p1.position, 0)?;
    run.live.run("engine: ClaimLeftover P1", &claim).await?;
    let settle = sdk::plan_settle_empty(&run.d, cdef, p2.position, 0)?;
    run.live.run("engine: SettleEmpty P2", &settle).await?;

    let vault = run.d.vault(p1.position, 0).account_id;
    let vault = run.live.balance(run.d.holding_of(vault, cdef)).await?;
    let owner = run.d.holding_of(p1.owner.account, cdef);
    let owner_got = run.live.balance(owner).await?;
    let claimed = auction(run, p1).await?.leftover_claimed;
    let p2_phase = auction(run, p2).await?.phase;
    println!(
        "level 3: P1 leftover {claimed} of {claimable} claimed, vault {vault}, owner holds {owner_got}; P2 {p2_phase:?}"
    );
    if vault != 0 || claimed != claimable || owner_got != claimable {
        return Err("the leftover claim did not empty the vault to the owner".into());
    }
    if p2_phase != AuctionPhase::Settled {
        return Err("P2 did not settle empty".into());
    }
    Ok(())
}

/// Steps 2 to 11.
async fn scenario(run: &mut Run) -> Res<()> {
    let Positions { p1, p2, p3, bidder } = open_positions(run).await?;
    let fresh = warm_up_refused(run, &p1).await?;
    let newest = warm_twap(run, fresh).await?;
    liquidate_both(run, &p1, &p2).await?;
    level_1_partial(run, &p1, &bidder, newest).await?;
    fallback_final(run, &p1, &bidder, newest).await?;
    grace_refused(run, &p3).await?;
    health_cap_and_chunks(run).await?;
    delay::delayed_loosening(run).await?;
    level_3_settles(run, &p1, &p2).await
}

#[tokio::main]
async fn main() -> Res<()> {
    let timing = Timing::from_env()?;
    let bands = collateral_args(&timing);
    risk_args(&timing)
        .validate(
            timing.max_age_ms,
            bands.band_lo_bps,
            bands.band_hi_bps,
            bands.debt_floor,
        )
        .map_err(|err| format!("R9-3 refuses the stage's RiskArgs at {}", err.field))?;
    health_chunk_risk_args(&timing)
        .validate(
            timing.max_age_ms,
            bands.band_lo_bps,
            bands.band_hi_bps,
            bands.debt_floor,
        )
        .map_err(|err| format!("the health and chunk RiskArgs fail at {}", err.field))?;
    let programs = Programs::from_env()?;
    let slack_ms = sdk::session::slack_ms_from_env()?;
    let run_tag = std::env::var("RUN_TAG").unwrap_or_else(|_| "e2e".into());
    let granularity_ms = sdk::session::clock_granularity_ms_from_env()?;
    let mut live = Live::connect(format!("{run_tag}/tier2"), granularity_ms)?;
    let wallet = Wallet::from_env_with_client(live.client.clone())?;
    println!(
        "payer {} balance {}, head clock {} ms, slack {slack_ms} ms, clock granularity \
         {granularity_ms} ms",
        live.payer,
        live.client.get_account_balance(live.payer).await?,
        live.now_ms().await?
    );
    let s = Setup::deploy(&mut live, programs, ("oracle: price 0.5", PRICE_RAY)).await?;
    let d = match engine_up(&mut live, &s, slack_ms, &timing).await {
        Ok(d) => d,
        Err(err) => {
            print_summary(&live.rows);
            return Err(err);
        }
    };
    let mut run = Run {
        live,
        s,
        d,
        wallet,
        slack_ms,
        timing,
    };
    let outcome = scenario(&mut run).await;
    print_summary(&run.live.rows);
    outcome?;
    println!("tier2 complete");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::Timing;

    const DEFAULTS: Timing = Timing {
        max_age_ms: 180_000,
        spacing_ms: 40_000,
        grace_ms: 30_000,
        grace_min_gap_ms: 30_000,
        wait_limit_s: 900,
    };

    fn refusal(timing: &Timing) -> String {
        timing
            .check()
            .expect_err("the timing is refused")
            .to_string()
    }

    #[test]
    fn the_defaults_pass_the_checks() {
        assert!(DEFAULTS.check().is_ok());
    }

    #[test]
    fn a_window_over_eight_spacings_names_the_spacing() {
        let timing = Timing {
            spacing_ms: 37_000,
            ..DEFAULTS
        };
        assert!(refusal(&timing).contains("TIER2_SPACING_MS"));
    }

    #[test]
    fn a_max_age_not_above_the_spacing_names_both() {
        let timing = Timing {
            max_age_ms: 40_000,
            ..DEFAULTS
        };
        let text = refusal(&timing);
        assert!(text.contains("TIER2_MAX_AGE_MS") && text.contains("TIER2_SPACING_MS"));
    }

    #[test]
    fn a_short_wait_limit_names_it() {
        // 180_000 + 30_000 + 4 * 40_000 = 370_000 ms: 370 s is refused, 371 s passes.
        let short = Timing {
            wait_limit_s: 370,
            ..DEFAULTS
        };
        assert!(refusal(&short).contains("TIER2_WAIT_LIMIT_S"));
        let enough = Timing {
            wait_limit_s: 371,
            ..DEFAULTS
        };
        assert!(enough.check().is_ok());
    }
}
