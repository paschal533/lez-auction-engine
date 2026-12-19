//! Confirmation at depth: when a sent transaction counts as landed on a chain whose newest
//! blocks can still be replaced.
//!
//! A sequencer with one producer never replaces a block, so the first block that lists a
//! transaction is its block. On the public 0.4 testnet a block the endpoint served was later
//! replaced by an empty one and its transactions were included again, minutes later, in another
//! block with another outcome (2026-12-15: a bid first shown as applied in block 18432 ended up
//! reverted in block 18441). [`DepthWatch`] therefore holds what it saw and reports it only once
//! the head is `depth` blocks past it and the look that finds it so deep shows the same block, the
//! same block hash and the same outcome as the look before. Anything else starts the wait again.
//! A transaction first seen when it is already that deep is reported on that one look.
//!
//! This module is the decision alone (no sequencer, no clock), so it is tested without either;
//! [`crate::confirm`] feeds it.

use lee_core::BlockId;

/// The deepest confirmation a caller may ask for, in blocks.
pub const MAX_CONFIRM_DEPTH: u64 = 64;

/// One look at a sent transaction: the block that lists it, that block's hash, and whether the
/// block marks it reverted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sighting {
    pub block: BlockId,
    pub block_hash: [u8; 32],
    pub reverted: bool,
}

/// What one observation decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Not settled yet. `changed` is true when this look differs from the one held before it (the
    /// transaction appeared, moved, changed outcome or disappeared).
    Waiting { changed: bool },
    /// The transaction is `depth` blocks deep and unchanged since it was first seen there.
    Settled(Sighting),
}

/// Follows one sent transaction until it is settled at `depth`.
#[derive(Debug, Clone)]
pub struct DepthWatch {
    depth: u64,
    held: Option<Sighting>,
    replaced: u32,
}

impl DepthWatch {
    /// A watch that settles `depth` blocks past the transaction's block; 0 settles on the first
    /// sighting, which is right only where blocks are never replaced.
    #[must_use]
    pub const fn new(depth: u64) -> Self {
        Self {
            depth,
            held: None,
            replaced: 0,
        }
    }

    /// How many times a held sighting was replaced by a different one or lost.
    #[must_use]
    pub const fn replaced(&self) -> u32 {
        self.replaced
    }

    /// The sighting held now, if any.
    #[must_use]
    pub const fn held(&self) -> Option<Sighting> {
        self.held
    }

    /// Takes one look: `seen` is where the transaction is now (if anywhere) and `head` the newest
    /// block id, read after `seen`.
    pub fn observe(&mut self, seen: Option<Sighting>, head: BlockId) -> Step {
        let changed = seen != self.held;
        // A sighting that replaces another is never settled on the look that found it, however
        // deep it already is: the next look must show it again.
        let replacing = changed && self.held.is_some();
        if replacing {
            self.replaced = self.replaced.saturating_add(1);
        }
        self.held = seen;
        match seen {
            Some(sighting) if !replacing && head >= sighting.block.saturating_add(self.depth) => {
                Step::Settled(sighting)
            }
            _ => Step::Waiting { changed },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn at(block: BlockId, hash: u8, reverted: bool) -> Sighting {
        Sighting {
            block,
            block_hash: [hash; 32],
            reverted,
        }
    }

    #[test]
    fn depth_zero_settles_on_the_first_sighting() {
        let mut watch = DepthWatch::new(0);
        assert_eq!(watch.observe(None, 9), Step::Waiting { changed: false });
        let seen = at(10, 1, false);
        assert_eq!(watch.observe(Some(seen), 10), Step::Settled(seen));
        assert_eq!(watch.replaced(), 0);
    }

    #[test]
    fn a_sighting_settles_only_when_the_head_is_depth_blocks_past_it() {
        let mut watch = DepthWatch::new(3);
        let seen = at(10, 1, false);
        assert_eq!(
            watch.observe(Some(seen), 10),
            Step::Waiting { changed: true }
        );
        assert_eq!(
            watch.observe(Some(seen), 12),
            Step::Waiting { changed: false }
        );
        assert_eq!(watch.observe(Some(seen), 13), Step::Settled(seen));
        assert_eq!(watch.replaced(), 0);
    }

    #[test]
    fn a_transaction_first_seen_already_deep_settles_at_once() {
        let mut watch = DepthWatch::new(3);
        let seen = at(10, 1, true);
        assert_eq!(watch.observe(Some(seen), 40), Step::Settled(seen));
    }

    /// 2026-12-15 on the public testnet: applied in block 18432, then that block was replaced by
    /// an empty one and the bid reverted in block 18441.
    #[test]
    fn a_replaced_block_restarts_the_wait_and_the_later_outcome_is_the_one_reported() {
        let mut watch = DepthWatch::new(3);
        let first = at(18_432, 1, false);
        assert_eq!(
            watch.observe(Some(first), 18_432),
            Step::Waiting { changed: true }
        );
        assert_eq!(
            watch.observe(Some(first), 18_434),
            Step::Waiting { changed: false }
        );
        // The block is gone: the transaction is back in the pool.
        assert_eq!(watch.observe(None, 18_440), Step::Waiting { changed: true });
        let second = at(18_441, 2, true);
        assert_eq!(
            watch.observe(Some(second), 18_441),
            Step::Waiting { changed: true }
        );
        assert_eq!(watch.observe(Some(second), 18_444), Step::Settled(second));
        assert_eq!(watch.replaced(), 1);
    }

    #[test]
    fn the_same_height_with_another_block_hash_or_outcome_is_a_different_sighting() {
        let mut watch = DepthWatch::new(2);
        assert_eq!(
            watch.observe(Some(at(10, 1, false)), 11),
            Step::Waiting { changed: true }
        );
        // Deep enough by height, but the block at that height is another block: the change is
        // counted and the new block must be seen once more before it settles.
        let other = at(10, 2, false);
        assert_eq!(
            watch.observe(Some(other), 12),
            Step::Waiting { changed: true }
        );
        assert_eq!(watch.observe(Some(other), 12), Step::Settled(other));
        assert_eq!(watch.replaced(), 1);

        let mut watch = DepthWatch::new(2);
        assert_eq!(
            watch.observe(Some(at(10, 1, false)), 10),
            Step::Waiting { changed: true }
        );
        assert_eq!(
            watch.observe(Some(at(10, 1, true)), 11),
            Step::Waiting { changed: true }
        );
        assert_eq!(watch.held(), Some(at(10, 1, true)));
    }

    #[test]
    fn a_depth_near_the_block_id_limit_does_not_overflow() {
        let mut watch = DepthWatch::new(MAX_CONFIRM_DEPTH);
        let seen = at(BlockId::MAX - 1, 1, false);
        assert_eq!(
            watch.observe(Some(seen), BlockId::MAX - 1),
            Step::Waiting { changed: true }
        );
        assert_eq!(watch.observe(Some(seen), BlockId::MAX), Step::Settled(seen));
    }
}
