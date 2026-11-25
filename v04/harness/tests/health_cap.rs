//! The health cap in the engine (Plan 11, spec §3.4, ADR-077): `Seized` caps the auction's
//! discount schedule by how far below the host's minimum ratio the position was, and stores the
//! capped schedule in the auction, so a later `SetCollateral` cannot change it.
//!
//! Numbers: the Tier 2 world (R = 0.5 RAY, host ratio 200 %, the recommended preset's cap: slope
//! 10_000, floor 500) with the oracle at 0.5 RAY. A position of 599_000 collateral and 600_000
//! debt is 16 bps under water there (value 1_198_000 coin against 1_200_000 required), so the cap
//! is the floor, 500 bps, and the schedule of the type (2 % rising to 10 %) ends at 5 %.

use auction_engine_params::args::CollateralArgs;
use engine_core::state::{AuctionPhase, AuctionState};
use harness::{
    World,
    bidding::Bidder,
    invariants,
    tier2::{recommended_no_grace, recommended_no_health, tier2_collateral_args},
    world::RAY,
};
use lee::{AccountId, Actor};
use mock_host_core::Position;
use risk_core::RiskArgs;

const COLLATERAL: u128 = 599_000;
const DEBT: u128 = 600_000;
/// The auction's target: the debt plus the 10 % penalty.
const TARGET: u128 = 660_000;
/// The oracle price, = R.
const P: u128 = RAY / 2;
/// The recommended preset's sample spacing, ms.
const SPACING: u64 = 300_000;
/// The chain time the position opens at, ms.
const T0: u64 = 1_000_000;
/// A bidder's stablecoin.
const FUNDS: u128 = 1_000_000;
/// The capped end of the schedule, bps.
const FLOOR_BPS: u16 = 500;

fn auction(w: &World, position: AccountId, nonce: u64) -> AuctionState {
    w.chain
        .raw_state(w.auction(position, nonce))
        .and_then(|bytes| AuctionState::decode(&bytes))
        .expect("an auction state")
}

fn last_discount(a: &AuctionState) -> Option<u16> {
    a.schedule.last().map(|p| p.discount_bps)
}

fn set_collateral(w: &mut World, args: CollateralArgs, risk: RiskArgs) {
    let set = w.set_collateral_msg_with(args, risk);
    let key = w.admin_key.clone();
    w.send_engine(w.admin, &[&key], &set)
        .expect("SetCollateral succeeds");
}

/// The recommended preset's world with one barely unsafe position, liquidated whole at once.
fn liquidated() -> (World, AccountId, Bidder) {
    let mut w = World::new_tier2(recommended_no_grace());
    w.set_now_ms(T0);
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.set_price(P);
    w.warm_twap(P, 3, SPACING);
    let now = w.now_ms.checked_add(1_000).expect("time fits");
    w.set_now_ms(now);
    w.liquidate(position, 0).expect("the keeper liquidates");
    let bidder = w.fund_bidder("bidder", FUNDS);
    invariants::check(&w);
    (w, position, bidder)
}

#[test]
fn health_cap_is_snapshotted_at_seize() {
    let (mut w, position, _) = liquidated();
    let a = auction(&w, position, 0);
    assert_eq!(last_discount(&a), Some(FLOOR_BPS));
    let first = a.schedule.first().map(|p| p.discount_bps);
    assert_eq!(first, Some(200), "the first point is under the cap");

    // The cap goes off for the type; the open auction keeps the schedule it was seized with.
    set_collateral(&mut w, tier2_collateral_args(), recommended_no_health());
    assert_eq!(w.collateral_state().ext.risk.health_slope_bps, 0);
    assert_eq!(auction(&w, position, 0).schedule, a.schedule);
    assert_eq!(last_discount(&auction(&w, position, 0)), Some(FLOOR_BPS));
    invariants::check(&w);
}

