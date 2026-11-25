//! Chunked liquidation fitted to the free room (Plan 11, spec §3.5, ADR-078): the config asks the
//! host to seize at most one chunk of an unsafe position's debt, sized by the configured chunk
//! and by the room the debt caps still have; the rest stays for the next liquidation.
//!
//! Numbers: the Tier 2 world (R = 0.5 RAY, host ratio 200 %, penalty 10 %, `debt_floor` 100,
//! grace off, health cap off) and a position of 1_100_000 collateral and 1_000_000 debt, whose
//! scenario price 0.68 RAY is unsafe and inside the band. A chunk of 400_000 debt has the
//! target `ceil(400_000 * 1.1) = 440_000`.

use auction_engine_params::{EngineError, args::CollateralArgs};
use engine_core::{
    check::fail_text,
    state::{AuctionState, LiquidationRecordState},
};
use harness::{
    World, expect_revert, invariants,
    tier2::{recommended_no_grace, tier2_collateral_args},
};
use lee::{AccountId, Actor};
use mock_host_core::Position;
use risk_core::RiskArgs;

const COLLATERAL: u128 = 1_100_000;
const DEBT: u128 = 1_000_000;
const CHUNK: u128 = 400_000;
/// `CollateralArgs::defaults_for_tests().type_cap`.
const TYPE_CAP: u128 = 5_000_000;
/// The chain time of every liquidation and bid, ms.
const T: u64 = 1_000_000;
/// A bidder's stablecoin, enough for every auction in a test.
const FUNDS: u128 = 3_000_000;

/// The Tier 2 world with chunk size `chunk`, the TWAP, health cap and grace off, and `type_cap`.
fn world(chunk: u128, type_cap: u128) -> World {
    let risk = RiskArgs {
        health_slope_bps: 0,
        health_floor_bps: 0,
        twap_window_ms: 0,
        twap_min_spacing_ms: 0,
        twap_min_obs: 0,
        max_spot_twap_dev_bps: 0,
        stale_bid_max_age_ms: 0,
        max_liquidation_debt: chunk,
        ..recommended_no_grace()
    };
    let mut w = World::new_tier2(risk);
    if type_cap != TYPE_CAP {
        let args = CollateralArgs {
            type_cap,
            ..tier2_collateral_args()
        };
        let set = w.set_collateral_msg_with(args, risk);
        let key = w.admin_key.clone();
        w.send_engine(w.admin, &[&key], &set)
            .expect("the type cap is set");
    }
    w.set_now_ms(T);
    w
}

fn auction(w: &World, position: AccountId, nonce: u64) -> AuctionState {
    w.chain
        .raw_state(w.auction(position, nonce))
        .and_then(|bytes| AuctionState::decode(&bytes))
        .expect("an auction state")
}

fn record_count(w: &World, position: AccountId) -> Option<u64> {
    w.chain
        .raw_state(w.record(position))
        .and_then(|bytes| LiquidationRecordState::decode(&bytes))
        .map(|record| record.count)
}

fn position_state(w: &World, position: AccountId) -> Position {
    w.chain
        .raw_state(Actor::new(position, w.host_prog))
        .and_then(|bytes| Position::decode(&bytes))
        .expect("a position")
}

/// Liquidates `position` until nothing is left, as auctions 0, 1, ...; returns their count.
fn liquidate_all(w: &mut World, position: AccountId) -> u64 {
    let mut nonce = 0_u64;
    while position_state(w, position).normalized_debt > 0 {
        w.liquidate(position, nonce).expect("the keeper liquidates");
        invariants::check(w);
        nonce = nonce.checked_add(1).expect("few auctions");
        assert!(nonce < 20, "the chunks must end");
    }
    nonce
}

fn sum(values: impl Iterator<Item = u128>) -> u128 {
    values.fold(0_u128, |acc, v| acc.checked_add(v).expect("sum fits"))
}

/// The raw states a refused liquidation must leave alone.
fn snapshot(w: &World, position: AccountId) -> Vec<Option<Vec<u8>>> {
    [
        w.params,
        Actor::new(position, w.host_prog),
        w.record(position),
        w.collateral,
        w.config,
    ]
    .into_iter()
    .map(|actor| w.chain.raw_state(actor))
    .collect()
}

#[test]
fn oversized_position_is_liquidated_in_chunks() {
    let mut w = world(CHUNK, TYPE_CAP);
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    let count = liquidate_all(&mut w, position);

    assert_eq!(count, 3, "400_000 + 400_000 + 200_000");
    let debts: Vec<u128> = (0..count)
        .map(|n| auction(&w, position, n).debt_principal)
        .collect();
    let (last, rest) = debts.split_last().expect("auctions");
    assert!(rest.iter().all(|d| *d <= CHUNK), "{debts:?}");
    assert!(*last <= CHUNK, "{debts:?}");
    assert_eq!(sum(debts.iter().copied()), DEBT);
    let end = position_state(&w, position);
    assert_eq!((end.collateral, end.normalized_debt), (0, 0));
}

