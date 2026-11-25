//! The health-aware discount cap (Plan 11, spec §3.4, ADR-077): how far a position is below the
//! host's minimum collateral ratio decides the largest discount its auction may reach. The
//! deeper under water, the more of the schedule is allowed; a barely unsafe position keeps a
//! small discount, so its owner is not over-penalised.

use alloc::vec::Vec;
use auction_core::{
    schedule::{Schedule, SchedulePoint},
    units::RAY,
};

use crate::math::{mul_div_ceil, mul_div_floor};

/// 100 % in basis points: the deepest `under_bps` and the divisor of the slope.
const MAX_UNDER_BPS: u16 = 10_000;

/// A position seen at the engine's liquidation price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HealthInput {
    pub collateral: u128,
    pub debt: u128,
    /// Collateral per coin, in RAY (the engine's price convention).
    pub p_liq_ray: u128,
    /// The host's minimum collateral ratio, in RAY.
    pub min_cr_ray: u128,
}

/// 0..=10_000: how far below the host's minimum ratio the position is at `p_liq_ray` (R11-6).
///
/// `value = floor(collateral * RAY / p)` in coins, `required = ceil(debt * min_cr / RAY)`, and
/// the shortfall `floor((required - value) * 10_000 / required)`. A position at or above the
/// ratio gives 0. Overflow or a zero divisor never refuses: a `value` overflow, `p == 0` or
/// `debt == 0` give 0 (healthiest case); a `required` overflow gives 10_000 (deepest case). The
/// order matters: a `value` overflow returns 0 before `required` is computed, so when both
/// overflow the result is 0.
#[must_use]
pub fn under_bps(input: &HealthInput) -> u16 {
    if input.p_liq_ray == 0 || input.debt == 0 {
        return 0;
    }
    let Ok(value) = mul_div_floor(input.collateral, RAY, input.p_liq_ray) else {
        return 0;
    };
    let Ok(required) = mul_div_ceil(input.debt, input.min_cr_ray, RAY) else {
        return MAX_UNDER_BPS;
    };
    let Some(shortfall) = required.checked_sub(value).filter(|s| *s > 0) else {
        return 0;
    };
    // `shortfall <= required`, so the quotient is at most 10_000 and `required > 0`.
    let under = mul_div_floor(shortfall, u128::from(MAX_UNDER_BPS), required).unwrap_or(0);
    u16::try_from(under.min(u128::from(MAX_UNDER_BPS))).unwrap_or(0)
}

/// `min(sched_max, max(floor, sched_first, under * slope / 10_000))`. The `min` keeps the result
/// within the schedule for any `u16` inputs, so `under` needs no clamp.
#[must_use]
pub fn discount_cap_bps(
    under_bps: u16,
    slope_bps: u16,
    floor_bps: u16,
    sched_first_bps: u16,
    sched_max_bps: u16,
) -> u16 {
    // `under` is not clamped, so the product is at most `65_535 * 65_535`, which fits a u32.
    let scaled = u32::from(under_bps)
        .saturating_mul(u32::from(slope_bps))
        .checked_div(u32::from(MAX_UNDER_BPS))
        .unwrap_or(0);
    let wanted = scaled
        .max(u32::from(floor_bps))
        .max(u32::from(sched_first_bps));
    u16::try_from(wanted).map_or(sched_max_bps, |w| w.min(sched_max_bps))
}

