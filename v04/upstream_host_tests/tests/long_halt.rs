//! What a halt does to an auction that is already running (ADR-092, decision D2). The stablecoin's
//! admin names another oracle, nobody can bid until the engine's admin accepts it, and the clock
//! moves on. These tests measure how much of the halted time the first bid afterwards is charged
//! as price decay.
//!
//! The rule they pin (the type's pause clock, onset derived from the oracle): the halted time
//! counts until the last price the engine observed before the halt would have gone stale, that
//! is for at most `max_oracle_age_ms` after that price's publish time. Later time is taken out,
//! except the age of the new oracle's price at the first observation, which counts again.

use auction_engine_params::{EngineError, args::CollateralArgs};
use engine_core::check::{Refusal, fail_text};
use harness::expect_revert;
use lee::Actor;
use risk_core::RiskArgs;
use stablecoin_core::Message;
use twap_oracle_core::OraclePrice;
use upstream_host_tests::{Owner, Q64, Sent, UpstreamWorld};

const COLLATERAL: u128 = 300_000;
const DEBT: u128 = 100_000;
/// The coins of the bid whose collateral is compared.
const BID: u128 = 10_000;
const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;
/// The test defaults' `max_oracle_age_ms`: longer than the auction's schedule (45 minutes).
const AGE_PAST_THE_SCHEDULE_MS: u64 = HOUR_MS;
/// A `max_oracle_age_ms` well inside the schedule.
const AGE_INSIDE_THE_SCHEDULE_MS: u64 = 10 * MINUTE_MS;
/// The schedule of the test defaults ends here, at its largest discount (10 %).
const SCHEDULE_END_MS: u64 = 45 * MINUTE_MS;
const SECOND_ORACLE: &str = "oracle-2";

fn refused(result: Sent, err: impl Into<Refusal>) {
    expect_revert(result, &fail_text(err));
}

/// A world with one auction just opened, on a collateral type whose prices go stale after
/// `max_age_ms`. Returns the world, the liquidated owner and the auction's start.
fn auction_running(max_age_ms: u64) -> (UpstreamWorld, Owner, u64) {
    let mut w = UpstreamWorld::bare();
    w.init().expect("Init");
    let args = CollateralArgs {
        max_oracle_age_ms: max_age_ms,
        ..UpstreamWorld::collateral_args()
    };
    w.set_collateral(args, RiskArgs::legacy())
        .expect("SetCollateral");
    let (stable, config) = (w.stable.clone(), w.config);
    w.bind(&stable, config)
        .expect("the stablecoin binds the config actor");
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    w.raise_ratio();
    w.liquidate(owner.account, 0).expect("the liquidation");
    let start_ms = w.now_ms;
    (w, owner, start_ms)
}

/// The world's quote, published `lag_ms` before the world's time.
fn quote_aged(w: &UpstreamWorld, lag_ms: u64) -> OraclePrice {
    OraclePrice {
        timestamp: w.now_ms.saturating_sub(lag_ms),
        ..w.quote(Q64)
    }
}

fn bid(w: &mut UpstreamWorld, owner: &Owner) -> Sent {
    let bidder = owner.coins_key.clone();
    w.bid(&bidder, owner.collateral, (owner.account, 0), (BID, 0))
}

/// What the first bid after the wait got, and what the engine charged the auction for the wait.
#[derive(Debug, PartialEq, Eq)]
struct FirstBid {
    /// Collateral paid out for [`BID`] coins.
    collateral_out: u128,
    /// The time the auction's discount was computed from.
    counted_ms: u64,
}

/// Bids [`BID`] coins and reads the result off the chain.
fn first_bid(w: &mut UpstreamWorld, owner: &Owner) -> FirstBid {
    let before = w.balance(owner.collateral);
    bid(w, owner).expect("the first bid");
    let auction = w
        .auction_state(owner.account, 0)
        .expect("the auction's state");
    let counted_ms = w.collateral_state().pause_clock().effective_elapsed(
        auction.start_ms,
        auction.type_paused_total_at_start,
        w.now_ms,
    );
    FirstBid {
        collateral_out: w.balance(owner.collateral).saturating_sub(before),
        counted_ms,
    }
}

/// The halt: the stablecoin's admin names a second oracle as the auction opens, nobody can bid
/// for `halt_ms`, then the second oracle publishes a price that is `lag_ms` old, the engine's
/// admin accepts it, and the first bid comes at once.
fn first_bid_after_a_halt(max_age_ms: u64, halt_ms: u64, lag_ms: u64) -> FirstBid {
    let (mut w, owner, start_ms) = auction_running(max_age_ms);
    let quote = w.quote(Q64);
    let other: Actor = w.second_source(SECOND_ORACLE, quote);
    let stable = w.stable.clone();
    let renamed = Message::SetMarketPriceOracle {
        oracle_account_id: other.account_id,
        oracle_program_id: other.program_account_id,
    };
    w.stable_admin(&stable, &renamed)
        .expect("the stablecoin's admin changes the oracle");
    refused(bid(&mut w, &owner), EngineError::OracleMismatch);

    w.set_now_ms(start_ms.saturating_add(halt_ms));
    refused(bid(&mut w, &owner), EngineError::OracleMismatch);
    let aged = quote_aged(&w, lag_ms);
    let republished = w.second_source(SECOND_ORACLE, aged);
    assert_eq!(republished, other, "the same second oracle, a newer price");
    w.accept_host_oracle(other).expect("AcceptHostOracle");
    w.oracle = other;
    first_bid(&mut w, &owner)
}

