//! Bounds of the Plan 11 `RiskArgs` fields (R11-5): the health cap and the chunk size.

use crate::args::RiskArgs;

const MAX_AGE: u64 = 600_000;
const BAND_LO: u32 = 9_000;
const BAND_HI: u32 = 11_000;
const DEBT_FLOOR: u128 = 1_000;

fn field(r: RiskArgs) -> Result<(), &'static str> {
    r.validate(MAX_AGE, BAND_LO, BAND_HI, DEBT_FLOOR)
        .map_err(|e| e.field)
}

#[test]
fn legacy_and_recommended_validate() {
    assert_eq!(field(RiskArgs::legacy()), Ok(()));
    assert_eq!(field(RiskArgs::recommended()), Ok(()));
}

#[test]
fn slope_above_50_000_is_refused() {
    let at = RiskArgs {
        health_slope_bps: 50_000,
        ..RiskArgs::recommended()
    };
    assert_eq!(field(at), Ok(()));
    let over = RiskArgs {
        health_slope_bps: 50_001,
        ..RiskArgs::recommended()
    };
    assert_eq!(field(over), Err("health_slope_bps"));
}

#[test]
fn floor_above_the_max_discount_is_refused() {
    let at = RiskArgs {
        health_floor_bps: 3_000,
        ..RiskArgs::recommended()
    };
    assert_eq!(field(at), Ok(()));
    let over = RiskArgs {
        health_floor_bps: 3_001,
        ..RiskArgs::recommended()
    };
    assert_eq!(field(over), Err("health_floor_bps"));
}

#[test]
fn floor_without_slope_is_refused() {
    let r = RiskArgs {
        health_slope_bps: 0,
        health_floor_bps: 500,
        ..RiskArgs::recommended()
    };
    assert_eq!(field(r), Err("health_floor_bps"));
}

#[test]
fn chunk_below_the_debt_floor_is_refused() {
    let r = RiskArgs {
        max_liquidation_debt: 999,
        ..RiskArgs::recommended()
    };
    assert_eq!(field(r), Err("max_liquidation_debt"));
}

#[test]
fn chunk_zero_or_at_the_floor_is_accepted() {
    for chunk in [0, 1_000] {
        let r = RiskArgs {
            max_liquidation_debt: chunk,
            ..RiskArgs::recommended()
        };
        assert_eq!(field(r), Ok(()), "chunk {chunk}");
    }
}
