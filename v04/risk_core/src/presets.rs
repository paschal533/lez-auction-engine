//! The `RiskArgs`/`EngineExtArgs` presets and the stairstep schedule preset (ADR-082, Plan 9
//! ruling R9-1; ADR-079). Behind the `presets` feature, which only the SDK and the harness
//! enable: on-chain code carries no production values (F8).

use alloc::vec::Vec;

use auction_core::{
    error::ConfigError,
    schedule::{Schedule, SchedulePoint},
    system::MAX_MINT_HARD_CAP,
};

use crate::args::RiskArgs;
use crate::engine_ext::EngineExtArgs;

/// Proving time of a non-final bid's three executions, ms (`docs/design-log.md:811`; re-measured
/// in M4).
pub const PRIVATE_BID_PROVE_MS: u64 = 938_200;

/// The most levels a stairstep has: `2 * levels - 1` points must fit the schedule's eight.
const MAX_LEVELS: u8 = 4;

/// `levels` flat steps of `step_ms`, joined by 1 ms risers; point `k` is
/// `start_bps + k * rise_bps` (ADR-079). A bid priced inside a step keeps its quote while it is
/// proved; the quote only moves at a riser.
///
/// # Errors
/// `levels == 0` is [`ConfigError::EmptySchedule`], `levels > 4` is
/// [`ConfigError::TooManyPoints`], a discount past `u16` is [`ConfigError::DiscountAboveMax`], a
/// step too short for its riser (or a time past `u64`) is [`ConfigError::TimeNotIncreasing`], and
/// anything else is [`Schedule::new`]'s verdict.
pub fn stairstep(
    start_bps: u16,
    rise_bps: u16,
    levels: u8,
    step_ms: u64,
) -> Result<Schedule, ConfigError> {
    if levels == 0 {
        return Err(ConfigError::EmptySchedule);
    }
    if levels > MAX_LEVELS {
        return Err(ConfigError::TooManyPoints);
    }
    let mut points = Vec::new();
    for k in 0..levels {
        let start_ms = u64::from(k)
            .checked_mul(step_ms)
            .ok_or(ConfigError::TimeNotIncreasing)?;
        let rise = u16::try_from(u32::from(k).saturating_mul(u32::from(rise_bps)))
            .map_err(|_| ConfigError::DiscountAboveMax)?;
        let discount_bps = start_bps
            .checked_add(rise)
            .ok_or(ConfigError::DiscountAboveMax)?;
        points.push(SchedulePoint {
            elapsed_ms: start_ms,
            discount_bps,
        });
        if k.checked_add(1).is_some_and(|next| next < levels) {
            let end_ms = start_ms
                .checked_add(step_ms)
                .and_then(|t| t.checked_sub(1))
                .ok_or(ConfigError::TimeNotIncreasing)?;
            points.push(SchedulePoint {
                elapsed_ms: end_ms,
                discount_bps,
            });
        }
    }
    Schedule::new(&points)
}

/// The private-bidding schedule: 2 % rising 2.5 points every 30 min over four steps, so a step
/// outlasts a non-final bid's proving time plus the clock slack (ADR-079).
#[must_use]
pub fn stairstep_private() -> Schedule {
    stairstep(200, 250, 4, 1_800_000).expect("the private stairstep is a valid schedule")
}

impl EngineExtArgs {
    /// v04 as built: 10 % reference confidence, 20 % clamp, 10 min relist delay, a 50 %..200 %
    /// sanity window and the reference oracle read at scale 0.
    #[must_use]
    pub const fn legacy() -> Self {
        Self {
            ref_conf_bps: 1_000,
            ref_clamp_bps: 2_000,
            debt_relist_delay_ms: 600_000,
            ref_sanity_lo_bps: 5_000,
            ref_sanity_hi_bps: 20_000,
            ref_scale: 0,
            mint_bucket_cap: 0,
            mint_bucket_period_ms: 0,
            loosen_delay_ms: 0,
        }
    }

    /// The production proposal: the E9 values of [`Self::legacy`] (spec §3.9: E9 is about who
    /// chooses, not what), loosening changes delayed by 1 day and a 1 day mint-bucket period.
    /// The bucket itself is off (cap 0) because its size depends on `max_mint_per_auction`:
    /// [`Self::recommended_for`] fills it.
    #[must_use]
    pub const fn recommended() -> Self {
        Self {
            mint_bucket_period_ms: 86_400_000,
            loosen_delay_ms: 86_400_000,
            ..Self::legacy()
        }
    }

    /// [`Self::recommended`] with the mint bucket on: a cap of four times the most one auction
    /// may mint (at most `MAX_MINT_HARD_CAP`).
    #[must_use]
    pub const fn recommended_for(max_mint_per_auction: u128) -> Self {
        let cap = max_mint_per_auction.saturating_mul(4);
        Self {
            mint_bucket_cap: if cap > MAX_MINT_HARD_CAP {
                MAX_MINT_HARD_CAP
            } else {
                cap
            },
            ..Self::recommended()
        }
    }
}

