//! Waiting for a sent transaction to land: the reads, the timeout and the errors around
//! [`DepthWatch`], which makes the decision.
//!
//! The sequencer is behind [`Chain`] (two reads), so the wait is tested with a scripted chain and
//! paused time, without a sequencer.

use std::time::Duration;

use common::HashType;
use lee_core::BlockId;
use sequencer_service_rpc::{RpcClient as _, SequencerClient};
use tokio::time::Instant;

use crate::{
    SdkError,
    depth::{DepthWatch, Sighting, Step},
};

/// How often a transaction that is in a block is looked at again while it gains depth, at least.
const DEPTH_POLL: Duration = Duration::from_secs(5);

/// How many times one transaction's sighting may be replaced or lost before the wait gives up.
/// Each is a block the node served and then took back; a node that does it this often for one
/// transaction is not one to keep sending to unattended.
pub const MAX_REPLACEMENTS: u32 = 8;

/// What the transaction index shows for one transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Found {
    /// No block lists it.
    Absent,
    /// The index names a block that the node does not return or that does not list it (the text
    /// says which): what a block being replaced looks like.
    Unlisted(String),
    In(Sighting),
}

/// The two reads the wait makes.
trait Chain {
    async fn find(&self, hash: [u8; 32]) -> Result<Found, SdkError>;
    async fn head(&self) -> Result<BlockId, SdkError>;
}

impl Chain for SequencerClient {
    async fn find(&self, hash: [u8; 32]) -> Result<Found, SdkError> {
        let found = self
            .get_transaction(HashType(hash))
            .await
            .map_err(|err| SdkError::Rpc(format!("getTransaction: {err}")))?;
        let Some((_, block_id)) = found else {
            return Ok(Found::Absent);
        };
        let Some(block) = self
            .get_block(block_id)
            .await
            .map_err(|err| SdkError::Rpc(format!("getBlock {block_id}: {err}")))?
        else {
            return Ok(Found::Unlisted(format!("block {block_id} not found")));
        };
        let position = block
            .body
            .transactions
            .iter()
            .position(|tx| tx.hash().0 == hash);
        Ok(position.map_or_else(
            || {
                Found::Unlisted(format!(
                    "block {block_id} does not list transaction {}",
                    HashType(hash)
                ))
            },
            |position| {
                Found::In(Sighting {
                    block: block_id,
                    block_hash: block.header.hash.0,
                    reverted: block.body.is_reverted(position),
                })
            },
        ))
    }

    async fn head(&self) -> Result<BlockId, SdkError> {
        self.get_last_block_id()
            .await
            .map_err(|err| SdkError::Rpc(format!("getLastBlockId: {err}")))
    }
}

/// Waits until the transaction `hash` is in a block (polling `getTransaction` every `poll`) and
/// that block is `depth` blocks behind the head with the transaction still in it and its outcome
/// unchanged ([`DepthWatch`]), then reads its outcome from the block's receipts (`is_reverted`).
/// Returns the block id.
///
/// `depth` 0 takes the first block that lists the transaction, which is right only where a block
/// is never replaced (a standalone sequencer). `timeout` bounds each wait without progress: for
/// the transaction to appear, and, once it is in a block, for the head to move. With `depth` above
/// 0 it must exceed the longest block gap of the chain, or a healthy wait runs out. A block that
/// is replaced, or a transaction that moves to another block, starts the wait again, at most
/// [`MAX_REPLACEMENTS`] times. A transaction first seen when its block is already `depth` deep
/// settles on that one read.
///
/// With `depth` above 0 a failed read is not the end of the wait (a wait at depth makes many
/// reads, and giving up would lose track of a transaction that may be in a block): it counts as a
/// look that showed no progress, as does an index that names a block the node does not return or
/// that does not list the transaction, and the last such trouble is named if the wait runs out.
/// Progress is the sighting changing or the head rising above every head read since it changed.
///
/// A reverted transaction is still included and charged (S8), so inclusion alone does not mean
/// it applied.
///
/// # Errors
/// [`SdkError::Reverted`] if the block marks it reverted; [`SdkError::Rpc`] if the transaction is
/// not included within `timeout`, nothing moves for `timeout` before the block is `depth` deep, or
/// its block was replaced more than [`MAX_REPLACEMENTS`] times. At `depth` 0 a failed read, or an
/// index that names a block without the transaction, is an error at once, as it always was there.
pub async fn confirm(
    client: &SequencerClient,
    hash: [u8; 32],
    poll: Duration,
    timeout: Duration,
    depth: u64,
) -> Result<BlockId, SdkError> {
    let sighting = settle(client, hash, poll, timeout, depth).await?;
    if sighting.reverted {
        return Err(reverted(hash, sighting.block));
    }
    Ok(sighting.block)
}

