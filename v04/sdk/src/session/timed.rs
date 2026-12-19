//! [`Live::run_timed`]: a timed instruction sent again with a fresh claim when it reverted on its
//! time claim ([`crate::resend`] decides). The loop itself is [`drive`], over a [`Timed`] chain,
//! so that it can be run without a sequencer.

use sequencer_service_rpc::RpcClient as _;

use super::{Live, Res, timed_resends};
use crate::{
    Plan, SdkError,
    landing::reverted,
    resend::{AfterRevert, after_revert},
};

/// How one send of a timed instruction ended, once settled and recorded.
pub(super) enum Landed {
    Applied,
    /// Reverted in `block`; `error` says so, naming the transaction.
    Reverted {
        block: u64,
        error: String,
    },
}

/// What [`drive`] needs of the chain.
pub(super) trait Timed {
    /// A fresh time claim, ms.
    async fn claim(&mut self) -> Res<u64>;
    /// Builds the instruction for `claim_ms`, sends it, waits until it is settled and records it.
    async fn send(&mut self, claim_ms: u64) -> Res<Landed>;
    /// The time block `block` is stamped with, ms.
    async fn block_time(&mut self, block: u64) -> Res<u64>;
}

/// The rule's fixed inputs for one timed instruction.
pub(super) struct Rule<'a> {
    pub label: &'a str,
    pub slack_ms: u64,
    pub granularity_ms: u64,
    pub resends_allowed: u32,
}

/// Sends until the instruction applies, or reverts for a reason a fresh claim would not cure, or
/// no resend is left. Returns the claim of the send that applied. Any error from `chain` ends
/// it: nothing is sent after an error.
pub(super) async fn drive(chain: &mut impl Timed, rule: &Rule<'_>) -> Res<u64> {
    let Rule {
        label,
        slack_ms,
        granularity_ms,
        resends_allowed: allowed,
    } = *rule;
    let mut done = 0_u32;
    loop {
        let claim = chain.claim().await?;
        let (block, error) = match chain.send(claim).await? {
            Landed::Applied => return Ok(claim),
            Landed::Reverted { block, error } => (block, error),
        };
        // The clock a transaction reads is the one the block before its own wrote.
        let previous = chain
            .block_time(block.saturating_sub(1))
            .await
            .map_err(|why| format!("{label}: {error}; not sent again: {why}"))?;
        match after_revert(claim, previous, slack_ms, granularity_ms, done, allowed) {
            AfterRevert::Resend => {
                done = done.saturating_add(1);
                println!(
                    "{label}: reverted in block {block}; the block before it is stamped {previous} ms, which refuses the claim {claim} ms; sending again with a fresh claim (resend {done} of {allowed})"
                );
            }
            AfterRevert::NotTheClaim => {
                return Err(format!(
                    "{label}: {error}; the claim {claim} ms held at the block before it ({previous} ms), so it is not sent again"
                )
                .into());
            }
            AfterRevert::OutOfResends => {
                return Err(format!(
                    "{label}: {error}; the block before it ({previous} ms) refuses the claim {claim} ms and no resend is left ({done} of {allowed} used)"
                )
                .into());
            }
        }
    }
}

/// [`Timed`] over the live session, for one instruction.
struct OnChain<'a, F> {
    live: &'a mut Live,
    label: &'a str,
    plan_at: F,
}

impl<F: Fn(u64) -> Result<Plan, SdkError>> Timed for OnChain<'_, F> {
    async fn claim(&mut self) -> Res<u64> {
        self.live.claim_ms().await
    }

    async fn send(&mut self, claim_ms: u64) -> Res<Landed> {
        let label = self.label;
        let plan = (self.plan_at)(claim_ms).map_err(|err| format!("{label}: {err}"))?;
        let attempt = self.live.attempt(label, &plan, 0).await?;
        if !attempt.sighting.reverted {
            self.live.record(label.to_owned(), attempt)?;
            return Ok(Landed::Applied);
        }
        let block = attempt.sighting.block;
        let error = reverted(attempt.sent.hash, block).to_string();
        // A fee that could not be read ends the run here: nothing is sent again blind.
        self.live.record(format!("{label} (reverted)"), attempt)?;
        Ok(Landed::Reverted { block, error })
    }

    async fn block_time(&mut self, block: u64) -> Res<u64> {
        let found = self.live.client.get_block(block).await?;
        Ok(found
            .ok_or_else(|| format!("block {block} not found"))?
            .header
            .timestamp)
    }
}