/// No halt: the same auction, the first bid `wait_ms` after its start on a price `lag_ms` old.
fn first_bid_without_a_halt(max_age_ms: u64, wait_ms: u64, lag_ms: u64) -> FirstBid {
    let (mut w, owner, start_ms) = auction_running(max_age_ms);
    w.set_now_ms(start_ms.saturating_add(wait_ms));
    let aged = quote_aged(&w, lag_ms);
    w.publish(aged);
    first_bid(&mut w, &owner)
}

/// A halt shorter than the price's maximum age is charged in full: the first bid after twenty
/// halted minutes gets what a bid twenty minutes into an undisturbed auction gets.
#[test]
fn a_halt_shorter_than_the_maximum_age_counts_in_full() {
    let halt_ms = 20 * MINUTE_MS;
    let halted = first_bid_after_a_halt(AGE_PAST_THE_SCHEDULE_MS, halt_ms, 0);
    let undisturbed = first_bid_without_a_halt(AGE_PAST_THE_SCHEDULE_MS, halt_ms, 0);
    println!("HALT | 20 min, max age 1 h | {halted:?} | undisturbed {undisturbed:?}");
    assert_eq!(halted.counted_ms, halt_ms);
    assert_eq!(halted, undisturbed);
}

/// With a maximum age longer than the schedule (the test defaults: one hour against forty-five
/// minutes), a six-hour halt is charged one hour, which is past the schedule's end: the first
/// bid afterwards buys at the largest discount, as a bid at the end of an undisturbed auction.
#[test]
fn a_long_halt_reaches_the_largest_discount_when_the_maximum_age_outlasts_the_schedule() {
    let halted = first_bid_after_a_halt(AGE_PAST_THE_SCHEDULE_MS, 6 * HOUR_MS, 0);
    let at_the_end = first_bid_without_a_halt(AGE_PAST_THE_SCHEDULE_MS, SCHEDULE_END_MS, 0);
    let at_the_start = first_bid_without_a_halt(AGE_PAST_THE_SCHEDULE_MS, 0, 0);
    println!(
        "HALT | 6 h, max age 1 h | {halted:?} | schedule end {at_the_end:?} | start {at_the_start:?}"
    );
    assert_eq!(halted.counted_ms, AGE_PAST_THE_SCHEDULE_MS);
    assert_eq!(halted.collateral_out, at_the_end.collateral_out);
    assert!(halted.collateral_out > at_the_start.collateral_out);
}

/// With a maximum age inside the schedule, the same six-hour halt is charged ten minutes: the
/// first bid afterwards gets what a bid ten minutes into an undisturbed auction gets, and less
/// collateral than the largest discount gives.
#[test]
fn a_long_halt_is_charged_only_the_maximum_age_when_that_is_inside_the_schedule() {
    let halted = first_bid_after_a_halt(AGE_INSIDE_THE_SCHEDULE_MS, 6 * HOUR_MS, 0);
    let undisturbed =
        first_bid_without_a_halt(AGE_INSIDE_THE_SCHEDULE_MS, AGE_INSIDE_THE_SCHEDULE_MS, 0);
    println!("HALT | 6 h, max age 10 min | {halted:?} | undisturbed {undisturbed:?}");
    assert_eq!(halted.counted_ms, AGE_INSIDE_THE_SCHEDULE_MS);
    assert_eq!(halted, undisturbed);
}

/// The age of the new oracle's price counts on top: a price published nine minutes before the
/// acceptance adds nine minutes, so the six-hour halt is charged nineteen.
#[test]
fn the_age_of_the_new_oracle_s_price_counts_on_top() {
    let lag_ms = 9 * MINUTE_MS;
    let charged_ms = AGE_INSIDE_THE_SCHEDULE_MS + lag_ms;
    let halted = first_bid_after_a_halt(AGE_INSIDE_THE_SCHEDULE_MS, 6 * HOUR_MS, lag_ms);
    let undisturbed = first_bid_without_a_halt(AGE_INSIDE_THE_SCHEDULE_MS, charged_ms, lag_ms);
    println!(
        "HALT | 6 h, max age 10 min, price 9 min old | {halted:?} | undisturbed {undisturbed:?}"
    );
    assert_eq!(halted.counted_ms, charged_ms);
    assert_eq!(halted, undisturbed);
}