/// The error for the transaction `hash` settled as reverted in `block`.
#[must_use]
pub fn reverted(hash: [u8; 32], block: BlockId) -> SdkError {
    SdkError::Reverted(format!(
        "transaction {} reverted in block {block}",
        HashType(hash)
    ))
}

/// As [`confirm`], returning the settled sighting whatever its outcome: a caller that acts on a
/// revert (sending a timed instruction again) needs the block it reverted in.
///
/// # Errors
/// As [`confirm`], except that a reverted transaction is not an error.
pub async fn settle(
    client: &SequencerClient,
    hash: [u8; 32],
    poll: Duration,
    timeout: Duration,
    depth: u64,
) -> Result<Sighting, SdkError> {
    Wait::new(hash, timeout, depth).run(client, poll).await
}

/// One wait: the watch and what the loop keeps beside it.
struct Wait {
    hash: [u8; 32],
    timeout: Duration,
    depth: u64,
    watch: DepthWatch,
    /// When something last moved: the sighting changed or the head passed [`Wait::top`].
    progress: Instant,
    /// The highest head read since the sighting last changed.
    top: Option<BlockId>,
    ever_seen: bool,
    /// Why the last look showed nothing usable (a failed read, an index naming a block without
    /// the transaction); cleared by a look that reads cleanly.
    trouble: Option<String>,
}

impl Wait {
    fn new(hash: [u8; 32], timeout: Duration, depth: u64) -> Self {
        Self {
            hash,
            timeout,
            depth,
            watch: DepthWatch::new(depth),
            progress: Instant::now(),
            top: None,
            ever_seen: false,
            trouble: None,
        }
    }

    async fn run(mut self, chain: &impl Chain, poll: Duration) -> Result<Sighting, SdkError> {
        loop {
            if let Some(sighting) = self.look(chain).await? {
                return Ok(sighting);
            }
            if self.watch.replaced() > MAX_REPLACEMENTS {
                return Err(SdkError::Rpc(format!(
                    "transaction {}: its block was replaced {} times; not waiting further",
                    HashType(self.hash),
                    self.watch.replaced()
                )));
            }
            if self.progress.elapsed() >= self.timeout {
                return Err(SdkError::Rpc(self.not_settled()));
            }
            let pause = if self.watch.held().is_some() {
                poll.max(DEPTH_POLL)
            } else {
                poll
            };
            tokio::time::sleep(pause).await;
        }
    }

    /// One look. `Ok(Some)` when settled; `Ok(None)` to look again; `Err` only at depth 0.
    async fn look(&mut self, chain: &impl Chain) -> Result<Option<Sighting>, SdkError> {
        let seen = match chain.find(self.hash).await {
            Ok(Found::In(sighting)) => Some(sighting),
            Ok(Found::Absent) => None,
            // Where blocks are never replaced this is a broken index, not a block in flight.
            Ok(Found::Unlisted(why)) if self.depth == 0 => return Err(SdkError::Rpc(why)),
            // At depth this is a block in flight or a replica that lags: a look that showed
            // nothing, not a loss. A block that really went shows as absent or elsewhere next.
            Ok(Found::Unlisted(why)) => {
                self.trouble = Some(why);
                return Ok(None);
            }
            Err(err) if self.depth == 0 => return Err(err),
            Err(err) => return Ok(self.failed(&err)),
        };
        let Some(sighting) = seen else {
            self.trouble = None;
            return Ok(self.observe(None));
        };
        self.ever_seen = true;
        // The head is read after the sighting, so the depth is never overstated.
        let head = if self.depth == 0 {
            sighting.block
        } else {
            match chain.head().await {
                Ok(head) => head,
                Err(err) => return Ok(self.failed(&err)),
            }
        };
        self.trouble = None;
        Ok(self.observe(Some((sighting, head))))
    }

    /// A read that failed during a wait at depth: no progress, and remembered.
    fn failed(&mut self, err: &SdkError) -> Option<Sighting> {
        self.trouble = Some(format!("last read failed: {err}"));
        None
    }

