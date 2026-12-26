//! The collateral priced by upstream's own averaging oracle: what the engine makes of the
//! average, and what the average does not tell it.
//!
//! Upstream's own tests cover the oracle by itself. These run it in front of the stablecoin and
//! the engine. Two of them pin limits that no engine check can see: the price read says when an
//! average was published, never when its source last reported or how much time it covers.

use auction_engine_params::{EngineError, args::CollateralArgs};
use engine_core::{
    check::{Refusal, fail_text},
    state::{AuctionPhase, AuctionState},
};
use harness::expect_revert;
use stablecoin_core::Message;
use twap_oracle_core::{
    MAX_TICK_DELTA, OBSERVATIONS_CAPACITY, OracleState, price_to_tick, tick_to_oracle_price,
};
use upstream_host_tests::{Average, Owner, Q64, Sent, Setup, UpstreamWorld};

const COLLATERAL: u128 = 300_000;
const DEBT: u128 = 100_000;
/// The coins of a partial bid.
const BID: u128 = 10_000;
/// The usual time between two LEZ blocks, ms.
const BLOCK_MS: u64 = 15_000;
const MINUTE_MS: u64 = 60_000;
/// A window that takes an entry every 10 seconds, so at every block.
const WINDOW_MS: u64 = 20_480_000;
/// The price 8 % up, in collateral per coin: the collateral fell.
const FALLEN: u128 = Q64 * 108 / 100;

fn refused(result: Sent, err: impl Into<Refusal>) {
    expect_revert(result, &fail_text(err));
}

fn averaged(window_ms: u64) -> (UpstreamWorld, Average) {
    let w = UpstreamWorld::averaged(Setup::default(), window_ms);
    let average = w.average.expect("the averaging oracle");
    (w, average)
}

fn report(w: &mut UpstreamWorld, a: Average, price_q64: u128) {
    w.oracle_step(&a.report(price_q64))
        .expect("the source reports");
}

/// `ms` go by, and then someone records the live price. An entry counts the live price for all the
/// time since the entry before it, so for a price that held that long, one entry after ten minutes
/// is worth forty at the blocks on the way.
fn record_after(w: &mut UpstreamWorld, a: Average, ms: u64) {
    w.set_now_ms(w.now_ms.saturating_add(ms));
    w.oracle_step(&a.record()).expect("the record");
}

fn publish(w: &mut UpstreamWorld, a: Average) {
    w.oracle_step(&a.publish()).expect("the publish");
}

/// The published price and its time stamp.
fn published(w: &UpstreamWorld) -> (u128, u64) {
    let price = w.prices().published;
    (price.price, price.timestamp)
}

/// The average of `parts`, each a price and how long it held, the way upstream documents it: the
/// mean of the prices' ticks over time, rounded down to a tick.
fn mean(parts: &[(u128, u64)]) -> u128 {
    let (mut sum, mut time) = (0_i64, 0_i64);
    for (price, ms) in parts {
        let ms = i64::try_from(*ms).expect("a time");
        let held = i64::from(price_to_tick(*price)).saturating_mul(ms);
        (sum, time) = (sum.saturating_add(held), time.saturating_add(ms));
    }
    tick_to_oracle_price(i32::try_from(sum.div_euclid(time)).expect("a tick"))
}

fn bid(w: &mut UpstreamWorld, owner: &Owner, coins: u128) -> Sent {
    let bidder = owner.coins_key.clone();
    w.bid(&bidder, owner.collateral, (owner.account, 0), (coins, 0))
}

/// Liquidates the owner's position now, bids now and for all the rest ten minutes later, and
/// returns the auction after each step. `refresh` publishes the price for the second bid.
fn auction(w: &mut UpstreamWorld, refresh: impl Fn(&mut UpstreamWorld)) -> [AuctionState; 3] {
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    let lender = w.open_position("lender", 4 * COLLATERAL, 2 * DEBT);
    w.raise_ratio();
    let state = |w: &UpstreamWorld| {
        w.auction_state(owner.account, 0)
            .expect("the auction's state")
    };
    w.liquidate(owner.account, 0).expect("the liquidation");
    let opened = state(w);
    let buy = |w: &mut UpstreamWorld, coins| {
        let to = lender.collateral;
        w.bid(&lender.coins_key, to, (owner.account, 0), (coins, 0))
            .expect("a bid");
    };
    buy(w, BID);
    let first = state(w);
    refresh(w);
    buy(w, opened.amount_to_raise);
    [opened, first, state(w)]
}

