//! The SDK's risk presets (Plan 11, R11-7).

use sdk::{OracleBounds, recommended_risk_for};

#[test]
fn recommended_risk_for_halves_the_room_or_turns_chunking_off() {
    let on = recommended_risk_for(OracleBounds::Undeclared, 1_130_000, 1_300, 1_000);
    assert_eq!(on.max_liquidation_debt, 500_000);
    let off = recommended_risk_for(OracleBounds::Undeclared, 1_130_000, 1_300, 600_000);
    assert_eq!(off.max_liquidation_debt, 0);
    // Half the room equal to the floor is kept (the comparison is `<`).
    let at_floor = recommended_risk_for(OracleBounds::Undeclared, 1_100_000, 1_000, 500_000);
    assert_eq!(at_floor.max_liquidation_debt, 500_000);
}
