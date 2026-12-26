//! A collateral auction and the freeze on new debt against the patched Logos 0.4 stablecoin, on a
//! live LEZ v0.4.1 sequencer.
//!
//! 1. The stablecoin is initialised with a stability fee of about 100 % a year, the top of the band
//!    it accepts, so that a few blocks accrue whole units; the engine is initialised against it and
//!    bound as its liquidation engine.
//! 2. An owner and a bidder borrow. A liquidation of the healthy position is refused.
//! 3. The stablecoin's admin raises the minimum ratio, its own way to make a position unsafe, and
//!    the position is liquidated. The auction's debt is the stablecoin's own report, fees included.
//! 4. A partial bid, the final bid, and the owner claims the leftover.
//! 5. A second engine config, without a protocol token, takes over as the liquidation engine. The
//!    market falls to 1.1 collateral per coin, a position opened at a ratio of 1.1 is liquidated,
//!    and its lot raises less than its debt. `CheckSolvency` freezes new debt at the stablecoin, a
//!    borrower is refused, and the stablecoin's freeze authority lifts the freeze.
//!
//! What makes positions unsafe here is the admin's ratio, not the crash: this stablecoin judges a
//! position by its redemption price, so a fall in the market alone does not open it to liquidation.
//!
//! What each step moved is checked against the chain's state after it landed. Refusals
//! are simulated on the live state and not sent.
//!
//! Environment: `SEQUENCER_URL`, `TOKEN_PROGRAM`, `ENGINE_PROGRAM`, `STABLECOIN_PROGRAM` (a fresh
//! deployment: it can be initialised once), `PRICE_PROGRAM`, `PAYER`, `LEE_WALLET_HOME_DIR`, optional
//! `RUN_TAG`, `SLACK_MS`, `CLOCK_GRANULARITY_MS`.

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use engine_core::state::{AccountingState, AuctionPhase};
use sdk::session::{Live, Res, clock_granularity_ms_from_env, print_summary, slack_ms_from_env};
use upstream_host_tests::{
    RAY, Setup,
    live::{Borrower, Logos, Lot, Programs, check, expect_refused},
};

/// About 100 % a year, the top of upstream's band.
const FEE_PER_MS: u128 = RAY + 21_965_000_000_000_000;
/// The auctioned position: three times collateralized when it opens.
const COLLATERAL: u128 = 9_000_000;
const DEBT: u128 = 3_000_000;
/// The bidder's own position, still safe at a ratio of 4.
const BIDDER_COLLATERAL: u128 = 60_000_000;
const BIDDER_DEBT: u128 = 6_000_000;
const PARTIAL: u128 = 1_000_000;
/// The position that cannot cover its debt, opened at a ratio just over 1.1.
const THIN_COLLATERAL: u128 = 1_101_000;
const THIN_DEBT: u128 = 1_000_000;

/// The auction from a healthy position to the claimed leftover.
async fn collateral_auction(live: &mut Live, lot: &Lot<'_>, owner: &Borrower) -> Res<()> {
    let s = lot.s;
    let keeper = live.signer("keeper");
    let now = live.claim_ms().await?;
    let early = s.liquidate_plan(lot.d, (keeper.account, lot.position), 0, now)?;
    s.ensure_holding(live, &keeper, s.collateral_def).await?;
    expect_refused(
        live,
        "liquidating a healthy position",
        &early,
        "Position is collateralized",
    )
    .await?;

    s.set_ratio(live, RAY.saturating_mul(4)).await?;
    let before = s.engine_state(live).await?.fee;
    let (fees, supply) = (s.fees_minted(live).await?, s.supply(live).await?);
    let opened = lot.liquidate(live, "engine: Liquidate").await?;
    let after = s.engine_state(live).await?.fee;
    let accrued = s.fees_minted(live).await?.checked_sub(fees);
    check(
        after.accumulated_rate_at_last_accrual > before.accumulated_rate_at_last_accrual,
        "the liquidation accrued the fee first",
    )?;
    check(
        accrued.is_some_and(|fee| fee > 0),
        "the fee was minted to the stablecoin's surplus holding",
    )?;
    check(
        s.supply(live).await?.checked_sub(supply) == accrued,
        "the supply grew by the fee and nothing else",
    )?;
    check(
        opened.phase == AuctionPhase::Auctioning && opened.collateral_seized == COLLATERAL,
        "the whole position was seized into an auction",
    )?;
    check(
        opened.debt_principal > DEBT,
        "the auction's debt has the fees in it",
    )?;
    let left = s.position(live, lot.position).await?;
    check(
        (left.collateral_amount, left.normalized_debt_amount) == (0, 0),
        "the position is empty",
    )?;
    println!(
        "seized: collateral {}, debt {} of {DEBT} borrowed, to raise {}, keeper reward {}, fee minted by the accrual {accrued:?}",
        opened.collateral_seized,
        opened.debt_principal,
        opened.amount_to_raise,
        opened.keeper_reward
    );

    let partial = lot.bid(live, "engine: Bid (partial)", PARTIAL).await?;
    check(
        partial.phase == AuctionPhase::Auctioning,
        "a partial bid leaves the auction open",
    )?;
    let settled = lot
        .bid(live, "engine: Bid (final)", opened.amount_to_raise)
        .await?;
    check(
        settled.phase == AuctionPhase::Settled && settled.debt_raised == opened.debt_principal,
        "the auction settled with its whole debt raised",
    )?;
    check(
        s.coins(live, lot.d.buffer().account_id).await? == settled.penalty_raised,
        "the penalty is in the buffer",
    )?;
    check(settled.leftover_claimable > 0, "there is a leftover")?;

    let to = owner.collateral.account;
    let had = s.collateral(live, to).await?;
    let claim = sdk::plan_claim_leftover(lot.d, (lot.position, to), lot.position, 0)?;
    live.run("engine: ClaimLeftover", &claim).await?;
    check(
        s.collateral(live, to).await?.checked_sub(had) == Some(settled.leftover_claimable),
        "the owner holds the leftover",
    )?;
    check(lot.vault(live).await? == 0, "the auction's vault is empty")?;
    println!(
        "auction ok: raised {} debt and {} penalty for {} collateral, leftover {} claimed",
        settled.debt_raised,
        settled.penalty_raised,
        settled.collateral_sold,
        settled.leftover_claimable
    );
    Ok(())
}