impl Live {
    /// As [`Live::run`], for an instruction that carries a time claim: `plan_at` builds the plan
    /// for a claim, and the claim is read here ([`Live::claim_ms`]). If the transaction settles
    /// as reverted and the time of the block before its own refuses the claim under `slack_ms`
    /// (the config's slack) and the session's granularity, the instruction is built again with a
    /// fresh claim and sent again, at most [`timed_resends`] times ([`crate::resend`]). A revert
    /// the claim does not explain is never sent again. Every transaction sent is recorded with
    /// the fee it was charged, the reverted ones too. Returns the claim of the send that applied:
    /// after a resend it is not the first claim read, so a caller that reasons from the claim
    /// (an eta, a deadline) must use this one.
    ///
    /// # Errors
    /// As [`Live::run`]; or if the transaction reverted and is not sent again (the claim held,
    /// no resend is left, or the block before its own could not be read).
    pub async fn run_timed(
        &mut self,
        label: &str,
        slack_ms: u64,
        plan_at: impl Fn(u64) -> Result<Plan, SdkError>,
    ) -> Res<u64> {
        let rule = Rule {
            label,
            slack_ms,
            granularity_ms: self.clock_granularity_ms,
            // Read before anything is sent, so a bad setting cannot lose a sent hash.
            resends_allowed: timed_resends()?,
        };
        let mut chain = OnChain {
            live: self,
            label,
            plan_at,
        };
        drive(&mut chain, &rule).await
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::{Landed, Res, Rule, Timed, drive};

    const SLACK: u64 = 300_000;
    const STEP: u64 = 1_000;
    const T0: u64 = 1_000_000_000;
    const LATE: u64 = T0 + 2 * SLACK;

    /// A chain that answers from a script and keeps what it was asked.
    #[derive(Default)]
    struct Script {
        claims: VecDeque<u64>,
        sends: VecDeque<Res<Landed>>,
        /// The time of the block before each reverting block, in order; `None` is a failed read.
        times: VecDeque<Option<u64>>,
        sent_with: Vec<u64>,
        blocks_read: Vec<u64>,
    }

    impl Timed for Script {
        async fn claim(&mut self) -> Res<u64> {
            self.claims
                .pop_front()
                .ok_or_else(|| "claim: script ran out".into())
        }

        async fn send(&mut self, claim_ms: u64) -> Res<Landed> {
            self.sent_with.push(claim_ms);
            self.sends
                .pop_front()
                .unwrap_or_else(|| Err("send: script ran out".into()))
        }

        async fn block_time(&mut self, block: u64) -> Res<u64> {
            self.blocks_read.push(block);
            self.times
                .pop_front()
                .flatten()
                .ok_or_else(|| format!("block {block} not found").into())
        }
    }

    fn reverted_in(block: u64) -> Res<Landed> {
        Ok(Landed::Reverted {
            block,
            error: format!("transaction X reverted in block {block}"),
        })
    }

    fn rule(resends_allowed: u32) -> Rule<'static> {
        Rule {
            label: "engine: Bid",
            slack_ms: SLACK,
            granularity_ms: STEP,
            resends_allowed,
        }
    }

    async fn run(script: &mut Script, allowed: u32) -> Result<u64, String> {
        drive(script, &rule(allowed))
            .await
            .map_err(|err| err.to_string())
    }

    #[tokio::test]
    async fn an_instruction_that_applies_is_sent_once() {
        let mut script = Script {
            claims: [T0].into(),
            sends: [Ok(Landed::Applied)].into(),
            ..Script::default()
        };

        assert_eq!(run(&mut script, 2).await, Ok(T0));
        assert_eq!(script.sent_with, [T0]);
        assert!(script.blocks_read.is_empty());
    }