impl RiskArgs {
    /// v04 as built: TWAP, deviation breaker, D4 and grace all off, the v0.2.4 sanity window and
    /// no pin bounds.
    #[must_use]
    pub const fn legacy() -> Self {
        Self {
            twap_window_ms: 0,
            twap_min_spacing_ms: 0,
            twap_min_obs: 0,
            max_spot_twap_dev_bps: 0,
            stale_bid_max_age_ms: 0,
            sanity_lo_bps: 5_000,
            sanity_hi_bps: 20_000,
            feed_min_raw: 0,
            feed_max_raw: u128::MAX,
            grace_ms: 0,
            grace_min_gap_ms: 0,
            health_slope_bps: 0,
            health_floor_bps: 0,
            max_liquidation_debt: 0,
        }
    }

    /// The production proposal (`f8-parameters.md`): a 30 min TWAP of 5 min samples, at least 3
    /// of them, a ±20 % spot-vs-TWAP band, and stale bids for up to 1 h after the newest sample,
    /// a 30 min grace after an outage of at least 10 min. The pin bounds are off: they belong to
    /// the feed (`OracleBounds` in the SDK). The health cap is on (slope 10_000, floor 500);
    /// chunking is off because the chunk size depends on the type (the SDK's
    /// `recommended_risk_for` fills it).
    #[must_use]
    pub const fn recommended() -> Self {
        Self {
            twap_window_ms: 1_800_000,
            twap_min_spacing_ms: 300_000,
            twap_min_obs: 3,
            max_spot_twap_dev_bps: 2_000,
            stale_bid_max_age_ms: 3_600_000,
            sanity_lo_bps: 5_000,
            sanity_hi_bps: 20_000,
            feed_min_raw: 0,
            feed_max_raw: u128::MAX,
            grace_ms: 1_800_000,
            grace_min_gap_ms: 600_000,
            health_slope_bps: 10_000,
            health_floor_bps: 500,
            max_liquidation_debt: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: u64 = 1_800_000;

    fn pt(elapsed_ms: u64, discount_bps: u16) -> SchedulePoint {
        SchedulePoint {
            elapsed_ms,
            discount_bps,
        }
    }

    #[test]
    fn stairstep_is_a_valid_schedule() {
        assert_eq!(
            stairstep_private().points(),
            [
                pt(0, 200),
                pt(1_799_999, 200),
                pt(1_800_000, 450),
                pt(3_599_999, 450),
                pt(3_600_000, 700),
                pt(5_399_999, 700),
                pt(5_400_000, 950),
            ]
        );
    }

    #[test]
    fn stairstep_quote_constant_within_a_step() {
        let s = stairstep_private();
        assert_eq!(s.discount_ray(0), s.discount_ray(1));
        assert_eq!(s.discount_ray(0), s.discount_ray(STEP - 1));
        assert_eq!(s.discount_ray(STEP), s.discount_ray(2 * STEP - 1));
        assert_ne!(s.discount_ray(STEP - 1), s.discount_ray(STEP));
    }

    #[test]
    fn the_riser_has_no_interior_millisecond() {
        let s = stairstep_private();
        assert_eq!(
            s.discount_ray(STEP - 1),
            200 * (auction_core::units::BPS_TO_RAY)
        );
        assert_eq!(
            s.discount_ray(STEP),
            450 * (auction_core::units::BPS_TO_RAY)
        );
    }

    #[test]
    fn stairstep_refuses_bad_shapes() {
        assert_eq!(
            stairstep(200, 250, 0, STEP),
            Err(ConfigError::EmptySchedule)
        );
        assert_eq!(
            stairstep(200, 250, 5, STEP),
            Err(ConfigError::TooManyPoints)
        );
        assert_eq!(
            stairstep(200, 250, 4, 1),
            Err(ConfigError::TimeNotIncreasing)
        );
        assert_eq!(
            stairstep(200, 250, 2, 0),
            Err(ConfigError::TimeNotIncreasing),
            "a zero step has no riser"
        );
        assert_eq!(
            stairstep(200, 250, 4, u64::MAX),
            Err(ConfigError::TimeNotIncreasing),
            "an overflowing step"
        );
        assert_eq!(
            stairstep(200, 1_000, 4, 60_000),
            Err(ConfigError::DiscountAboveMax)
        );
        assert_eq!(
            stairstep(200, u16::MAX, 4, 60_000),
            Err(ConfigError::DiscountAboveMax)
        );
    }

    #[test]
    fn one_level_is_a_flat_schedule() {
        let s = stairstep(300, 250, 1, STEP).expect("one level");
        assert_eq!(s.points(), [pt(0, 300)]);
        assert_eq!(s.discount_ray(u64::MAX), s.discount_ray(0));
    }
}