/// A lot that raises less than its debt freezes new debt at the stablecoin, until its own
/// authority lifts the freeze.
async fn freeze(live: &mut Live, lot: &Lot<'_>) -> Res<()> {
    let s = lot.s;
    s.set_ratio(live, RAY.saturating_mul(4)).await?;
    s.publish(live, "price: 1.1 per coin", RAY.saturating_mul(11) / 10)
        .await?;
    let opened = lot.liquidate(live, "engine: Liquidate (thin)").await?;
    let settled = lot
        .bid(live, "engine: Bid (thin lot)", opened.amount_to_raise)
        .await?;
    check(
        settled.phase == AuctionPhase::Settled && settled.debt_raised < settled.debt_principal,
        "the lot raised less than its debt",
    )?;
    let accounting = live
        .state(lot.d.accounting, "accounting", AccountingState::decode)
        .await?;
    check(
        settled.debt_principal.checked_sub(settled.debt_raised) == Some(accounting.unbacked_debt),
        "the shortfall is booked",
    )?;
    let one = s.generate_plan(lot.bidder, 1, lot.bidder.coins.account)?;
    check(
        !s.engine_state(live).await?.parameters.is_frozen,
        "new debt is not frozen before the check",
    )?;

    let source = live
        .snapshot(&[
            lot.d.config.account_id,
            lot.d.accounting.account_id,
            lot.d.buffer().account_id,
        ])
        .await?;
    let at = |now_ms| sdk::plan_check_solvency(&source, lot.d, now_ms);
    live.run_timed("engine: CheckSolvency", lot.slack_ms, at)
        .await?;
    check(
        s.engine_state(live).await?.parameters.is_frozen,
        "the freeze reached the stablecoin",
    )?;
    expect_refused(live, "new debt while frozen", &one, "frozen").await?;
    s.unfreeze(live).await?;
    live.run("stablecoin: GenerateDebt (after)", &one).await?;
    println!(
        "freeze ok: shortfall {} froze new debt, and the stablecoin's own authority lifted it",
        accounting.unbacked_debt
    );
    Ok(())
}

async fn run(live: &mut Live, slack_ms: u64) -> Res<()> {
    let setup = Setup {
        fee_per_ms: FEE_PER_MS,
        ..Setup::default()
    };
    let s = Logos::deploy(live, Programs::from_env()?, setup).await?;
    let args = || {
        (
            EngineParamsArgs::defaults_for_tests(),
            CollateralArgs::defaults_for_tests(),
        )
    };
    let d = s.engine_up(live, 1, args(), None, slack_ms).await?;
    let owner = s.open_position(live, "owner", COLLATERAL, DEBT).await?;
    let bidder = s
        .open_position(live, "bidder", BIDDER_COLLATERAL, BIDDER_DEBT)
        .await?;
    let lot = Lot {
        s: &s,
        d: &d,
        position: owner.key.account,
        bidder: &bidder,
        slack_ms,
    };
    collateral_auction(live, &lot, &owner).await?;

    let second = s.engine_up(live, 2, args(), None, slack_ms).await?;
    s.set_ratio(live, RAY.saturating_mul(11) / 10).await?;
    let thin = s
        .open_position(live, "thin", THIN_COLLATERAL, THIN_DEBT)
        .await?;
    let lot = Lot {
        d: &second,
        position: thin.key.account,
        ..lot
    };
    freeze(live, &lot).await
}

#[tokio::main]
async fn main() -> Res<()> {
    let slack_ms = slack_ms_from_env()?;
    let tag = std::env::var("RUN_TAG").unwrap_or_else(|_| "e2e".into());
    let mut live = Live::connect(format!("{tag}/logos"), clock_granularity_ms_from_env()?)?;
    println!(
        "head clock {} ms, slack {slack_ms} ms, clock granularity {} ms",
        live.now_ms().await?,
        live.clock_granularity_ms
    );
    let outcome = run(&mut live, slack_ms).await;
    print_summary(&live.rows);
    outcome?;
    println!("logos complete");
    Ok(())
}
