//! What the engine's own limits meet at upstream's stablecoin (review of Plan 16 step 5).
//!
//! The stablecoin applies its own debt floor (`minimum_debt_amount`) after the engine's
//! `min_remainder`, and takes the whole position when what would be left is under it. The
//! engine does not read that floor and does not need to: the rule is the one its own floor
//! already has (a remainder under the floor is seized with the chunk, ADR-078), the report
//! says what was taken, and the quote's cap check books it or refuses the whole liquidation.
//! The tests pin both outcomes with a stablecoin floor a hundred times the engine's.
//!
//! The pin bounds of a collateral type (`feed_min_raw`, `feed_max_raw`) are compared on this
//! kind with the price as the engine reads it: RAY, collateral per coin, after the pair's
//! order is resolved. They are not the oracle's raw `Q64.64` number.

use auction_engine_params::{EngineError, args::CollateralArgs};
use engine_core::check::{Refusal, fail_text};
use harness::expect_revert;
use lee::Actor;
use risk_core::{RiskArgs, RiskError};
use stablecoin_core::Message;
use twap_oracle_core::OraclePrice;
use upstream_host_tests::{Owner, Q64, RAY, Sent, Setup, UpstreamWorld};

/// The engine's chunk, in debt units.
const CHUNK: u128 = 50_000;
/// The stablecoin's own debt floor; the engine's is the test default, 100.
const STABLECOIN_FLOOR: u128 = 10_000;
const DEBT_CEILING: u128 = 1_000_000_000_000;

fn refused(result: Sent, err: impl Into<Refusal>) {
    expect_revert(result, &fail_text(err));
}

/// A world whose collateral type liquidates in chunks of [`CHUNK`] under `type_cap`, bound to
/// a stablecoin whose own floor is [`STABLECOIN_FLOOR`]. No stability fee: the accumulator
/// is one and debt units are normalized units.
fn chunked(type_cap: u128) -> UpstreamWorld {
    let mut w = UpstreamWorld::bare();
    w.init().expect("Init");
    let args = CollateralArgs {
        type_cap,
        ..UpstreamWorld::collateral_args()
    };
    assert!(args.debt_floor < STABLECOIN_FLOOR);
    let risk = RiskArgs {
        max_liquidation_debt: CHUNK,
        ..RiskArgs::legacy()
    };
    w.set_collateral(args, risk).expect("SetCollateral");
    let (stable, config) = (w.stable.clone(), w.config);
    w.bind(&stable, config).expect("the binding");
    let limits = Message::SetDebtLimits {
        minimum_debt_amount: STABLECOIN_FLOOR,
        debt_ceiling: DEBT_CEILING,
    };
    w.stable_admin(&stable, &limits)
        .expect("the stablecoin's admin sets its floor");
    w
}

/// A position of `debt` at three times its collateral, as every test here opens them.
fn position(w: &mut UpstreamWorld, label: &str, debt: u128) -> Owner {
    w.open_position(label, debt.saturating_mul(3), debt)
}

/// A debt of 59,000 against a chunk of 50,000: the 9,000 left would be above the engine's
/// floor and under the stablecoin's, so the stablecoin takes the whole position. With room
/// for it the auction opens on what was reported, more than the chunk. A debt of 65,000
/// leaves 15,000, above both floors, and is taken as a chunk.
#[test]
fn a_remainder_under_the_stablecoin_s_own_floor_is_seized_with_the_chunk() {
    let mut w = chunked(UpstreamWorld::collateral_args().type_cap);
    let small = position(&mut w, "small", 59_000);
    let large = position(&mut w, "large", 65_000);
    w.raise_ratio();

    w.liquidate(small.account, 0).expect("the liquidation");
    let auction = w.auction_state(small.account, 0).expect("an auction");
    assert_eq!(auction.debt_principal, 59_000);
    assert!(auction.debt_principal > CHUNK, "more than the chunk");
    assert_eq!(auction.collateral_seized, 3 * 59_000);
    let left = w.position(small.account).expect("the position stays");
    assert_eq!(
        (left.collateral_amount, left.normalized_debt_amount),
        (0, 0)
    );

    w.liquidate(large.account, 0).expect("a chunk");
    let auction = w.auction_state(large.account, 0).expect("an auction");
    assert_eq!(auction.debt_principal, CHUNK);
    let left = w.position(large.account).expect("the position stays");
    assert_eq!(left.normalized_debt_amount, 65_000 - CHUNK);
}

