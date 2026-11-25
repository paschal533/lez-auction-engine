//! `quote_seized` with the health cap (Plan 11 Task 6, ADR-077): the capped schedule is what the
//! quote, the stale cap and the opened auction use.

use auction_core::{
    schedule::{Schedule, SchedulePoint},
    units::RAY,
};
use risk_core::{RiskArgs, stale_cap};

use crate::{
    ext::CollateralExt,
    liquidation::{AuctionIdentity, SeizeReport, awaiting_seize, quote_seized},
    scratch::QuoteCtx,
    state::{
        CollateralState, SchedulePointRec,
        fixtures::{actor, coll, id},
        recs_from_schedule,
    },
};

const MIN_CR: u128 = 2 * RAY;

fn standard() -> Schedule {
    Schedule::new(&[
        SchedulePoint {
            elapsed_ms: 0,
            discount_bps: 200,
        },
        SchedulePoint {
            elapsed_ms: 2_700_000,
            discount_bps: 1_000,
        },
    ])
    .expect("valid")
}

fn ctx(risk: RiskArgs) -> QuoteCtx {
    QuoteCtx {
        price_ray: RAY / 2,
        global_cap: 10_000_000,
        global_reserved: 0,
        collateral: CollateralState {
            type_cap: 5_000_000,
            type_reserved: 0,
            paused_total_ms: 0,
            schedule: recs_from_schedule(&standard()),
            ext: CollateralExt::new(risk),
            ..coll()
        },
        min_cr_ray: MIN_CR,
    }
}

fn identity() -> AuctionIdentity {
    AuctionIdentity {
        config: id(1),
        position: id(2),
        nonce: 0,
        host: actor(3, 4),
        keeper: id(5),
        start_ms: 1_000,
        token: id(8),
        stable_def: id(6),
    }
}

/// `(599_000, 600_000)` at price 0.5 and a 200 % minimum: 16 bps under, so the cap is the floor.
fn report() -> SeizeReport {
    SeizeReport {
        owner: id(9),
        collateral: 599_000,
        nominal_debt: 600_000,
    }
}

fn opened_schedule(risk: RiskArgs) -> (Vec<SchedulePointRec>, u128) {
    let c = ctx(risk);
    let awaiting = awaiting_seize(&identity(), c.clone());
    let (a, _) = quote_seized(&awaiting, &c, &report()).expect("quotes");
    (a.schedule, a.stale_cap_ray)
}

#[test]
fn legacy_slope_leaves_the_schedule_untouched() {
    let (schedule, _) = opened_schedule(RiskArgs::legacy());
    assert_eq!(schedule, recs_from_schedule(&standard()));
}

#[test]
fn the_opened_auction_stores_the_capped_schedule() {
    let risk = RiskArgs {
        health_slope_bps: 10_000,
        health_floor_bps: 500,
        ..RiskArgs::legacy()
    };
    let (schedule, _) = opened_schedule(risk);
    assert_eq!(
        schedule.iter().map(|p| p.discount_bps).collect::<Vec<_>>(),
        [200, 500]
    );
    assert_eq!(schedule.last().map(|p| p.discount_bps), Some(500));
}

#[test]
fn the_stale_cap_uses_the_capped_schedule() {
    let risk = RiskArgs {
        health_slope_bps: 10_000,
        health_floor_bps: 500,
        ..RiskArgs::recommended()
    };
    assert!(risk.d4_on());
    let (_, stale) = opened_schedule(risk);
    // Hand-built, not read back from the auction: the standard schedule capped at 500 bps.
    let capped = Schedule::new(&[
        SchedulePoint {
            elapsed_ms: 0,
            discount_bps: 200,
        },
        SchedulePoint {
            elapsed_ms: 2_700_000,
            discount_bps: 500,
        },
    ])
    .expect("valid");
    assert_eq!(stale, stale_cap(RAY / 2, &capped).expect("fits"));
    assert_ne!(
        stale,
        stale_cap(RAY / 2, &standard()).expect("fits"),
        "the uncapped schedule would give another cap"
    );
}
