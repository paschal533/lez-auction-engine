//! The `tier2` example's timing: the `TIER2_*` settings and the checks made on them before anything
//! is sent. The checks repeat the engine's own rules for the stage's `RiskArgs` (`risk_core`'s
//! `RiskArgs::validate`) so that a bad set names the variable to change; `scripts/testnet.sh`
//! copies them in its preflight (`check_tier2_timing`), keep the two in step.

use std::time::Duration;

use risk_core::args::{GRACE_MAX_MS, TWAP_SPACING_MIN_MS, TWAP_WINDOW_MAX_MS, TWAP_WINDOW_MIN_MS};
use sdk::session::{Res, env_ms};

/// The default TWAP window, ms: at most 8 spacings, the ring's capacity.
const TWAP_WINDOW_MS: u64 = 300_000;
/// The default stale-bid window, ms (D4): above the feed max age.
const STALE_BID_MAX_AGE_MS: u64 = 600_000;
/// The longest stale-bid window the engine accepts, ms (its `MAX_ORACLE_AGE_MS`).
const STALE_BID_LIMIT_MS: u64 = 86_400_000;
/// The TWAP's `min_obs`: the window must hold this many spacings.
const TWAP_MIN_OBS: u64 = 3;
/// How many spacings the TWAP window may span (the ring's capacity).
const WINDOW_SPACINGS: u64 = 8;
/// Waits that fit one scenario step, in spacings, on top of the max age and the grace (the
/// 4 spacings of waits between the first publication and the last in step 4 and step 9).
const WAIT_SPACINGS: u64 = 4;

/// The scenario's timing, read once from `TIER2_*` variables (milliseconds, `TIER2_WAIT_LIMIT_S`
/// in seconds); the defaults are the R9-13 / R10-13 values for a chain with 15 s blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timing {
    /// The feed max age, ms (`TIER2_MAX_AGE_MS`, default 180_000).
    pub max_age_ms: u64,
    /// The sample spacing, ms (`TIER2_SPACING_MS`, default 40_000).
    pub spacing_ms: u64,
    /// The R10-13 grace, ms: `Liquidate` waits this long after the feed returns from an outage of
    /// at least `grace_min_gap_ms` (`TIER2_GRACE_MS`, default 30_000).
    pub grace_ms: u64,
    /// The R10-13 shortest outage that opens a grace, ms (`TIER2_GRACE_MIN_GAP_MS`, default
    /// 30_000).
    pub grace_min_gap_ms: u64,
    /// The longest a wait for the head clock may take, s (`TIER2_WAIT_LIMIT_S`, default 900).
    pub wait_limit_s: u64,
    /// The TWAP window, ms (`TIER2_TWAP_WINDOW_MS`, default 300_000): at most 8 spacings, at least
    /// `min_obs` (3) spacings, and above the max age plus one spacing (R9-3).
    pub twap_window_ms: u64,
    /// The D4 stale-bid window, ms (`TIER2_STALE_BID_MAX_AGE_MS`, default 600_000): above the max
    /// age (R9-3).
    pub stale_bid_max_age_ms: u64,
}

impl Timing {
    /// The timing from the environment, checked before anything is sent.
    pub fn from_env() -> Res<Self> {
        let timing = Self {
            max_age_ms: env_ms("TIER2_MAX_AGE_MS", 180_000)?,
            spacing_ms: env_ms("TIER2_SPACING_MS", 40_000)?,
            grace_ms: env_ms("TIER2_GRACE_MS", 30_000)?,
            grace_min_gap_ms: env_ms("TIER2_GRACE_MIN_GAP_MS", 30_000)?,
            wait_limit_s: env_ms("TIER2_WAIT_LIMIT_S", 900)?,
            twap_window_ms: env_ms("TIER2_TWAP_WINDOW_MS", TWAP_WINDOW_MS)?,
            stale_bid_max_age_ms: env_ms("TIER2_STALE_BID_MAX_AGE_MS", STALE_BID_MAX_AGE_MS)?,
        };
        timing.check()?;
        Ok(timing)
    }

    /// Every value is in the engine's range, the window fits the ring and can fill, a feed
    /// outlives one spacing, and the wait limit covers the longest wait of a step. Each failure
    /// names the variable to change.
    pub fn check(&self) -> Res<()> {
        self.check_ranges()?;
        self.check_grace()?;
        self.check_window()?;
        if self.stale_bid_max_age_ms <= self.max_age_ms {
            return Err(format!(
                "TIER2_STALE_BID_MAX_AGE_MS={} must be greater than TIER2_MAX_AGE_MS={}",
                self.stale_bid_max_age_ms, self.max_age_ms
            )
            .into());
        }
        let needed = self
            .spacing_ms
            .saturating_mul(WAIT_SPACINGS)
            .saturating_add(self.max_age_ms)
            .saturating_add(self.grace_ms);
        if self.wait_limit_s.saturating_mul(1_000) <= needed {
            return Err(format!(
                "TIER2_WAIT_LIMIT_S={} s must exceed TIER2_MAX_AGE_MS + TIER2_GRACE_MS + \
                 {WAIT_SPACINGS} * TIER2_SPACING_MS = {needed} ms",
                self.wait_limit_s
            )
            .into());
        }
        Ok(())
    }

