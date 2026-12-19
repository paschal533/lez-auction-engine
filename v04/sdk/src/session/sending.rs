//! One send of the session: the transaction sent, waited for until it is settled, and recorded
//! with the fee the payer was charged.

use common::HashType;
use lee::signature::PublicAccountSecret;
use sequencer_service_rpc::RpcClient as _;

use super::{Live, POLL, Res, Row, confirm_depth, inclusion_timeout};
use crate::{Plan, Sent, depth::Sighting, live::send_signed_within};

impl Live {
    /// Sends `plan` and waits until it is settled, applied or reverted; the fee is what the
    /// payer's balance fell by, less `moved` when the transaction applied (a reverted one moves
    /// nothing).
    pub(super) async fn attempt(&self, label: &str, plan: &Plan, moved: u128) -> Res<Attempt> {
        // Read before anything is sent, so a bad setting cannot lose a sent hash.
        let timeout = inclusion_timeout()?;
        let depth = confirm_depth()?;
        let before = self.client.get_account_balance(self.payer).await?;
        let budget = self.payer_floor.map(|floor| before.saturating_sub(floor));
        let keys: Vec<&PublicAccountSecret> = self.keys.values().collect();
        let (client, wallet) = (&self.client, &self.wallet);
        let sent = send_signed_within(client, wallet, plan, self.payer, &keys, budget)
            .await
            .map_err(|err| format!("{label}: {err}"))?;
        let sighting = crate::settle(&self.client, sent.hash, POLL, timeout, depth)
            .await
            .map_err(|err| format!("{label}: {err}"))?;
        // From here the transaction is settled: whatever goes wrong reading its fee, it is
        // returned so that it is recorded with its hash and block.
        let moved = if sighting.reverted { 0 } else { moved };
        let fee = match self.client.get_account_balance(self.payer).await {
            Ok(after) => fee_charged(before, after, moved, sent.max_fee),
            Err(err) => Err(format!("the payer's balance could not be read ({err})")),
        };
        Ok(Attempt {
            sent,
            sighting,
            fee,
        })
    }

    /// The cycles `plan` would use if it were sent now; nothing is sent.
    ///
    /// # Errors
    /// If it would revert, or the sequencer fails.
    pub async fn simulate(&self, plan: &Plan) -> Res<u64> {
        Ok(crate::live::simulate(&self.client, &self.wallet, plan, self.payer).await?)
    }

    /// Prints one settled transaction and keeps it for the summary. A fee that could not be
    /// established is kept as 0.
    ///
    /// # Errors
    /// If the fee could not be established; the row is kept all the same, and the error names
    /// the transaction and its block.
    pub(super) fn record(&mut self, label: String, attempt: Attempt) -> Res<()> {
        let Attempt {
            sent,
            sighting,
            fee,
        } = attempt;
        let block = sighting.block;
        let (fee, trouble) = match fee {
            Ok(fee) => (fee, None),
            Err(why) => (0, Some(why)),
        };
        println!(
            "{label:<26} tx {} block {block:>4} cycles {:>9} gas_limit {:>9} max_fee {:>9} fee {fee:>9}",
            HashType(sent.hash),
            sent.cycles,
            sent.gas_limit,
            sent.max_fee,
        );
        let hash = HashType(sent.hash);
        let outcome = trouble.map_or(Ok(()), |why| {
            Err(format!(
                "{label}: transaction {hash} settled in block {block}, but {why}; its fee is recorded as 0"
            )
            .into())
        });
        self.rows.push(Row {
            label,
            sent,
            block,
            fee,
        });
        outcome
    }
}

/// One transaction sent and settled, with the fee it was charged or why that is not known.
pub(super) struct Attempt {
    pub(super) sent: Sent,
    pub(super) sighting: Sighting,
    pub(super) fee: Result<u128, String>,
}

/// The fee behind a payer balance that went from `before` to `after` in a transaction that
/// itself moved `moved` away.
///
/// # Errors
/// If the balance rose, fell by less than `moved`, or the fee is above `max_fee`.
fn fee_charged(before: u128, after: u128, moved: u128, max_fee: u128) -> Result<u128, String> {
    let fee = before
        .checked_sub(after)
        .ok_or("the payer's balance rose")?
        .checked_sub(moved)
        .ok_or_else(|| format!("the payer's balance fell by less than {moved}"))?;
    if fee > max_fee {
        return Err(format!("it was charged {fee}, above its max_fee {max_fee}"));
    }
    Ok(fee)
}

#[cfg(test)]
mod tests {
    use super::fee_charged;

    #[test]
    fn the_fee_is_the_payers_fall_less_what_the_transaction_moved() {
        assert_eq!(fee_charged(1_000, 900, 0, 100), Ok(100));
        assert_eq!(fee_charged(1_000, 600, 300, 100), Ok(100));
        assert_eq!(fee_charged(1_000, 1_000, 0, 100), Ok(0));
    }

    /// A payer that is topped up while the transaction waits, a transfer that did not happen and
    /// a charge above the declared limit are each named, not turned into a figure.
    #[test]
    fn a_fee_that_cannot_be_established_says_why() {
        let rose = fee_charged(1_000, 1_001, 0, 100).expect_err("rose");
        assert!(rose.contains("balance rose"), "{rose}");
        let short = fee_charged(1_000, 900, 300, 100).expect_err("short");
        assert!(short.contains("fell by less than 300"), "{short}");
        let above = fee_charged(1_000, 800, 0, 100).expect_err("above");
        assert!(
            above.contains("charged 200, above its max_fee 100"),
            "{above}"
        );
    }
}