/// Two minutes at 1 and three at 1.08: the engine auctions at the mean of the two, exactly as it
/// does on the test price source when that quotes the same number at the same time.
#[test]
fn an_auction_on_the_average_is_the_auction_on_the_same_price_from_the_test_source() {
    let (mut w, a) = averaged(WINDOW_MS);
    let opened_ms = w.now_ms;
    for _ in 0..8 {
        record_after(&mut w, a, BLOCK_MS);
    }
    report(&mut w, a, FALLEN);
    for _ in 0..12 {
        record_after(&mut w, a, BLOCK_MS);
    }
    publish(&mut w, a);
    let (at_start, stamp) = published(&w);
    assert_eq!(stamp, w.now_ms);
    assert_eq!(
        at_start,
        mean(&[(Q64, 8 * BLOCK_MS), (FALLEN, 12 * BLOCK_MS)])
    );
    assert!(at_start > Q64 && at_start < FALLEN);
    let liquidated_ms = w.now_ms;
    let real = auction(&mut w, |w| {
        record_after(w, a, 40 * BLOCK_MS);
        publish(w, a);
    });
    let (at_second_bid, _) = published(&w);
    assert!(at_second_bid > at_start, "the average is still catching up");

    let mut probe = UpstreamWorld::bare();
    assert_eq!(probe.now_ms, opened_ms);
    probe.init().expect("Init");
    probe
        .set_collateral(
            UpstreamWorld::collateral_args(),
            risk_core::RiskArgs::legacy(),
        )
        .expect("SetCollateral");
    let (stable, config) = (probe.stable.clone(), probe.config);
    probe.bind(&stable, config).expect("the binding");
    let quote_at = |w: &mut UpstreamWorld, now_ms, price| {
        w.set_now_ms(now_ms);
        let quote = w.quote(price);
        w.publish(quote);
    };
    quote_at(&mut probe, liquidated_ms, at_start);
    let test = auction(&mut probe, |w| {
        quote_at(w, liquidated_ms + 40 * BLOCK_MS, at_second_bid);
    });
    assert_eq!(real, test);
    println!(
        "AVERAGE | start {at_start} | second bid {at_second_bid} | sold {} then {}",
        real[1].collateral_sold, real[2].collateral_sold
    );
    assert_eq!(real[2].phase, AuctionPhase::Settled);
}

/// With nobody recording or publishing, the price ages past the limit: liquidations and bids
/// stop. One record and one publish bring both back.
#[test]
fn an_unattended_average_goes_stale_and_one_record_and_publish_revive_it() {
    let (mut w, a) = averaged(WINDOW_MS);
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    let other = w.open_position("other", COLLATERAL, DEBT);
    w.raise_ratio();
    w.liquidate(owner.account, 0).expect("the liquidation");
    record_after(&mut w, a, BLOCK_MS);
    publish(&mut w, a);
    w.set_now_ms(w.now_ms + 61 * MINUTE_MS);
    refused(bid(&mut w, &owner, BID), EngineError::PriceFeedStale);
    refused(w.liquidate(other.account, 0), EngineError::PriceFeedStale);

    let late = w.oracle_step(&a.publish());
    expect_revert(
        late,
        "observations are stale; call RecordTick before publishing",
    );
    w.oracle_step(&a.record()).expect("the record");
    publish(&mut w, a);
    bid(&mut w, &owner, BID).expect("the bid");
    w.liquidate(other.account, 0).expect("the liquidation");
}

/// Before its first record a new window has nothing to average. A publish then goes through and
/// changes nothing, so the first price only gets older.
#[test]
fn a_publish_before_the_first_record_changes_nothing() {
    let (mut w, a) = averaged(WINDOW_MS);
    let opened = published(&w);
    w.set_now_ms(w.now_ms + BLOCK_MS);
    publish(&mut w, a);
    assert_eq!(published(&w), opened);
}

/// A window whose step is far under a block can only be published in the block of a record. At
/// 34 minutes the step is a second, and an entry one block old is already too old.
#[test]
fn a_short_window_publishes_only_in_the_block_of_a_record() {
    let (mut w, a) = averaged(2_048_000);
    assert!(a.max_tail_ms() < BLOCK_MS);
    record_after(&mut w, a, BLOCK_MS);
    publish(&mut w, a);
    w.set_now_ms(w.now_ms + BLOCK_MS);
    expect_revert(
        w.oracle_step(&a.publish()),
        "observations are stale; call RecordTick before publishing",
    );
}