/// The schedule with every discount capped; `slope_bps == 0` returns it unchanged.
/// `None` is unreachable (a capped valid schedule is valid); the engine maps it to
/// `EngineError::Math`.
#[must_use]
pub fn cap_schedule(
    schedule: &Schedule,
    input: &HealthInput,
    slope_bps: u16,
    floor_bps: u16,
) -> Option<Schedule> {
    if slope_bps == 0 {
        return Some(*schedule);
    }
    let points = schedule.points();
    let first = points.first()?.discount_bps;
    let max = points.last()?.discount_bps;
    let cap = discount_cap_bps(under_bps(input), slope_bps, floor_bps, first, max);
    let capped: Vec<SchedulePoint> = points
        .iter()
        .map(|p| SchedulePoint {
            elapsed_ms: p.elapsed_ms,
            discount_bps: p.discount_bps.min(cap),
        })
        .collect();
    Schedule::new(&capped).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const HALF: u128 = RAY / 2;
    const TWO: u128 = 2 * RAY;
    const DEBT: u128 = 600_000;

    fn p(e: u64, d: u16) -> SchedulePoint {
        SchedulePoint {
            elapsed_ms: e,
            discount_bps: d,
        }
    }

    fn standard() -> Schedule {
        Schedule::new(&[p(0, 200), p(2_700_000, 1_000)]).expect("valid")
    }

    fn at(collateral: u128) -> HealthInput {
        HealthInput {
            collateral,
            debt: DEBT,
            p_liq_ray: HALF,
            min_cr_ray: TWO,
        }
    }

    fn capped(collateral: u128, slope: u16, floor: u16) -> Schedule {
        cap_schedule(&standard(), &at(collateral), slope, floor).expect("valid")
    }

    #[test]
    fn standard_scenario_under_is_1666() {
        assert_eq!(under_bps(&at(500_000)), 1_666);
    }

    #[test]
    fn barely_unsafe_owner_capped_at_the_floor() {
        assert_eq!(under_bps(&at(599_000)), 16);
        assert_eq!(
            capped(599_000, 10_000, 500).points(),
            &[p(0, 200), p(2_700_000, 500)]
        );
    }

    #[test]
    fn deep_underwater_keeps_the_full_schedule() {
        assert_eq!(under_bps(&at(100_000)), 8_333);
        assert_eq!(capped(100_000, 10_000, 500), standard());
    }

    #[test]
    fn cap_never_below_the_start_discount() {
        assert_eq!(
            capped(700_000, 10_000, 100).points(),
            &[p(0, 200), p(2_700_000, 200)]
        );
    }

    #[test]
    fn safe_at_engine_price_gets_the_floor() {
        assert_eq!(under_bps(&at(700_000)), 0);
        assert_eq!(
            capped(700_000, 10_000, 500).points().last(),
            Some(&p(2_700_000, 500))
        );
    }

    #[test]
    fn slope_scales_the_cap() {
        let under = under_bps(&at(599_000));
        assert_eq!(discount_cap_bps(under, 50_000, 0, 200, 1_000), 200); // 80 < start
        assert_eq!(discount_cap_bps(under, 10_000, 0, 0, 1_000), 16);
        assert_eq!(discount_cap_bps(1_666, 50_000, 0, 200, 1_000), 1_000);
        assert_eq!(
            capped(599_000, 50_000, 0).points(),
            &[p(0, 200), p(2_700_000, 200)]
        );
    }

    #[test]
    fn slope_zero_is_the_identity() {
        for c in [0, 100_000, 599_000, 700_000, u128::MAX] {
            assert_eq!(capped(c, 0, 0), standard());
        }
    }

    #[test]
    fn extreme_inputs_saturate_and_never_refuse() {
        let sched = standard();
        let cases = [
            // The host ratio at the edge: the required value overflows (deepest case).
            (
                HealthInput {
                    collateral: 1,
                    debt: u128::MAX,
                    p_liq_ray: HALF,
                    min_cr_ray: u128::MAX,
                },
                10_000,
            ),
            // A price of 1 with the most collateral: the value overflows (healthiest case).
            (
                HealthInput {
                    collateral: u128::MAX,
                    debt: DEBT,
                    p_liq_ray: 1,
                    min_cr_ray: TWO,
                },
                0,
            ),
            (
                HealthInput {
                    debt: 0,
                    ..at(500_000)
                },
                0,
            ),
            (
                HealthInput {
                    p_liq_ray: 0,
                    ..at(500_000)
                },
                0,
            ),
        ];
        for (input, under) in cases {
            assert_eq!(under_bps(&input), under, "{input:?}");
            assert!(cap_schedule(&sched, &input, 10_000, 500).is_some());
        }
        // The host ratio at the edge with the ordinary debt does not overflow: 9_999, not 10_000.
        let edge = HealthInput {
            min_cr_ray: u128::MAX,
            ..at(500_000)
        };
        assert_eq!(under_bps(&edge), 9_999);
        assert!(cap_schedule(&sched, &edge, 10_000, 500).is_some());
    }

    fn schedules() -> impl Strategy<Value = Schedule> {
        (
            prop::collection::vec(1_u64..1_000_000, 7),
            prop::collection::vec(0_u16..=3_000, 1..=8),
        )
            .prop_map(|(gaps, mut discounts)| {
                discounts.sort_unstable();
                let mut elapsed = 0_u64;
                let mut pts = Vec::new();
                for (i, d) in discounts.iter().enumerate() {
                    if i != 0 {
                        let gap = gaps.get(i.saturating_sub(1)).copied().unwrap_or(1);
                        elapsed = elapsed.saturating_add(gap);
                    }
                    pts.push(p(elapsed, *d));
                }
                Schedule::new(&pts).expect("generated schedule is valid")
            })
    }

    proptest! {
        #[test]
        fn capped_schedule_validates(
            sched in schedules(),
            collateral in any::<u128>(),
            debt in any::<u128>(),
            price in any::<u128>(),
            min_cr in any::<u128>(),
            slope in 1_u16..=50_000,
            floor in 0_u16..=3_000,
        ) {
            let input = HealthInput { collateral, debt, p_liq_ray: price, min_cr_ray: min_cr };
            let out = cap_schedule(&sched, &input, slope, floor)
                .expect("a capped valid schedule is valid");
            let (a, b) = (sched.points(), out.points());
            prop_assert_eq!(a.len(), b.len());
            prop_assert_eq!(a.first(), b.first());
            for (x, y) in a.iter().zip(b) {
                prop_assert_eq!(x.elapsed_ms, y.elapsed_ms);
                prop_assert!(y.discount_bps <= x.discount_bps);
            }
            let non_decreasing = b.windows(2).all(|w| match w {
                [x, y] => x.discount_bps <= y.discount_bps,
                _ => false,
            });
            prop_assert!(non_decreasing);
        }

        #[test]
        fn health_cap_within_floor_and_schedule_prop(
            max in 0_u16..=3_000,
            first_seed in any::<u16>(),
            floor in 0_u16..=3_000,
            under in 0_u16..=10_000,
            slope in 0_u16..=50_000,
        ) {
            let first = first_seed.checked_rem(max.saturating_add(1)).unwrap_or(0);
            let cap = discount_cap_bps(under, slope, floor, first, max);
            prop_assert!(first <= cap && cap <= max);
            prop_assert!(cap >= max.min(floor.max(first)));
        }
    }
}