/// The same widening when the type's room holds a chunk but not the whole position: the
/// quote's cap check refuses the liquidation and nothing is seized. A position that leaves a
/// remainder above both floors still goes through in the same room.
#[test]
fn a_widened_seizure_over_the_room_is_refused_whole() {
    // Room for the first auction's target (44,000) and 56,000 more: a chunk's target is
    // 55,000, the whole 59,000 position's is 64,900.
    let mut w = chunked(100_000);
    let first = position(&mut w, "first", 40_000);
    let small = position(&mut w, "small", 59_000);
    let large = position(&mut w, "large", 65_000);
    w.raise_ratio();
    w.liquidate(first.account, 0)
        .expect("the first liquidation");
    assert_eq!(w.collateral_state().type_reserved, 44_000);

    refused(
        w.liquidate(small.account, 0),
        EngineError::CapacityExhausted,
    );
    assert_eq!(w.auction_state(small.account, 0), None);
    assert_eq!(w.balance(w.stable.vault(small.account)), 3 * 59_000);
    let kept = w.position(small.account).expect("the position stays");
    assert_eq!(kept.normalized_debt_amount, 59_000);
    assert_eq!(w.collateral_state().type_reserved, 44_000);

    w.liquidate(large.account, 0).expect("a chunk fits");
    let auction = w.auction_state(large.account, 0).expect("an auction");
    assert_eq!(auction.debt_principal, CHUNK);
    assert_eq!(w.collateral_state().type_reserved, 44_000 + 55_000);
}

/// The price with the collateral as its base asset: `q64` coins per collateral unit.
fn inverse(w: &UpstreamWorld, q64: u128) -> OraclePrice {
    OraclePrice {
        base_asset: w.collateral_def,
        quote_asset: w.stable.definition(),
        ..w.quote(q64)
    }
}

/// Pin bounds of 0.8 and 1.25 collateral per coin, in RAY. A quote of 1.25 coins per
/// collateral unit is 0.8 collateral per coin, the lower bound, and is refused as pinned; a
/// quote of 1.25 collateral per coin is the upper bound and is refused as pinned; a quote of
/// one is priced, though its raw `Q64.64` number is far below both bounds.
#[test]
fn the_pin_bounds_are_ray_collateral_per_coin_whichever_way_the_pair_is_quoted() {
    let mut w = UpstreamWorld::bare();
    w.init().expect("Init");
    let risk = RiskArgs {
        feed_min_raw: RAY / 5 * 4,
        feed_max_raw: RAY / 4 * 5,
        ..RiskArgs::legacy()
    };
    w.set_collateral(UpstreamWorld::collateral_args(), risk)
        .expect("pin bounds are accepted on this kind");
    let (stable, config) = (w.stable.clone(), w.config);
    w.bind(&stable, config).expect("the binding");
    let owner = position(&mut w, "owner", 100_000);
    w.raise_ratio();
    let five_quarters = Q64 / 4 * 5;
    assert!(
        five_quarters < RAY / 5 * 4,
        "as a raw number it is under both"
    );

    let at_the_lower_bound = inverse(&w, five_quarters);
    w.publish(at_the_lower_bound);
    refused(w.liquidate(owner.account, 0), RiskError::PriceFeedPinned);
    let at_the_upper_bound = w.quote(five_quarters);
    w.publish(at_the_upper_bound);
    refused(w.liquidate(owner.account, 0), RiskError::PriceFeedPinned);
    assert_eq!(w.auction_state(owner.account, 0), None);

    let one = inverse(&w, Q64);
    w.publish(one);
    w.liquidate(owner.account, 0)
        .expect("a price inside the bounds is priced");
}

/// Review M2: the stablecoin's admin binds another actor while an auction runs. The auction
/// still takes its bid (a bid does not need the binding), but the freeze is the stablecoin's
/// to accept: a `CheckSolvency` that has to freeze reverts until the config is bound again.
#[test]
fn a_freeze_from_a_config_the_stablecoin_no_longer_names_reverts() {
    const BIG_DEBT: u128 = 1_000_000;
    const BIG_COLLATERAL: u128 = 1_100_000;
    let mut w = UpstreamWorld::new_with(Setup {
        min_ratio_ray: RAY * 11 / 10,
        ..Setup::default()
    });
    let owner = w.open_position("owner", BIG_COLLATERAL, BIG_DEBT);
    w.raise_ratio();
    w.publish_ray(RAY * 11 / 10);
    w.liquidate(owner.account, 0).expect("the liquidation");

    let stable = w.stable.clone();
    let (_, stranger) = w.signer("stranger");
    w.bind(&stable, Actor::new(stranger, w.engine))
        .expect("the admin binds another actor");
    let bidder = owner.coins_key.clone();
    w.bid(&bidder, owner.collateral, (owner.account, 0), (BIG_DEBT, 1))
        .expect("a bid does not need the binding");
    let settled = w.auction_state(owner.account, 0).expect("an auction");
    assert!(settled.debt_raised < settled.debt_principal, "a shortfall");

    assert!(w.check_solvency().is_err(), "the freeze is refused");
    assert!(!w.stable_engine().parameters.is_frozen);

    let config = w.config;
    w.bind(&stable, config).expect("the admin binds the config");
    w.check_solvency().expect("CheckSolvency");
    assert!(w.stable_engine().parameters.is_frozen);
}