    /// The 2026-12-15 case: the block before the reverting one is stamped past the slack.
    #[tokio::test]
    async fn a_revert_the_claim_explains_is_sent_again_with_a_fresh_claim() {
        let mut script = Script {
            claims: [T0, LATE].into(),
            sends: [reverted_in(18_441), Ok(Landed::Applied)].into(),
            times: [Some(LATE)].into(),
            ..Script::default()
        };

        assert_eq!(run(&mut script, 2).await, Ok(LATE));
        assert_eq!(script.sent_with, [T0, LATE]);
        assert_eq!(script.blocks_read, [18_440]);
    }

    #[tokio::test]
    async fn a_revert_with_a_claim_that_held_is_never_sent_again() {
        let mut script = Script {
            claims: [T0].into(),
            sends: [reverted_in(50)].into(),
            times: [Some(T0 + 60_000)].into(),
            ..Script::default()
        };

        let err = run(&mut script, 2).await.expect_err("stops");

        assert!(err.contains("reverted in block 50"), "{err}");
        assert!(err.contains("held"), "{err}");
        assert_eq!(script.sent_with, [T0]);
    }

    #[tokio::test]
    async fn with_no_resend_allowed_a_stale_claim_is_sent_once() {
        let mut script = Script {
            claims: [T0].into(),
            sends: [reverted_in(50)].into(),
            times: [Some(LATE)].into(),
            ..Script::default()
        };

        let err = run(&mut script, 0).await.expect_err("stops");

        assert!(err.contains("no resend is left (0 of 0 used)"), "{err}");
        assert_eq!(script.sent_with, [T0]);
    }

    /// However often the chain refuses the claim, the sends are the first and `allowed` more.
    #[tokio::test]
    async fn the_sends_never_exceed_one_more_than_the_resends_allowed() {
        let mut script = Script {
            claims: [T0, LATE, LATE + 2 * SLACK, LATE + 4 * SLACK].into(),
            sends: [
                reverted_in(10),
                reverted_in(20),
                reverted_in(30),
                reverted_in(40),
            ]
            .into(),
            times: [Some(LATE), Some(LATE + 2 * SLACK), Some(LATE + 4 * SLACK)].into(),
            ..Script::default()
        };

        let err = run(&mut script, 2).await.expect_err("stops");

        assert!(err.contains("no resend is left (2 of 2 used)"), "{err}");
        assert_eq!(script.sent_with.len(), 3);
        assert_eq!(script.blocks_read, [9, 19, 29]);
    }

    /// A send that did not settle (a timeout, a refused simulation) may still land: no resend.
    #[tokio::test]
    async fn an_error_from_a_send_ends_the_run_without_another_send() {
        let mut script = Script {
            claims: [T0, LATE].into(),
            sends: [Err("engine: Bid: not settled".into()), Ok(Landed::Applied)].into(),
            ..Script::default()
        };

        let err = run(&mut script, 2).await.expect_err("stops");

        assert!(err.contains("not settled"), "{err}");
        assert_eq!(script.sent_with, [T0]);
    }

    #[tokio::test]
    async fn a_previous_block_that_cannot_be_read_ends_the_run_without_another_send() {
        let mut script = Script {
            claims: [T0, LATE].into(),
            sends: [reverted_in(50), Ok(Landed::Applied)].into(),
            times: [None].into(),
            ..Script::default()
        };

        let err = run(&mut script, 2).await.expect_err("stops");

        assert!(err.contains("reverted in block 50"), "{err}");
        assert!(err.contains("not sent again: block 49 not found"), "{err}");
        assert_eq!(script.sent_with, [T0]);
    }

    #[tokio::test]
    async fn a_fresh_claim_that_cannot_be_read_ends_the_run_after_the_first_send() {
        let mut script = Script {
            claims: [T0].into(),
            sends: [reverted_in(50), Ok(Landed::Applied)].into(),
            times: [Some(LATE)].into(),
            ..Script::default()
        };

        let err = run(&mut script, 2).await.expect_err("stops");

        assert!(err.contains("claim: script ran out"), "{err}");
        assert_eq!(script.sent_with, [T0]);
    }
}
