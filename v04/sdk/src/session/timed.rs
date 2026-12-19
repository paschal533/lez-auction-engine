//! [`Live::run_timed`]: a timed instruction sent again with a fresh claim when it reverted on its
//! time claim ([`crate::resend`] decides).

use sequencer_service_rpc::RpcClient as _;

use super::{Live, Res, timed_resends};
use crate::{
    Plan, SdkError,
    landing::reverted,
    resend::{AfterRevert, after_revert},
};

impl Live {
    /// As [`Live::run`], for an instruction that carries a time claim: `plan_at` builds the plan
    /// for a claim, and the claim is read here ([`Live::claim_ms`]). If the transaction settles
    /// as reverted and the time of the block before its own refuses the claim under `slack_ms`
    /// (the config's slack) and the session's granularity, the instruction is built again with a
    /// fresh claim and sent again, at most [`timed_resends`] times ([`crate::resend`]). A revert
    /// the claim does not explain is never sent again. Every transaction sent is recorded with
    /// the fee it was charged, the reverted ones too.
    ///
    /// # Errors
    /// As [`Live::run`]; or if the transaction reverted and is not sent again (the claim held,
    /// no resend is left, or the block before its own could not be read).
    pub async fn run_timed(
        &mut self,
        label: &str,
        slack_ms: u64,
        plan_at: impl Fn(u64) -> Result<Plan, SdkError>,
    ) -> Res<()> {
        let allowed = timed_resends()?;
        let mut done = 0_u32;
        loop {
            let claim = self.claim_ms().await?;
            let plan = plan_at(claim).map_err(|err| format!("{label}: {err}"))?;
            let attempt = self.attempt(label, &plan, 0).await?;
            if !attempt.sighting.reverted {
                return self.record(label.to_owned(), attempt);
            }
            let block = attempt.sighting.block;
            let err = reverted(attempt.sent.hash, block);
            // A fee that could not be read ends the run here: nothing is sent again blind.
            self.record(format!("{label} (reverted)"), attempt)?;
            let previous = self
                .block_time_ms(block.saturating_sub(1))
                .await
                .map_err(|why| format!("{label}: {err}; not sent again: {why}"))?;
            let step = self.clock_granularity_ms;
            match after_revert(claim, previous, slack_ms, step, done, allowed) {
                AfterRevert::Resend => {
                    done = done.saturating_add(1);
                    println!(
                        "{label}: reverted in block {block}; the block before it is stamped {previous} ms, which refuses the claim {claim} ms; sending again with a fresh claim (resend {done} of {allowed})"
                    );
                }
                AfterRevert::NotTheClaim => {
                    return Err(format!(
                        "{label}: {err}; the claim {claim} ms held at the block before it ({previous} ms), so it is not sent again"
                    )
                    .into());
                }
                AfterRevert::OutOfResends => {
                    return Err(format!(
                        "{label}: {err}; the block before it ({previous} ms) refuses the claim {claim} ms and no resend is left ({done} of {allowed} used)"
                    )
                    .into());
                }
            }
        }
    }

    /// The time block `block` is stamped with, ms: what the engine reads as the clock in the
    /// next block.
    async fn block_time_ms(&self, block: u64) -> Res<u64> {
        let found = self.client.get_block(block).await?;
        Ok(found
            .ok_or_else(|| format!("block {block} not found"))?
            .header
            .timestamp)
    }
}