#[test]
fn capped_auction_still_clears_at_the_floor() {
    let (mut w, position, bidder) = liquidated();
    let a = auction(&w, position, 0);
    // Past the end of the schedule (2_700_000 ms), keeping the feed live.
    let late = a.start_ms.checked_add(3_000_000).expect("time fits");
    w.advance_observed(late, P);
    let clock = w.collateral_state().pause_clock();
    let elapsed = clock.effective_elapsed(a.start_ms, a.type_paused_total_at_start, w.now_ms);
    let at_floor = a.to_core().expect("core").schedule.discount_ray(elapsed);
    assert_eq!(
        Some(at_floor),
        u128::from(FLOOR_BPS).checked_mul(RAY / 10_000)
    );

    let before = w.collateral_balance(bidder.account);
    w.bid(&bidder, position, 0, (TARGET, 0))
        .expect("the bid fills");
    invariants::check(&w);
    let out = w
        .collateral_balance(bidder.account)
        .checked_sub(before)
        .expect("the bidder gains collateral");
    // At price 0.5 and a 5 % discount: floor(660_000 * 0.5 / 0.95).
    assert_eq!(out, 347_368);
    let done = auction(&w, position, 0);
    assert_eq!(done.phase, AuctionPhase::Settled);
    assert_eq!(
        done.debt_raised.checked_add(done.penalty_raised),
        Some(TARGET)
    );
}

const CHUNK_COLLATERAL: u128 = 1_198_000;
const CHUNK_DEBT: u128 = 1_200_000;
const CHUNK: u128 = 400_000;
/// The chain time of the chunk tests, ms.
const T: u64 = 1_000_000;

/// The preset with the cap on, chunks of `chunk`, and TWAP, stale bids and grace off.
fn chunk_risk(chunk: u128, floor_bps: u16) -> RiskArgs {
    RiskArgs {
        health_slope_bps: 10_000,
        health_floor_bps: floor_bps,
        twap_window_ms: 0,
        twap_min_spacing_ms: 0,
        twap_min_obs: 0,
        max_spot_twap_dev_bps: 0,
        stale_bid_max_age_ms: 0,
        max_liquidation_debt: chunk,
        ..recommended_no_grace()
    }
}

/// A chunking world with a position of `collateral` and [`CHUNK_DEBT`] at 0.5 RAY.
fn chunked(collateral: u128) -> (World, AccountId) {
    let mut w = World::new_tier2(chunk_risk(CHUNK, FLOOR_BPS));
    w.set_now_ms(T);
    let position = w.open_unsafe_position(collateral, CHUNK_DEBT);
    w.set_price(P);
    (w, position)
}

fn remaining_debt(w: &World, position: AccountId) -> u128 {
    w.chain
        .raw_state(Actor::new(position, w.host_prog))
        .and_then(|bytes| Position::decode(&bytes))
        .map(|p| p.normalized_debt)
        .expect("a position")
}

/// A position well under water: value 2_200_000 coin against 2_400_000 required, so it is
/// 833 bps under (floor(200_000 * 10_000 / 2_400_000)) and the cap is
/// `min(1_000, max(500, 200, 833))` = 833. A chunk of a third of the debt carries a third of the
/// collateral, so its own health is the position's. A regression that fed the whole position's
/// collateral with the chunk's debt would see a healthy chunk (the floor, 500), and the chunk's
/// collateral with the whole debt would see 1_000.
#[test]
fn a_chunk_has_the_health_of_its_position() {
    let (mut w, position) = chunked(1_100_000);
    w.liquidate(position, 0).expect("the first chunk");
    w.liquidate(position, 1).expect("the second chunk");
    invariants::check(&w);
    let (first, second) = (auction(&w, position, 0), auction(&w, position, 1));
    assert_eq!(first.debt_principal, CHUNK);
    assert_eq!(second.debt_principal, CHUNK);
    assert_eq!(last_discount(&first), Some(833));
    assert_eq!(last_discount(&second), Some(833));
    assert_eq!(first.schedule, second.schedule);
}

#[test]
fn a_setting_change_between_chunks_binds_only_the_next_chunk() {
    let (mut w, position) = chunked(CHUNK_COLLATERAL);
    w.liquidate(position, 0).expect("the first chunk");
    let first = auction(&w, position, 0);
    assert_eq!(last_discount(&first), Some(FLOOR_BPS));

    // A new floor and a smaller chunk, between the two chunks.
    set_collateral(&mut w, tier2_collateral_args(), chunk_risk(300_000, 800));
    assert_eq!(
        auction(&w, position, 0),
        first,
        "the first auction is untouched"
    );

    w.liquidate(position, 1).expect("the second chunk");
    invariants::check(&w);
    let second = auction(&w, position, 1);
    assert_eq!(second.debt_principal, 300_000, "sized by the new chunk");
    assert_eq!(last_discount(&second), Some(800), "capped by the new floor");
    assert_eq!(auction(&w, position, 0), first);
    assert_eq!(
        CHUNK
            .checked_add(300_000)
            .and_then(|s| CHUNK_DEBT.checked_sub(s)),
        Some(remaining_debt(&w, position))
    );
}