    /// The engine's absolute ranges for the window, the spacing and the stale-bid window.
    fn check_ranges(&self) -> Res<()> {
        if !(TWAP_WINDOW_MIN_MS..=TWAP_WINDOW_MAX_MS).contains(&self.twap_window_ms) {
            return Err(format!(
                "TIER2_TWAP_WINDOW_MS={} must be from {TWAP_WINDOW_MIN_MS} to {TWAP_WINDOW_MAX_MS}",
                self.twap_window_ms
            )
            .into());
        }
        if self.spacing_ms < TWAP_SPACING_MIN_MS {
            return Err(format!(
                "TIER2_SPACING_MS={} must be at least {TWAP_SPACING_MIN_MS}",
                self.spacing_ms
            )
            .into());
        }
        if self.stale_bid_max_age_ms > STALE_BID_LIMIT_MS {
            return Err(format!(
                "TIER2_STALE_BID_MAX_AGE_MS={} must be at most {STALE_BID_LIMIT_MS}",
                self.stale_bid_max_age_ms
            )
            .into());
        }
        Ok(())
    }

    /// The engine's rules for the grace: both values in range, and a grace needs a minimum gap.
    fn check_grace(&self) -> Res<()> {
        if self.grace_ms > GRACE_MAX_MS {
            return Err(format!(
                "TIER2_GRACE_MS={} must be at most {GRACE_MAX_MS}",
                self.grace_ms
            )
            .into());
        }
        if self.grace_min_gap_ms > GRACE_MAX_MS {
            return Err(format!(
                "TIER2_GRACE_MIN_GAP_MS={} must be at most {GRACE_MAX_MS}",
                self.grace_min_gap_ms
            )
            .into());
        }
        if self.grace_ms > 0 && self.grace_min_gap_ms == 0 {
            return Err(format!(
                "TIER2_GRACE_MIN_GAP_MS=0 with TIER2_GRACE_MS={}: a grace needs a minimum gap \
                 above 0",
                self.grace_ms
            )
            .into());
        }
        Ok(())
    }

    /// The window against the spacing and the max age: at most 8 spacings, at least `min_obs`
    /// spacings, and above the max age plus one spacing.
    fn check_window(&self) -> Res<()> {
        if self.twap_window_ms > self.spacing_ms.saturating_mul(WINDOW_SPACINGS) {
            return Err(format!(
                "TIER2_SPACING_MS={}: the {} ms window (TIER2_TWAP_WINDOW_MS) must be at most \
                 {WINDOW_SPACINGS} spacings",
                self.spacing_ms, self.twap_window_ms
            )
            .into());
        }
        if self.twap_window_ms < self.spacing_ms.saturating_mul(TWAP_MIN_OBS) {
            return Err(format!(
                "TIER2_TWAP_WINDOW_MS={} must be at least {TWAP_MIN_OBS} spacings \
                 (TIER2_SPACING_MS={}): the TWAP needs {TWAP_MIN_OBS} samples in its window",
                self.twap_window_ms, self.spacing_ms
            )
            .into());
        }
        if self.max_age_ms <= self.spacing_ms {
            return Err(format!(
                "TIER2_MAX_AGE_MS={} must be greater than TIER2_SPACING_MS={}",
                self.max_age_ms, self.spacing_ms
            )
            .into());
        }
        let reach = self
            .max_age_ms
            .saturating_add(self.spacing_ms.saturating_mul(TWAP_MIN_OBS - 2));
        if self.twap_window_ms <= reach {
            return Err(format!(
                "TIER2_TWAP_WINDOW_MS={} must exceed TIER2_MAX_AGE_MS + one spacing \
                 (TIER2_SPACING_MS) = {reach} ms, or a stale feed never holds {TWAP_MIN_OBS} samples",
                self.twap_window_ms
            )
            .into());
        }
        Ok(())
    }

    /// The longest a wait for the head clock may take.
    pub const fn wait_limit(&self) -> Duration {
        Duration::from_secs(self.wait_limit_s)
    }
}

#[cfg(test)]
mod tests {
    use super::Timing;

    const DEFAULTS: Timing = Timing {
        max_age_ms: 180_000,
        spacing_ms: 40_000,
        grace_ms: 30_000,
        grace_min_gap_ms: 30_000,
        wait_limit_s: 900,
        twap_window_ms: 300_000,
        stale_bid_max_age_ms: 600_000,
    };

    /// The values the public testnet's 60 s blocks call for: every default scaled by 4.
    const SLOW: Timing = Timing {
        max_age_ms: 720_000,
        spacing_ms: 160_000,
        grace_ms: 120_000,
        grace_min_gap_ms: 120_000,
        wait_limit_s: 3_600,
        twap_window_ms: 1_200_000,
        stale_bid_max_age_ms: 2_400_000,
    };

    fn refusal(timing: &Timing) -> String {
        timing
            .check()
            .expect_err("the timing is refused")
            .to_string()
    }

