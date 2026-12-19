//! Whether a timed instruction that reverted is sent again with a fresh time claim.
//!
//! An engine instruction that names a time (`Liquidate`, `Bid`, ...) carries a claim `now_ms` read
//! from the clock when it was built, and the engine accepts it only while its own reading is at
//! most the slack past the claim ([`risk_core::clock::check_claim`]). A transaction that waits
//! longer than that for a block, or whose block is replaced and which is included again later
//! ([`crate::depth`]), reverts on its claim alone, and is charged. The same instruction with a
//! fresh claim may then still be right.
//!
//! A receipt holds no revert reason, so the cause is worked out from the chain: the engine's
//! reading for a transaction in block `b` is the time of block `b - 1` (the sequencer's clock
//! transaction ends every block with that block's time). The instruction is sent again only when
//! that reading refuses the claim, so a revert that time does not explain (state, authority, a
//! refused bid) is never repeated. The new send is simulated first like any other, so an
//! instruction that no longer applies is refused before anything is sent or charged.
//!
//! This module is the decision alone; [`crate::session::Live::run_timed`] makes the reads.

use risk_core::clock::check_claim;

use crate::rounded_claim_ms;

/// The most times a caller may ask for one timed instruction to be sent again.
pub const MAX_TIMED_RESENDS: u32 = 4;

/// What to do about a timed transaction that settled as reverted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterRevert {
    /// The engine's reading refused the claim and a resend is left: send again, fresh claim.
    Resend,
    /// The reading accepts the claim, so the revert has another cause: do not send again.
    NotTheClaim,
    /// The reading refused the claim, and every allowed resend is used.
    OutOfResends,
}

/// Decides for a transaction that claimed `claim_ms` and reverted in a block whose predecessor
/// is stamped `previous_block_ms` (unrounded, as the block header gives it), under the config's
/// `slack_ms` and `clock_granularity_ms`, after `resends_done` of `resends_allowed` resends.
///
/// The reading is rounded down to the granularity as the engine reads the clock (ruling R13-1).
/// A claim ahead of the reading is refused by the engine too (a block that replaced another can
/// be stamped earlier than the head the claim was read at), and a fresh claim cures it the same
/// way, so both directions count.
#[must_use]
pub fn after_revert(
    claim_ms: u64,
    previous_block_ms: u64,
    slack_ms: u64,
    clock_granularity_ms: u64,
    resends_done: u32,
    resends_allowed: u32,
) -> AfterRevert {
    let reading_ms = rounded_claim_ms(previous_block_ms, clock_granularity_ms);
    if check_claim(claim_ms, slack_ms, clock_granularity_ms, reading_ms).is_ok() {
        AfterRevert::NotTheClaim
    } else if resends_done < resends_allowed {
        AfterRevert::Resend
    } else {
        AfterRevert::OutOfResends
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLACK: u64 = 300_000;
    const STEP: u64 = 1_000;
    /// A claim on a granularity boundary, as [`rounded_claim_ms`] makes them.
    const CLAIM: u64 = 1_000_000_000;

    fn decide(previous_block_ms: u64, done: u32, allowed: u32) -> AfterRevert {
        after_revert(CLAIM, previous_block_ms, SLACK, STEP, done, allowed)
    }

    /// 2026-12-15 on the public testnet: a bid's claim read at about 14:13:00Z, the bid reverted
    /// in block 18441, whose predecessor is stamped 14:22:09Z. 549 s is past the 300 s slack.
    #[test]
    fn a_claim_older_than_the_slack_at_the_previous_block_is_sent_again() {
        assert_eq!(decide(CLAIM + 549_000, 0, 2), AfterRevert::Resend);
    }

    #[test]
    fn a_claim_the_reading_accepts_is_never_sent_again() {
        for previous in [CLAIM, CLAIM + 1, CLAIM + 999, CLAIM + 60_000] {
            assert_eq!(
                decide(previous, 0, 2),
                AfterRevert::NotTheClaim,
                "{previous}"
            );
        }
    }

    /// The engine accepts while `r + (g - 1) <= c + slack`, with `r` the block time rounded down
    /// to `g`: here up to a block stamped `c + slack - 1`.
    #[test]
    fn the_boundary_is_the_engines_own() {
        assert_eq!(decide(CLAIM + SLACK - 1, 0, 1), AfterRevert::NotTheClaim);
        assert_eq!(decide(CLAIM + SLACK, 0, 1), AfterRevert::Resend);
    }

    #[test]
    fn a_claim_ahead_of_the_previous_block_is_sent_again() {
        assert_eq!(decide(CLAIM - 1, 0, 1), AfterRevert::Resend);
    }

    #[test]
    fn resends_stop_at_the_number_allowed_and_zero_allows_none() {
        const LATE: u64 = CLAIM + 2 * SLACK;
        assert_eq!(decide(LATE, 1, 2), AfterRevert::Resend);
        assert_eq!(decide(LATE, 2, 2), AfterRevert::OutOfResends);
        assert_eq!(decide(LATE, 0, 0), AfterRevert::OutOfResends);
    }

    #[test]
    fn a_claim_the_engine_cannot_check_is_not_read_as_accepted() {
        // Granularity 0 (the config refuses it) and a claim whose slack bound overflows.
        assert_eq!(
            after_revert(5, 5, SLACK, 0, 1, 1),
            AfterRevert::OutOfResends
        );
        assert_eq!(
            after_revert(u64::MAX, u64::MAX, SLACK, 1, 1, 1),
            AfterRevert::OutOfResends
        );
    }
}
