//! The stairstep preset for private bidding (Plan 11, spec §3.6, ADR-079): a private bid's
//! quote must not move while the bid is proved, so each step of the schedule outlasts the
//! measured proving time plus the clock slack.
//!
//! Numbers: the Tier 2 world (R = 0.5 RAY, host ratio 200 %) with the oracle at 0.5 RAY and the
//! type's schedule set to `stairstep_private()` (2 % rising 2.5 points every 30 min), 500_000
//! collateral and 600_000 debt, liquidated whole; the quote is that of a 100_000 coin bid. The
//! recommended preset's health cap is on but clips nothing: the position is 1_666 bps under, so
//! the cap is the stairstep's own last point (950), and the stored schedule is the preset's.

use auction_engine_params::args::CollateralArgs;
use engine_core::{
    bid::{BidQuote, quote},
    check::MAX_SLACK_MS,
    state::{AuctionState, recs_from_schedule},
};
use harness::{
    World,
    tier2::{recommended_no_grace, tier2_collateral_args},
    world::RAY,
};
use lee::AccountId;
use risk_core::presets::{PRIVATE_BID_PROVE_MS, stairstep_private};

const COLLATERAL: u128 = 500_000;
const DEBT: u128 = 600_000;
/// The oracle price, = R.
const P: u128 = RAY / 2;
/// The chain time the position opens at, ms.
const T0: u64 = 1_000_000;
/// The recommended preset's sample spacing, ms.
const SPACING_MS: u64 = 300_000;
/// The partial bid whose quote is simulated.
const BID_IN: u128 = 100_000;
/// One step of the private stairstep, ms.
const STEP_MS: u64 = 1_800_000;
/// How long into the auction the first quote is taken, ms.
const FIRST_QUOTE_MS: u64 = 60_000;

/// The schedule as the `SetCollateral` argument's flat `elapsed_ms, discount_bps` words.
fn stairstep_words() -> Vec<u32> {
    stairstep_private()
        .points()
        .iter()
        .flat_map(|p| {
            [
                u32::try_from(p.elapsed_ms).expect("elapsed fits a word"),
                u32::from(p.discount_bps),
            ]
        })
        .collect()
}

/// A Tier 2 world whose type carries the private stairstep, with one liquidated position.
fn liquidated() -> (World, AccountId) {
    let mut w = World::new_tier2(recommended_no_grace());
    let args = CollateralArgs {
        schedule: stairstep_words(),
        ..tier2_collateral_args()
    };
    let set = w.set_collateral_msg_with(args, recommended_no_grace());
    let key = w.admin_key.clone();
    w.send_engine(w.admin, &[&key], &set)
        .expect("SetCollateral succeeds");
    w.set_now_ms(T0);
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.set_price(P);
    w.warm_twap(P, 3, SPACING_MS);
    let now = w.now_ms.checked_add(1_000).expect("time fits");
    w.set_now_ms(now);
    w.liquidate(position, 0).expect("the keeper liquidates");
    (w, position)
}

/// The collateral the bid `BID_IN` would receive if it were quoted at `now_ms`.
fn quoted_out(w: &World, a: &AuctionState, now_ms: u64) -> u128 {
    let coll = w.collateral_state();
    let params = coll.collateral_params().expect("params");
    let q = BidQuote {
        max_debt_in: BID_IN,
        min_collateral_out: 0,
        price_ray: P,
        now_ms,
        paused_total_ms: coll.paused_total_ms,
        min_bid: params.min_bid,
        chost: params.chost().expect("chost"),
        paused_since_ms: coll.paused_since_ms,
        fallback: false,
    };
    quote(a, &q).expect("the bid quotes").fill.collateral_out
}

#[test]
fn stairstep_step_exceeds_measured_private_proving_time() {
    assert_eq!(PRIVATE_BID_PROVE_MS * 3 / 2 + MAX_SLACK_MS, 1_707_300);
    const { assert!(STEP_MS > PRIVATE_BID_PROVE_MS * 3 / 2 + MAX_SLACK_MS) };
}

#[test]
fn stairstep_auction_quote_survives_a_proving_window() {
    let (w, position) = liquidated();
    let a = AuctionState::decode(
        &w.chain
            .raw_state(w.auction(position, 0))
            .expect("an auction state"),
    )
    .expect("decodes");
    assert_eq!(
        a.schedule,
        recs_from_schedule(&stairstep_private()),
        "the auction carries the stairstep, uncapped"
    );

    let first = a.start_ms.checked_add(FIRST_QUOTE_MS).expect("time fits");
    let proving_window = PRIVATE_BID_PROVE_MS
        .checked_mul(3)
        .and_then(|t| t.checked_div(2))
        .expect("the window fits");
    let after_proving = first.checked_add(proving_window).expect("time fits");
    let next_step = a.start_ms.checked_add(STEP_MS).expect("time fits");
    assert!(after_proving < next_step, "the window ends inside the step");

    let at_first = quoted_out(&w, &a, first);
    assert_eq!(quoted_out(&w, &a, after_proving), at_first);
    assert!(quoted_out(&w, &a, next_step) > at_first);
}