/// Where every block is recorded, one absurd report that lasts one block moves the average by one clamped entry among many.
#[test]
fn one_absurd_report_moves_the_average_by_one_clamped_entry() {
    let (mut w, a) = averaged(WINDOW_MS);
    record_after(&mut w, a, 199 * BLOCK_MS);
    report(&mut w, a, Q64 * 1_000_000);
    record_after(&mut w, a, BLOCK_MS);
    report(&mut w, a, Q64);
    record_after(&mut w, a, 40 * BLOCK_MS);
    publish(&mut w, a);
    // The entry after the clamped one walks back to the true price in one step.
    let tick = i64::from(MAX_TICK_DELTA) / 240;
    let expected = tick_to_oracle_price(i32::try_from(tick).expect("a tick"));
    assert_eq!(published(&w).0, expected);
    assert!(expected < Q64 * 1_004 / 1_000);
}

/// The same report recorded once after an hour in which nobody recorded counts for the whole hour:
/// an entry applies the live price to all the time since the one before it, whenever the price was
/// reported. So a ring that nobody feeds is open to a price that lasted one block.
#[test]
fn one_absurd_report_after_an_unrecorded_hour_moves_the_average_a_lot() {
    let (mut w, a) = averaged(WINDOW_MS);
    record_after(&mut w, a, 450 * MINUTE_MS);
    w.set_now_ms(w.now_ms + 60 * MINUTE_MS);
    report(&mut w, a, Q64 * 1_000_000);
    w.oracle_step(&a.record()).expect("the record");
    report(&mut w, a, Q64);
    record_after(&mut w, a, BLOCK_MS);
    publish(&mut w, a);
    let (price, _) = published(&w);
    println!("GAP | one report after an unrecorded hour in 8.5 hours: {price}");
    assert!((Q64 * 111 / 100..Q64 * 112 / 100).contains(&price));
}

/// Only the source reports. Anyone may record and publish, and that moves nothing by itself.
#[test]
fn a_stranger_cannot_report_a_price() {
    const UNSIGNED: &str = "the price source must sign the transaction's root message";
    let (mut w, a) = averaged(WINDOW_MS);
    let (stranger, _) = w.signer("stranger");
    let step = a.report(2 * Q64);
    let unsigned = w.chain.send(step.root, &step.actors, &[], &step.message);
    expect_revert(unsigned, UNSIGNED);
    let by_another = w
        .chain
        .send(step.root, &step.actors, &[&stranger], &step.message);
    expect_revert(by_another, UNSIGNED);
    record_after(&mut w, a, BLOCK_MS);
    publish(&mut w, a);
    assert_eq!(published(&w).0, Q64);
}

/// A limit: the time stamp is the time of publishing. A source that died two days
/// ago still gives a price the engine takes for fresh, as long as anyone records and publishes.
#[test]
fn a_source_that_stopped_still_looks_fresh() {
    let (mut w, a) = averaged(48 * 60 * MINUTE_MS);
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    w.raise_ratio();
    report(&mut w, a, Q64);
    let last_report_ms = w.now_ms;
    w.set_now_ms(w.now_ms + 2 * 24 * 60 * MINUTE_MS);
    w.oracle_step(&a.record()).expect("the record");
    publish(&mut w, a);
    assert_eq!(published(&w), (Q64, w.now_ms));
    w.liquidate(owner.account, 0)
        .expect("nothing tells the engine");

    // The live price's own actor has the time, which a keeper or a monitor can read.
    assert_eq!(w.prices().live.last_updated, last_report_ms);
}

/// A limit: the ring averages all of its 2048 entries, whatever the window is called. With
/// one entry per 15 second block that is eight and a half hours, for a "34 minute" window too.
#[test]
fn a_full_ring_averages_its_entries_and_not_its_window() {
    let (mut w, a) = averaged(2_048_000);
    // Two hours after a move, more than three times the window. The ring is built here, because
    // 2048 records take minutes; the last record and the average are the real guest's.
    const MOVED: u64 = 480;
    let mut ring = w.prices().ring;
    let capacity = u64::from(OBSERVATIONS_CAPACITY);
    let tick = i64::from(price_to_tick(FALLEN));
    let (mut now_ms, mut sum) = (w.now_ms, 0);
    for (index, entry) in (0..capacity).zip(ring.entries.iter_mut()).skip(1) {
        now_ms += BLOCK_MS;
        if index > capacity - MOVED {
            sum += tick * i64::try_from(BLOCK_MS).expect("a time");
        }
        (entry.timestamp, entry.tick_cumulative) = (now_ms, sum);
    }
    (ring.write_index, ring.total_entries) = (0, capacity);
    ring.last_recorded_tick = price_to_tick(FALLEN);
    let state = OracleState::PriceObservations(ring).encode();
    w.chain.set_raw_state(a.observations(), state);
    w.set_now_ms(now_ms);
    report(&mut w, a, FALLEN);
    record_after(&mut w, a, BLOCK_MS);
    publish(&mut w, a);
    // From the entry after the overwritten one to the newest: 2047 steps, 480 of them moved.
    let expected = mean(&[
        (Q64, (capacity - 1 - MOVED) * BLOCK_MS),
        (FALLEN, MOVED * BLOCK_MS),
    ]);
    assert_eq!(published(&w).0, expected);
    // Less than a quarter of the way there.
    assert!((expected - Q64) * 4 < FALLEN - Q64);
}