    #[test]
    fn the_defaults_pass_the_checks() {
        assert!(DEFAULTS.check().is_ok());
    }

    #[test]
    fn the_defaults_scaled_by_four_pass_and_the_unscaled_windows_do_not() {
        assert!(SLOW.check().is_ok());
        // The window and the stale window left at their local defaults fail at 4 x the spacing.
        let window = Timing {
            twap_window_ms: 300_000,
            ..SLOW
        };
        assert!(refusal(&window).contains("TIER2_TWAP_WINDOW_MS"));
        let stale = Timing {
            stale_bid_max_age_ms: 600_000,
            ..SLOW
        };
        assert!(refusal(&stale).contains("TIER2_STALE_BID_MAX_AGE_MS"));
    }

    #[test]
    fn a_window_that_cannot_reach_a_stale_feed_is_refused() {
        // 720_000 + 160_000 = 880_000 ms: a window of 880_000 is refused, 880_001 passes.
        let at = Timing {
            twap_window_ms: 880_000,
            ..SLOW
        };
        assert!(refusal(&at).contains("TIER2_TWAP_WINDOW_MS"));
        let over = Timing {
            twap_window_ms: 880_001,
            ..SLOW
        };
        assert!(over.check().is_ok());
    }

    #[test]
    fn a_window_under_three_spacings_is_refused() {
        let timing = Timing {
            twap_window_ms: 119_999,
            ..DEFAULTS
        };
        assert!(refusal(&timing).contains("at least 3 spacings"));
    }

    #[test]
    fn a_stale_window_not_above_the_max_age_is_refused() {
        let timing = Timing {
            stale_bid_max_age_ms: 180_000,
            ..DEFAULTS
        };
        assert!(refusal(&timing).contains("TIER2_STALE_BID_MAX_AGE_MS"));
    }

    #[test]
    fn a_window_over_eight_spacings_names_the_spacing() {
        let timing = Timing {
            spacing_ms: 37_000,
            ..DEFAULTS
        };
        assert!(refusal(&timing).contains("TIER2_SPACING_MS"));
    }

    #[test]
    fn a_max_age_not_above_the_spacing_names_both() {
        let timing = Timing {
            max_age_ms: 40_000,
            ..DEFAULTS
        };
        let text = refusal(&timing);
        assert!(text.contains("TIER2_MAX_AGE_MS") && text.contains("TIER2_SPACING_MS"));
    }

    #[test]
    fn a_short_wait_limit_names_it() {
        // 180_000 + 30_000 + 4 * 40_000 = 370_000 ms: 370 s is refused, 371 s passes.
        let short = Timing {
            wait_limit_s: 370,
            ..DEFAULTS
        };
        assert!(refusal(&short).contains("TIER2_WAIT_LIMIT_S"));
        let enough = Timing {
            wait_limit_s: 371,
            ..DEFAULTS
        };
        assert!(enough.check().is_ok());
    }

    #[test]
    fn values_outside_the_engines_ranges_are_refused() {
        // Each set passes every relation between the values and fails only the engine's range.
        let window = Timing {
            max_age_ms: 20_000,
            spacing_ms: 15_000,
            twap_window_ms: 45_000,
            stale_bid_max_age_ms: 40_000,
            ..DEFAULTS
        };
        assert!(refusal(&window).contains("TIER2_TWAP_WINDOW_MS=45000 must be from 60000"));
        let stale = Timing {
            stale_bid_max_age_ms: 86_400_001,
            ..SLOW
        };
        assert!(refusal(&stale).contains("must be at most 86400000"));
        let spacing = Timing {
            spacing_ms: 999,
            ..DEFAULTS
        };
        assert!(refusal(&spacing).contains("TIER2_SPACING_MS=999 must be at least 1000"));
    }

    #[test]
    fn a_grace_outside_the_engines_rules_is_refused() {
        let no_gap = Timing {
            grace_min_gap_ms: 0,
            ..DEFAULTS
        };
        assert!(refusal(&no_gap).contains("TIER2_GRACE_MIN_GAP_MS=0 with TIER2_GRACE_MS=30000"));
        let long = Timing {
            grace_ms: 86_400_001,
            wait_limit_s: 100_000,
            ..DEFAULTS
        };
        assert!(refusal(&long).contains("TIER2_GRACE_MS=86400001 must be at most 86400000"));
        let long_gap = Timing {
            grace_min_gap_ms: 86_400_001,
            ..DEFAULTS
        };
        assert!(refusal(&long_gap).contains("TIER2_GRACE_MIN_GAP_MS=86400001 must be at most"));
        let off = Timing {
            grace_ms: 0,
            grace_min_gap_ms: 0,
            ..DEFAULTS
        };
        assert!(off.check().is_ok());
    }

    #[test]
    fn a_window_of_exactly_three_spacings_passes() {
        let timing = Timing {
            max_age_ms: 50_000,
            spacing_ms: 40_000,
            twap_window_ms: 120_000,
            ..DEFAULTS
        };
        assert!(timing.check().is_ok());
    }
}
