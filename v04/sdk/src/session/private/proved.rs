//! A transaction proved ahead of the moment it is for. [`Prover::prove_at`] makes it on the public
//! state as it will be then; [`Prover::send_proved`] sends it once it would do, on the state as it
//! is, exactly what was proved.
//!
//! What a proof fixes of the public side is what crosses between public and private actors, a
//! bid's payment for one. So before a send the plan runs once more without a proof, on the live
//! state, and its crossings are compared with the proved ones. Too early, too late, a stale price,
//! an auction that is over, or one that would now charge less: nothing is sent and nothing is paid.
//! Only a change in the very block that takes the transaction in can still make it revert, which
//! costs its fee.
//!
//! The fee is in the proof too, and base fees can rise while it waits, so the caller prices it
//! ([`Prover::price_at`]) with room to spare. What the chain does not need, it keeps.

use borsh::{BorshDeserialize, BorshSerialize};
use clock_core::ClockAccountData;
use lee::{Account, AccountId, Actor, PrivacyPreservingTransaction, execute_unproven};
use lee_core::Commitment;
use oracle_core::OracleState;
use sequencer_service_rpc::SequencerClient;

use super::{Paths, PrivateSent, Prover, no_publication, presenter, promotion, would_revert};
use crate::{
    Deployment, SdkError,
    live::Wallet,
    private::{PrivateFee, PrivatePlan},
};

/// Leads every encoded [`Proved`]; a change of the layout changes it.
const PROVED_TAG: [u8; 8] = *b"PRVPRF01";

/// The time a transaction is proved for, on the engine deployed as `d`: the public state it is
/// proved on has the clock there and, on the reference oracle, the last price published then.
#[derive(Debug, Clone, Copy)]
pub struct Moment<'a> {
    pub d: &'a Deployment,
    pub now_ms: u64,
}

impl Moment<'_> {
    /// `state` of `actor` as it is taken to be at this moment.
    pub(super) fn of(&self, actor: Actor, state: &[u8]) -> Result<Vec<u8>, SdkError> {
        if actor == self.d.clock {
            let clock: ClockAccountData = borsh::from_slice(state)
                .map_err(|_| SdkError::MissingState("the clock".to_owned()))?;
            return Ok(ClockAccountData {
                timestamp: self.now_ms.max(clock.timestamp),
                ..clock
            }
            .to_bytes());
        }
        match OracleState::decode(state).filter(|_| actor == self.d.oracle) {
            Some(price) => borsh::to_vec(&OracleState {
                timestamp_ms: self.now_ms.max(price.timestamp_ms),
                ..price
            })
            .map_err(|err| SdkError::Encode(err.to_string())),
            None => Ok(state.to_vec()),
        }
    }
}

/// A proved transaction that waits to be sent. Its saved form ([`Proved::encode`]) holds no key,
/// but it holds the plan, which names the bidder's private accounts next to the transaction: a
/// secret for as long as the bid is. `Debug` prints the plan's own summary.
#[derive(Clone, BorshSerialize, BorshDeserialize)]
pub struct Proved {
    tag: [u8; 8],
    plan: PrivatePlan,
    tx: PrivacyPreservingTransaction,
    /// The notes it spends.
    spends: Vec<Commitment>,
    /// Where they and the payments it claims are in the state.
    paths: Paths,
    cycles: u64,
}

impl std::fmt::Debug for Proved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Proved")
            .field("plan", &self.plan)
            .field("claims", &self.paths.payments.len())
            .finish_non_exhaustive()
    }
}

impl Proved {
    #[must_use]
    pub const fn plan(&self) -> &PrivatePlan {
        &self.plan
    }

    /// The saved form. Store it as a secret.
    ///
    /// # Errors
    /// [`SdkError::Encode`] if it does not encode.
    pub fn encode(&self) -> Result<Vec<u8>, SdkError> {
        borsh::to_vec(self).map_err(|err| SdkError::Encode(err.to_string()))
    }

    /// A transaction saved by [`Proved::encode`].
    ///
    /// # Errors
    /// [`SdkError::Encode`] if `bytes` are not one.
    pub fn decode(bytes: &[u8]) -> Result<Self, SdkError> {
        borsh::from_slice(bytes)
            .ok()
            .filter(|proved: &Self| proved.tag == PROVED_TAG)
            .ok_or_else(|| SdkError::Encode("not a saved proved transaction".to_owned()))
    }
}

impl Prover {
    /// This prover with the latest state of each of `accounts`, as the owner's wallet read them
    /// from the chain: what a new process needs to go on.
    ///
    /// # Errors
    /// [`SdkError::MissingState`] for an account no key set given holds.
    pub fn with_notes(
        mut self,
        accounts: impl IntoIterator<Item = (AccountId, Account)>,
    ) -> Result<Self, SdkError> {
        for (address, account) in accounts {
            self.secrets(address)?;
            self.notes.take(address, account);
        }
        Ok(self)
    }

    /// [`Prover::price_in_proof`] for a transaction proved for `at`, at today's base fees.
    ///
    /// # Errors
    /// As [`Prover::price_in_proof`].
    pub async fn price_at(
        &self,
        client: &SequencerClient,
        wallet: &Wallet,
        plan: &PrivatePlan,
        at: Moment<'_>,
    ) -> Result<u128, SdkError> {
        self.price(client, wallet, plan, None, Some(at)).await
    }