/// A stablecoin that started on another price source moves to the average while an auction runs:
/// bids wait until the engine's admin accepts it, then pay the average.
#[test]
fn a_running_auction_moves_to_the_average() {
    let mut w = UpstreamWorld::new();
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    w.raise_ratio();
    w.liquidate(owner.account, 0).expect("the liquidation");

    let (key, source) = w.signer("reporter");
    let a = Average {
        program: w.chain.program("twap_oracle"),
        source,
        window_ms: WINDOW_MS,
    };
    (w.oracle_key, w.average) = (key, Some(a));
    let (coin, collateral) = (w.stable.definition(), w.collateral_def);
    w.oracle_step(&a.create(FALLEN)).expect("the first price");
    w.oracle_step(&a.open(coin, collateral))
        .expect("the window");
    let stable = w.stable.clone();
    let renamed = Message::SetMarketPriceOracle {
        oracle_account_id: a.price().account_id,
        oracle_program_id: a.price().program_account_id,
    };
    w.stable_admin(&stable, &renamed)
        .expect("the stablecoin names the average");
    refused(bid(&mut w, &owner, BID), EngineError::OracleMismatch);
    w.accept_host_oracle(a.price())
        .expect("the engine accepts it");
    w.oracle = a.price();
    record_after(&mut w, a, MINUTE_MS);
    publish(&mut w, a);
    bid(&mut w, &owner, BID).expect("the bid");
    let sold = w
        .auction_state(owner.account, 0)
        .expect("the auction")
        .collateral_sold;
    // 1.08 collateral per coin, less a discount of 2 to 3 % after a minute.
    assert!((11_020..11_140).contains(&sold), "sold {sold}");
}

/// The first time in the 90 minutes after a seizure at which a bid pays a bidder who needs 1 %,
/// at an auction with `schedule`. The market moved from 1 to 1.17 ten minutes before the
/// seizure, after eight and a half quiet hours that are all in the average.
fn first_paying_bid_after_a_crash(schedule: Vec<u32>) -> Option<u64> {
    let market = Q64 * 117 / 100;
    let (mut w, a) = averaged(WINDOW_MS);
    let args = CollateralArgs {
        schedule,
        ..UpstreamWorld::collateral_args()
    };
    w.set_collateral(args, risk_core::RiskArgs::legacy())
        .expect("the schedule");
    record_after(&mut w, a, 510 * MINUTE_MS);
    report(&mut w, a, market);
    record_after(&mut w, a, 10 * MINUTE_MS);
    publish(&mut w, a);
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    w.raise_ratio();
    w.liquidate(owner.account, 0).expect("the liquidation");
    let opened_ms = w.now_ms;
    let mut sold = 0;
    for _ in 0..18 {
        record_after(&mut w, a, 5 * MINUTE_MS);
        publish(&mut w, a);
        bid(&mut w, &owner, BID / 2).expect("the bid");
        let now = w
            .auction_state(owner.account, 0)
            .expect("the auction")
            .collateral_sold;
        let worth = (now.saturating_sub(sold) << 64) / market;
        sold = now;
        if worth.saturating_mul(100) >= BID / 2 * 101 {
            return Some(w.now_ms.saturating_sub(opened_ms) / MINUTE_MS);
        }
    }
    None
}

/// Right after a fast crash the average is still near the old price. A discount that ends at 10 %
/// cannot make up for that, and one that may climb to 20 % can.
#[test]
fn after_a_fast_crash_a_late_price_needs_a_larger_discount() {
    let to_ten = vec![0, 200, 2_700_000, 1_000];
    assert_eq!(first_paying_bid_after_a_crash(to_ten), None);
    let to_twenty = vec![0, 200, 5_400_000, 2_000];
    let minutes = first_paying_bid_after_a_crash(to_twenty);
    println!("CRASH | to 10 % in 45 min: none in 90 min | to 20 % in 90 min: {minutes:?} min");
    assert!(minutes.is_some_and(|minutes| (50..=85).contains(&minutes)));
}