    /// Feeds the watch one clean look: the sighting with the head read after it, or `None` when
    /// no block lists the transaction.
    fn observe(&mut self, look: Option<(Sighting, BlockId)>) -> Option<Sighting> {
        let (seen, head) = look.unzip();
        match self.watch.observe(seen, head.unwrap_or_default()) {
            Step::Settled(sighting) => Some(sighting),
            Step::Waiting { changed } => {
                // A changed sighting starts the count again from this head (after a replacement
                // the head may sit below where it was). Otherwise only a head above every head
                // seen is progress, so an endpoint that alternates between two heads does not
                // keep a stalled wait alive.
                if changed || head > self.top {
                    self.progress = Instant::now();
                    self.top = head;
                }
                None
            }
        }
    }

    /// The error text of a wait that ran out: never seen, seen and lost, or seen but not deep
    /// enough; with the last trouble, if the wait ended on one.
    fn not_settled(&self) -> String {
        let (hash, timeout) = (HashType(self.hash), self.timeout);
        let text = match self.watch.held() {
            None if self.ever_seen => format!(
                "transaction {hash} was in a block that was replaced (replacements: {}) and is in none since {timeout:?}; it may still land",
                self.watch.replaced()
            ),
            None => format!("transaction {hash} not included within {timeout:?}"),
            Some(sighting) => format!(
                "transaction {hash} is in block {} but nothing advanced for {timeout:?} before it was {} blocks deep",
                sighting.block, self.depth
            ),
        };
        match &self.trouble {
            Some(trouble) => format!("{text} ({trouble})"),
            None => text,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::VecDeque};

    use super::*;

    const HASH: [u8; 32] = [7; 32];
    const POLL: Duration = Duration::from_secs(1);
    const TIMEOUT: Duration = Duration::from_secs(900);

    type Reply = (Result<Found, SdkError>, Result<BlockId, SdkError>);

    /// A chain that answers from a script, one entry per look; the last entry repeats.
    struct Script {
        replies: RefCell<VecDeque<Reply>>,
        heads_read: RefCell<u32>,
    }

    impl Script {
        fn new(replies: Vec<Reply>) -> Self {
            Self {
                replies: RefCell::new(replies.into()),
                heads_read: RefCell::new(0),
            }
        }

        fn current(&self) -> Reply {
            self.replies.borrow().front().cloned().expect("a reply")
        }

        fn advance(&self) {
            let mut replies = self.replies.borrow_mut();
            if replies.len() > 1 {
                replies.pop_front();
            }
        }
    }

    impl Chain for Script {
        async fn find(&self, _: [u8; 32]) -> Result<Found, SdkError> {
            let (found, _) = self.current();
            // A look that reads no head ends here.
            if !matches!(found, Ok(Found::In(_))) {
                self.advance();
            }
            found
        }

        async fn head(&self) -> Result<BlockId, SdkError> {
            let mut heads_read = self.heads_read.borrow_mut();
            *heads_read = heads_read.saturating_add(1);
            drop(heads_read);
            let (_, head) = self.current();
            self.advance();
            head
        }
    }

    const fn at(block: BlockId, hash: u8, reverted: bool) -> Sighting {
        Sighting {
            block,
            block_hash: [hash; 32],
            reverted,
        }
    }

    fn seen(sighting: Sighting, head: BlockId) -> Reply {
        (Ok(Found::In(sighting)), Ok(head))
    }

    fn absent() -> Reply {
        (Ok(Found::Absent), Ok(0))
    }

    fn down(what: &str) -> SdkError {
        SdkError::Rpc(what.to_owned())
    }

    async fn wait(script: &Script, depth: u64) -> Result<Sighting, SdkError> {
        Wait::new(HASH, TIMEOUT, depth).run(script, POLL).await
    }

    fn rpc_text(result: Result<Sighting, SdkError>) -> String {
        match result {
            Err(SdkError::Rpc(text)) => text,
            other => panic!("expected an Rpc error, got {other:?}"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn depth_zero_takes_the_first_sighting_and_never_reads_the_head() {
        let first = at(10, 1, false);
        let script = Script::new(vec![absent(), absent(), seen(first, 99)]);
        assert_eq!(wait(&script, 0).await, Ok(first));
        assert_eq!(*script.heads_read.borrow(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn depth_zero_keeps_the_old_errors() {
        let unlisted = (Ok(Found::Unlisted("block 10 not found".to_owned())), Ok(0));
        let text = rpc_text(wait(&Script::new(vec![unlisted]), 0).await);
        assert_eq!(text, "block 10 not found");
        let started = Instant::now();
        let text = rpc_text(wait(&Script::new(vec![absent()]), 0).await);
        assert!(text.contains("not included within 900s"), "{text}");
        assert!(started.elapsed() >= TIMEOUT && started.elapsed() < TIMEOUT.saturating_add(POLL));
        let failed = (Err(down("getTransaction: refused")), Ok(0));
        let text = rpc_text(wait(&Script::new(vec![absent(), failed]), 0).await);
        assert_eq!(text, "getTransaction: refused");
    }

    /// 2026-12-15: applied in block 18432, that block replaced, reverted in block 18441.
    #[tokio::test(start_paused = true)]
    async fn the_outcome_after_a_replacement_is_the_one_returned() {
        let (first, second) = (at(18_432, 1, false), at(18_441, 2, true));
        let script = Script::new(vec![
            seen(first, 18_432),
            seen(first, 18_434),
            (
                Ok(Found::Unlisted("block 18432 does not list it".to_owned())),
                Ok(0),
            ),
            absent(),
            seen(second, 18_441),
            seen(second, 18_457),
        ]);
        assert_eq!(wait(&script, 16).await, Ok(second));
    }

    #[tokio::test(start_paused = true)]
    async fn a_head_read_that_fails_on_the_first_sighting_is_not_the_end() {
        let first = at(10, 1, false);
        let script = Script::new(vec![
            (Ok(Found::In(first)), Err(down("getLastBlockId: 502"))),
            (Err(down("getTransaction: 502")), Ok(0)),
            seen(first, 13),
        ]);
        assert_eq!(wait(&script, 3).await, Ok(first));
    }

    #[tokio::test(start_paused = true)]
    async fn a_stalled_head_runs_out_and_names_the_block_and_the_last_failure() {
        let first = at(10, 1, false);
        let script = Script::new(vec![seen(first, 11)]);
        let started = Instant::now();
        let text = rpc_text(wait(&script, 3).await);
        assert!(text.contains("is in block 10"), "{text}");
        assert!(text.contains("3 blocks deep"), "{text}");
        assert!(started.elapsed() >= TIMEOUT);

        let script = Script::new(vec![
            seen(first, 11),
            (Ok(Found::In(first)), Err(down("getLastBlockId: reset"))),
        ]);
        let text = rpc_text(wait(&script, 3).await);
        assert!(text.contains("is in block 10"), "{text}");
        assert!(
            text.contains("last read failed: sequencer: getLastBlockId: reset"),
            "{text}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_head_that_keeps_moving_keeps_the_wait_alive_past_the_timeout() {
        let first = at(10, 1, false);
        let script = Script::new(vec![
            seen(first, 10),
            seen(first, 11),
            seen(first, 12),
            seen(first, 13),
        ]);
        let mut wait = Wait::new(HASH, Duration::from_secs(8), 3);
        // Three head moves, each 5 s after the last (DEPTH_POLL): 15 s in all, above the 8 s
        // timeout, and still settled because every look showed progress.
        let started = Instant::now();
        let settled = loop {
            if let Some(sighting) = wait.look(&script).await.expect("look") {
                break sighting;
            }
            assert!(wait.progress.elapsed() < wait.timeout);
            tokio::time::sleep(DEPTH_POLL).await;
        };
        assert_eq!(settled, first);
        assert!(started.elapsed() > wait.timeout);
    }

    #[tokio::test(start_paused = true)]
    async fn a_head_that_alternates_without_rising_does_not_keep_a_stalled_wait_alive() {
        let first = at(90, 1, false);
        let mut replies = vec![seen(first, 100)];
        for _ in 0..400 {
            replies.push(seen(first, 99));
            replies.push(seen(first, 100));
        }
        let started = Instant::now();
        let text = rpc_text(wait(&Script::new(replies), 16).await);
        assert!(text.contains("is in block 90"), "{text}");
        assert!(started.elapsed() < TIMEOUT.saturating_add(DEPTH_POLL));
    }

    #[tokio::test(start_paused = true)]
    async fn after_a_replacement_a_lower_head_that_rises_is_progress() {
        let (first, second) = (at(10, 1, false), at(8, 2, false));
        let mut wait = Wait::new(HASH, TIMEOUT, 50);
        assert_eq!(wait.observe(Some((first, 40))), None);
        tokio::time::sleep(Duration::from_secs(600)).await;
        // Another block lists it and the head is below where it was: the count starts here.
        assert_eq!(wait.observe(Some((second, 20))), None);
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert_eq!(wait.observe(Some((second, 21))), None);
        assert!(wait.progress.elapsed() < Duration::from_secs(1));
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert_eq!(wait.observe(Some((second, 21))), None);
        assert!(wait.progress.elapsed() >= Duration::from_secs(600));
    }

    /// The block is replaced when it is one block short of deep: by height alone the new block is
    /// deep enough on the look that finds it, and it must still be seen again.
    #[tokio::test(start_paused = true)]
    async fn a_replacement_found_when_the_block_is_almost_deep_is_not_settled_on_that_look() {
        let (first, second) = (at(10, 1, false), at(10, 2, true));
        let script = Script::new(vec![seen(first, 10), seen(first, 12), seen(second, 13)]);
        let mut held = Wait::new(HASH, TIMEOUT, 3);
        assert_eq!(held.look(&script).await, Ok(None));
        assert_eq!(held.look(&script).await, Ok(None));
        assert_eq!(held.look(&script).await, Ok(None));
        assert_eq!(held.watch.replaced(), 1);
        assert_eq!(held.look(&script).await, Ok(Some(second)));

        let script = Script::new(vec![seen(first, 10), seen(first, 12), seen(second, 13)]);
        assert_eq!(wait(&script, 3).await, Ok(second));
    }

    #[tokio::test(start_paused = true)]
    async fn at_depth_a_failed_read_before_the_first_sighting_is_not_the_end() {
        let first = at(10, 1, false);
        let script = Script::new(vec![
            (Err(down("getTransaction: 502")), Ok(0)),
            (Err(down("getBlock 10: 502")), Ok(0)),
            seen(first, 13),
        ]);
        assert_eq!(wait(&script, 3).await, Ok(first));
        let never = Script::new(vec![(Err(down("getTransaction: 502")), Ok(0))]);
        let text = rpc_text(wait(&never, 3).await);
        assert!(text.contains("not included within 900s"), "{text}");
        assert!(
            text.contains("last read failed: sequencer: getTransaction: 502"),
            "{text}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_index_that_flaps_is_not_counted_as_a_replacement() {
        let first = at(10, 1, false);
        let unlisted = || (Ok(Found::Unlisted("block 10 not found".to_owned())), Ok(0));
        let mut replies = Vec::new();
        for _ in 0..20 {
            replies.push(seen(first, 11));
            replies.push(unlisted());
        }
        replies.push(seen(first, 13));
        let script = Script::new(replies);
        let mut wait = Wait::new(HASH, TIMEOUT, 3);
        let settled = loop {
            if let Some(sighting) = wait.look(&script).await.expect("look") {
                break sighting;
            }
        };
        assert_eq!(settled, first);
        assert_eq!(wait.watch.replaced(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_transaction_lost_after_a_replacement_says_so_and_does_not_say_never_included() {
        let script = Script::new(vec![seen(at(10, 1, false), 10), absent()]);
        let text = rpc_text(wait(&script, 3).await);
        assert!(
            text.contains("was in a block that was replaced (replacements: 1)"),
            "{text}"
        );
        assert!(text.contains("may still land"), "{text}");
        assert!(!text.contains("not included"), "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_transaction_that_keeps_moving_ends_the_wait_after_the_cap() {
        let mut replies = Vec::new();
        for n in 0..=MAX_REPLACEMENTS {
            let block = BlockId::from(n).saturating_add(10);
            replies.push(seen(at(block, 1, false), block));
            replies.push(absent());
        }
        let text = rpc_text(wait(&Script::new(replies), 3).await);
        assert!(text.contains("replaced 9 times"), "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn an_index_that_names_a_block_without_it_waits_at_depth_and_names_the_cause() {
        let unlisted = (Ok(Found::Unlisted("block 10 not found".to_owned())), Ok(0));
        let text = rpc_text(wait(&Script::new(vec![unlisted]), 3).await);
        assert!(text.contains("not included within 900s"), "{text}");
        assert!(text.contains("(block 10 not found)"), "{text}");
    }
}