#[test]
fn chunk_fits_the_free_room() {
    // type cap 700_000: the first chunk (500_000 -> target 550_000) leaves room 150_000, which
    // holds debt floor(150_000 * 10_000 / 11_000) = 136_363.
    let mut w = world(500_000, 700_000);
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.liquidate(position, 0).expect("the first chunk");
    invariants::check(&w);
    let first = auction(&w, position, 0);
    assert_eq!(first.debt_principal, 500_000);
    assert_eq!(first.amount_to_raise, 550_000);

    w.liquidate(position, 1).expect("the second chunk");
    invariants::check(&w);
    let second = auction(&w, position, 1);
    assert_eq!(second.debt_principal, 136_363);
    // ceil(136_363 * 1.1) = 150_000: the second target fills the room exactly.
    assert_eq!(second.amount_to_raise, 150_000);
    assert_eq!(
        700_000_u128.checked_sub(first.reserved_amount),
        Some(150_000)
    );
    assert_eq!(
        DEBT.checked_sub(500_000 + 136_363),
        Some(position_state(&w, position).normalized_debt)
    );
}

#[test]
fn chunks_use_increasing_nonces() {
    let mut w = world(CHUNK, TYPE_CAP);
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    assert_eq!(record_count(&w, position), None);
    for nonce in 0..3_u64 {
        w.liquidate(position, nonce).expect("the chunk");
        assert_eq!(record_count(&w, position), nonce.checked_add(1));
    }
    expect_revert(
        w.liquidate(position, 2),
        &fail_text(EngineError::NonceMismatch),
    );
}

/// Every auction of `position` bought out at its start: `(debt_raised, collateral_sold)` sums.
fn bought_out(w: &mut World, position: AccountId, count: u64) -> (u128, u128) {
    let bidder = w.fund_bidder("bidder", FUNDS);
    for nonce in 0..count {
        let target = auction(w, position, nonce).amount_to_raise;
        w.bid(&bidder, position, nonce, (target, 0))
            .expect("the bid buys the auction out");
        invariants::check(w);
    }
    let states: Vec<AuctionState> = (0..count).map(|n| auction(w, position, n)).collect();
    (
        sum(states.iter().map(|a| a.debt_raised)),
        sum(states.iter().map(|a| a.collateral_sold)),
    )
}

#[test]
fn split_liquidation_neutrality() {
    let mut chunked = world(CHUNK, TYPE_CAP);
    let position = chunked.open_unsafe_position(COLLATERAL, DEBT);
    let count = liquidate_all(&mut chunked, position);
    let (raised, sold) = bought_out(&mut chunked, position, count);

    let mut whole = world(0, TYPE_CAP);
    let twin = whole.open_unsafe_position(COLLATERAL, DEBT);
    assert_eq!(twin, position, "the worlds are deterministic");
    assert_eq!(liquidate_all(&mut whole, twin), 1);
    let (whole_raised, whole_sold) = bought_out(&mut whole, twin, 1);

    assert_eq!(raised, whole_raised);
    assert_eq!(raised, DEBT);
    assert!(
        sold.abs_diff(whole_sold) <= u128::from(count),
        "chunks sold {sold}, whole sold {whole_sold}"
    );

    // The keeper reward is paid per chunk (ADR-078, owner decision D6), not per position. Each
    // auction here pays `min(tip 5 + 10 bps of its debt, reward_cap 50, its penalty)` = 50 coin
    // (405, 405 and 205 before the cap), at the published price
    // `floor(1_000_000 * 0.75 RAY / 1_100_000)` = 0.6818 RAY: `floor(50 * 0.6818)` = 34 collateral.
    // Three chunks pay 3 * 34 = 102, the whole liquidation 34.
    let reward = |w: &World| w.collateral_balance(w.keeper);
    assert_eq!(reward(&whole), 34);
    assert_eq!(reward(&chunked), 102);
    assert_eq!(
        Some(reward(&chunked)),
        reward(&whole).checked_mul(u128::from(count))
    );
}

#[test]
fn capacity_refusal_moves_nothing() {
    // type cap 550_000: the first chunk (500_000 -> target 550_000) fills it.
    let mut w = world(500_000, 550_000);
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.liquidate(position, 0)
        .expect("the first chunk fills the cap");
    invariants::check(&w);

    let before = snapshot(&w, position);
    expect_revert(
        w.liquidate(position, 1),
        &fail_text(EngineError::CapacityExhausted),
    );
    assert_eq!(snapshot(&w, position), before);
    assert_eq!(record_count(&w, position), Some(1));
    assert_eq!(
        Some(position_state(&w, position).normalized_debt),
        DEBT.checked_sub(500_000)
    );
    invariants::check(&w);
}

#[test]
fn a_dust_remainder_over_the_room_is_refused_when_not_alone() {
    // type cap 600_000. Position A (debt 400_000, target 440_000) leaves room 160_000, which
    // holds debt 145_454. Position B has debt 145_500: the remainder 46 is below the debt floor
    // (100), so the host seizes it whole, and its target 160_050 is over the room.
    let mut w = world(1_000_000, 600_000);
    let a = w.open_unsafe_position(440_000, 400_000);
    let b = w.open_unsafe_position(160_050, 145_500);
    w.liquidate(a, 0).expect("A is liquidated whole");
    invariants::check(&w);

    let before = snapshot(&w, b);
    expect_revert(
        w.liquidate(b, 0),
        &fail_text(EngineError::CapacityExhausted),
    );
    assert_eq!(snapshot(&w, b), before);
    assert_eq!(record_count(&w, b), None);
    let kept = position_state(&w, b);
    assert_eq!((kept.collateral, kept.normalized_debt), (160_050, 145_500));
    invariants::check(&w);
}
