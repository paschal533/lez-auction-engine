//! The time rule on the clock's read-and-reply interface (ruling R13-1, ADR-083).
//!
//! The caller claims a time `now_ms`; the engine reads the clock's timestamp rounded down to
//! `granularity_ms` (`g`) and gets `reading_ms` (`r`), so the true clock lies in
//! `r..=r + g - 1`. The claim is accepted iff it is not ahead of any of those clocks and is at
//! most `slack_ms` behind every one of them: `now_ms <= r` and `r + (g - 1) <= now_ms + slack_ms`.
//! With `g = 1` this is LEZ v0.4.0-rc1's `AssertTimestamp { at_least: now, at_most: now + slack }`.

use crate::RiskError;

/// Whether the claim `now_ms` holds against the clock reading `reading_ms` taken at
/// `granularity_ms` with slack `slack_ms`.
///
/// # Errors
/// [`RiskError::ClockClaim`] if it does not, if `granularity_ms` is 0, or on overflow.
pub fn check_claim(
    now_ms: u64,
    slack_ms: u64,
    granularity_ms: u64,
    reading_ms: u64,
) -> Result<(), RiskError> {
    let step = granularity_ms.checked_sub(1).ok_or(RiskError::ClockClaim)?;
    let latest = reading_ms.checked_add(step).ok_or(RiskError::ClockClaim)?;
    let bound = now_ms.checked_add(slack_ms).ok_or(RiskError::ClockClaim)?;
    if now_ms <= reading_ms && latest <= bound {
        Ok(())
    } else {
        Err(RiskError::ClockClaim)
    }
}

/// Ruling R13-2: `1 <= granularity_ms <= slack_ms + 1`, so a claim equal to the reading is
/// always within the window.
#[must_use]
pub fn granularity_in_range(slack_ms: u64, granularity_ms: u64) -> bool {
    granularity_ms
        .checked_sub(1)
        .is_some_and(|step| step <= slack_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const S: u64 = 6_000;

    #[test]
    fn granularity_one_is_the_old_window() {
        assert!(check_claim(10_000, S, 1, 10_000).is_ok());
        assert!(check_claim(4_000, S, 1, 10_000).is_ok());
        assert_eq!(check_claim(3_999, S, 1, 10_000), Err(RiskError::ClockClaim));
        assert_eq!(
            check_claim(10_001, S, 1, 10_000),
            Err(RiskError::ClockClaim)
        );
    }

    #[test]
    fn a_coarse_reading_narrows_the_window_by_its_step() {
        assert!(check_claim(9_000, S, 3_000, 9_000).is_ok());
        assert!(check_claim(5_999, S, 3_000, 9_000).is_ok());
        assert_eq!(
            check_claim(5_998, S, 3_000, 9_000),
            Err(RiskError::ClockClaim)
        );
        assert_eq!(
            check_claim(9_001, S, 3_000, 9_000),
            Err(RiskError::ClockClaim)
        );
    }

    #[test]
    fn the_widest_step_admits_only_the_reading_itself() {
        assert!(check_claim(12_002, S, 6_001, 12_002).is_ok());
        assert_eq!(
            check_claim(12_001, S, 6_001, 12_002),
            Err(RiskError::ClockClaim)
        );
    }

    #[test]
    fn overflow_is_a_refusal() {
        assert_eq!(
            check_claim(u64::MAX, S, 1, u64::MAX),
            Err(RiskError::ClockClaim)
        );
        assert_eq!(check_claim(0, S, 0, 0), Err(RiskError::ClockClaim));
    }

    #[test]
    fn granularity_bounds() {
        assert!(!granularity_in_range(S, 0));
        assert!(granularity_in_range(S, 1));
        assert!(granularity_in_range(S, 6_001));
        assert!(!granularity_in_range(S, 6_002));
    }

    proptest! {
        /// R13-1's point: whatever the true clock is behind a reading `r` (anywhere in
        /// `r..=r + g - 1`), an accepted claim is within `slack` of it, as rc1's assert was.
        #[test]
        fn an_accepted_claim_is_within_slack_of_every_possible_clock(
            slack in 0_u64..1_000_000,
            g_seed in any::<u64>(),
            reading in 0_u64..1_000_000_000_000,
            behind_seed in any::<u64>(),
        ) {
            let g = g_seed
                .checked_rem(slack.checked_add(1).expect("small slack"))
                .and_then(|g| g.checked_add(1))
                .expect("a step in 1..=slack + 1");
            prop_assert!(granularity_in_range(slack, g));
            // Claims at the window's edge and around it: up to `slack + 1` behind the reading.
            let behind = behind_seed
                .checked_rem(slack.checked_add(2).expect("small slack"))
                .expect("non-zero modulus");
            let now = reading.saturating_sub(behind);
            prop_assume!(check_claim(now, slack, g, reading).is_ok());
            let last = reading.checked_add(g).and_then(|e| e.checked_sub(1)).expect("small");
            let mid = reading.checked_add(g.checked_div(2).expect("g > 0")).expect("small");
            let bound = now.checked_add(slack).expect("small claim");
            for clock in [reading, mid.min(last), last] {
                prop_assert!(now <= clock && clock <= bound, "clock {clock} claim {now}");
            }
        }
    }
}