    /// Proves `plan` for the moment `at` and sends nothing. The notes it spends must stay unspent
    /// until it is sent: one such transaction waits per private account.
    ///
    /// # Errors
    /// [`SdkError::WouldRevert`] if it would fail then, does not prove, or does not pay in its
    /// proof with no public signer; [`SdkError::Rpc`] if the sequencer fails.
    pub async fn prove_at(
        &self,
        client: &SequencerClient,
        wallet: &Wallet,
        plan: &PrivatePlan,
        at: Moment<'_>,
    ) -> Result<Proved, SdkError> {
        if !plan.signers.is_empty() || !matches!(plan.fee, PrivateFee::InProof { .. }) {
            return Err(SdkError::WouldRevert(
                "a public signer's nonce cannot wait; only a plan that pays in its proof can"
                    .to_owned(),
            ));
        }
        let spends = self.spends(plan);
        let made = self.make(client, wallet, plan, None, Some(at)).await?;
        Ok(Proved {
            tag: PROVED_TAG,
            plan: plan.clone(),
            tx: made.tx,
            spends,
            paths: made.paths,
            cycles: made.cycles,
        })
    }

    /// Whether `proved` would do now what it was proved to do. Nothing is sent, and the node is asked
    /// for public state only, not about the bidder's notes.
    ///
    /// # Errors
    /// [`SdkError::MissingState`] if a note it spends is no longer the account's latest;
    /// [`SdkError::WouldRevert`] if it would fail now, or do something else than was proved;
    /// [`SdkError::Rpc`] if the sequencer fails.
    pub async fn check_proved(
        &self,
        client: &SequencerClient,
        wallet: &Wallet,
        proved: &Proved,
    ) -> Result<(), SdkError> {
        if self.spends(&proved.plan) != proved.spends {
            return Err(SdkError::MissingState(
                "a note this proof spends was spent since; prove again".to_owned(),
            ));
        }
        let plan = &proved.plan;
        let now = self
            .prepare(client, wallet, plan, None, (None, Some(&proved.paths)))
            .await?;
        let output = execute_unproven(
            now.input,
            &now.simulation,
            &now.catalog,
            presenter(plan),
            promotion(plan),
            no_publication,
        )
        .map_err(would_revert)?;
        if output.execution.boundary != proved.tx.message().execution.boundary {
            return Err(SdkError::WouldRevert(
                "the chain would now move another amount than the proof fixed".to_owned(),
            ));
        }
        Ok(())
    }

    /// Checks `proved` ([`Prover::check_proved`]), sends it, waits for its block and takes in the
    /// notes it left.
    ///
    /// # Errors
    /// As [`Prover::check_proved`], with nothing sent and nothing paid: it can be tried again
    /// later. After that as [`Prover::send`].
    pub async fn send_proved(
        &mut self,
        client: &SequencerClient,
        wallet: &Wallet,
        proved: &Proved,
    ) -> Result<PrivateSent, SdkError> {
        self.check_proved(client, wallet, proved).await?;
        let made = super::Made {
            tx: proved.tx.clone(),
            paths: proved.paths.clone(),
            cycles: proved.cycles,
        };
        self.submit(client, &proved.plan, made).await
    }
}

#[cfg(test)]
mod tests {
    use clock_core::ClockAccountData;
    use lee::{AccountId, Actor};
    use oracle_core::OracleState;

    use super::{Moment, Proved};
    use crate::{Deployment, HostKind};

    fn at(byte: u8) -> Actor {
        Actor::new(AccountId::new([byte; 32]), AccountId::new([0xEE; 32]))
    }

    fn deployment() -> Deployment {
        let id = AccountId::new([7; 32]);
        Deployment {
            engine: id,
            config: at(1),
            admin: id,
            salt: 1,
            host: at(2),
            host_kind: HostKind::Mock,
            token: id,
            stable_def: id,
            oracle: at(3),
            clock: at(4),
            accounting: at(5),
            protocol_def: id,
            ref_oracle: None,
            ref_oracle_evidence: None,
        }
    }

    fn clock(timestamp: u64) -> Vec<u8> {
        let data = ClockAccountData {
            block_id: 9,
            timestamp,
        };
        data.to_bytes()
    }

    fn price(timestamp_ms: u64) -> Vec<u8> {
        let state = OracleState {
            price_ray: 5,
            timestamp_ms,
            ..OracleState::new(at(6))
        };
        borsh::to_vec(&state).expect("encodes")
    }

    /// The clock and the price are taken to be at the moment, never before what they are.
    #[test]
    fn a_moment_moves_the_clock_and_the_price_forward_only() {
        let d = deployment();
        for (now_ms, then) in [(900, 900), (100, 500)] {
            let moment = Moment { d: &d, now_ms };
            let of = |actor, state: &[u8]| moment.of(actor, state).expect("reads");
            assert_eq!(of(d.clock, &clock(500)), clock(then));
            assert_eq!(of(d.oracle, &price(500)), price(then));
        }
    }

    /// Nothing else is touched, nor an oracle whose state is not the reference oracle's.
    #[test]
    fn a_moment_leaves_every_other_state_as_it_is() {
        let d = deployment();
        let moment = Moment { d: &d, now_ms: 900 };
        for (actor, state) in [
            (d.config, clock(500)),
            (d.host, price(500)),
            (d.oracle, vec![1, 2, 3]),
        ] {
            assert_eq!(moment.of(actor, &state).expect("reads"), state);
        }
        assert!(moment.of(d.clock, &[1, 2]).is_err());
    }

    #[test]
    fn other_bytes_are_not_a_saved_transaction() {
        for bytes in [Vec::new(), clock(1), vec![0; 4096]] {
            assert!(Proved::decode(&bytes).is_err());
        }
    }
}
