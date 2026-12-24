//! The live half of the private bid ([`crate::private`]) for the examples: the bidder's secret key
//! sets, the notes their proofs leave, the payments waiting for them, the fee inbox, and proving,
//! pricing, signing, sending and confirming a [`PrivatePlan`] on a standalone sequencer. The plan
//! is taken as it is (entry, public actors, signer marks, private accounts with their roles and
//! openings, presentations, promotions, bindings, evidence and fee). The driver adds only what a
//! plan leaves to the prover: for a declared fee, its gas limit and `max_fee`; for an in-proof fee,
//! `refund_to: None` and a tip of 0; a fresh random seed in each private witness and binding; the
//! position and path of a claimed message; the wallet's padding (`padding`); and the signers'
//! nonces and zone signature.
//!
//! Proofs: `lee::execute_and_prove` over a catalog of the programs the plan touches, loaded from
//! the chain (the deployed guests, so a private holding's binding names the deployed token
//! program), against the sequencer's current public state. Under `RISC0_DEV_MODE=1` the circuit and
//! the guests execute and the proof is a dev-mode receipt, which a sequencer accepts only when it
//! runs in dev mode as well (LEZ v0.4.1 `Proof::is_valid_for`); otherwise the proof is real.
//!
//! Fees (LEZ v0.4.1 `lez/chain_state/src/classify.rs` and `apply.rs`): a plan paying in its proof
//! credits the fee inbox exactly once and declares nothing; the credit must cover
//! `(PRIVATE_VERIFY_GAS + public cycles) * base_fee_exec + charged bytes * base_fee_stor` at the
//! including block, and its surplus, with no refund target and no recovery binding of the payer,
//! is kept as tip: [`Prover::price_in_proof`] measures the plan unproven and prices it at the next
//! block's ceiling with the SDK's gas margin, and the caller plans again with that amount. The
//! amount is fixed before the proof is made, so base fees that rise while a slow proof is made can
//! leave it too low: the sequencer then refuses it unsent and nothing has moved. A transaction can
//! also be proved for a moment to come and sent then ([`Prover::prove_at`], [`Proved`]). A plan
//! whose fee a public signer declares names a gas limit of `PRIVATE_VERIFY_GAS` plus the fitted
//! public cycles and a `max_fee` priced like a public send; settlement refunds the payer what is
//! not used, in the same transaction.
//!
//! Claims: a sequencer serves the publication log but not the nullifier set, so which payments were
//! already claimed is known here only for this process's own claims ([`Prover::unclaimed`]).
//!
//! Secrets: [`PrivateSecrets`] spend and read a key set's account, [`Notes`] hold their latest
//! states. Neither prints anything in `Debug`, and the errors this module writes name no private
//! account; errors from LEZ and the sequencer are passed through as they come, so a caller that
//! logs errors must treat them as possibly naming one.
//!
//! A transaction that reverts after paying in its proof settles to the proof's fee fallback: the
//! payer's note is spent and its state less the fee written. [`Prover::send`] takes that note in
//! (it is checked to be in state first), so a retry spends the live note; if it cannot, the error
//! is [`SdkError::MissingState`], not [`SdkError::Reverted`], since the notes are then stale.

mod notes;
mod padding;
mod proved;
mod tx;

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use borsh::{BorshDeserialize, BorshSerialize};
use common::{HashType, transaction::LeeTransaction};
use lee::{
    AccountId, Actor, Authority, FeeDeclaration, MessageBody, PrivacyPreservingTransaction,
    ProvingInput, PublicExecutionContext, Publication, PublicationMode, RecipientEncryption,
    RootCall, SenderPresentation, SharedSecretKey, Simulation, TransactionEntry,
    error::LeeError,
    execute_and_prove, execute_unproven,
    privacy_preserving_transaction::circuit::{Dependency, ProgramCatalog, ProgramKind, Proof},
    signature::PublicAccountSecret,
    simulate_privacy_preserving_transaction,
};
use lee_core::{
    AuthorizationSecretKey, Commitment, CommitmentSetDigest, EphemeralSecretKey, FeeTransfer,
    MembershipProof, MessageWitness, NullifierPublicKey, NullifierSecretKey, PrivateAccountKind,
    ProvenExecution, Recipient,
    encryption::{EphemeralPublicKey, ViewingPublicKey},
    native_token::NATIVE_TOKEN_PROGRAM_ID,
    program::{PdaSeed, SystemProgramName},
};
use sequencer_service_rpc::{FeeStateQuote, RpcClient as _, SequencerClient};
use wallet::CIPHERTEXT_PAD_SIZE;
use wallet::program_facades::program_loader::ProgramLoader;

pub use notes::Notes;
pub use proved::{Moment, Proved};

use super::{confirm_depth, inclusion_timeout};
use crate::{
    SdkError, confirm, fit_gas,
    live::{Wallet, max_fee},
    private::{Entry, PrivateFee, PrivateKeys, PrivatePlan, Role},
};
use tx::{assemble, charged_bytes, inbox_credits, signing, zone};

/// The fixed execution gas a privacy-preserving transaction's proof verification costs: LEZ
/// v0.4.1 `fee_core::market::PRIVATE_VERIFY_GAS`. A declared gas limit must reach it.
pub const PRIVATE_VERIFY_GAS: u64 = 409_764;
/// LEZ v0.4.1 `fee_core::FEE_NAME` and the fee program's inbox seed (`FEE_INBOX_SEED`).
const FEE_NAME: SystemProgramName = SystemProgramName::new(b"fee");
const FEE_INBOX_SEED: [u8; 32] = *b"/LEZ/v0.3/FeeSeed/Inbox/0000000/";
/// How often a sent transaction is looked for. How long until it must be in a block is
/// [`inclusion_timeout`]; how deep that block must be is [`confirm_depth`].
pub const POLL: Duration = Duration::from_secs(1);

/// The fee inbox an in-proof fee crosses into: LEZ v0.4.1
/// `system_accounts::fee_inbox_account_id()`, derived as LEZ derives it (the fee program's
/// public PDA of its inbox seed).
#[must_use]
pub fn fee_inbox() -> AccountId {
    let fee_program = AccountId::from_system_program_name(&FEE_NAME);
    AccountId::for_public_pda(&fee_program, &PdaSeed::new(FEE_INBOX_SEED))
}

/// The secrets of a private key set: its authorization key (the nullifier key derives from it)
/// and the two halves of its viewing key. `Debug` prints nothing.
#[derive(Clone)]
pub struct PrivateSecrets {
    ask: AuthorizationSecretKey,
    d: [u8; 32],
    z: [u8; 32],
}

impl std::fmt::Debug for PrivateSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PrivateSecrets { .. }")
    }
}

impl PrivateSecrets {
    /// The key set of authorization key `ask` and viewing key halves `d`, `z`.
    #[must_use]
    pub const fn new(ask: AuthorizationSecretKey, d: [u8; 32], z: [u8; 32]) -> Self {
        Self { ask, d, z }
    }

    /// The public halves the SDK's plans take.
    #[must_use]
    pub fn keys(&self) -> PrivateKeys {
        PrivateKeys {
            npk: NullifierPublicKey::from(&self.nsk()),
            vpk: ViewingPublicKey::from_seed(&self.d, &self.z),
        }
    }

    const fn ask(&self) -> AuthorizationSecretKey {
        self.ask
    }

    fn nsk(&self) -> NullifierSecretKey {
        (&self.ask).into()
    }

    fn decapsulate(&self, epk: &EphemeralPublicKey) -> Option<SharedSecretKey> {
        SharedSecretKey::decapsulate(epk, &self.d, &self.z)
    }
}

/// The fee figures of a settled transaction's receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeeFigures {
    /// Charged execution gas, the proof's verification included.
    pub gas_exec: u64,
    pub gas_stor: u64,
    pub fee_base: u128,
    /// For an in-proof fee, also the surplus kept rather than refunded.
    pub tip: u128,
    pub refund: u128,
}

/// A privacy-preserving transaction that is in a block, and how it paid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateSent {
    pub hash: [u8; 32],
    pub block: u64,
    /// The public cycles the simulation measured.
    pub cycles: u64,
    /// The declared fee, if a public signer pays.
    pub declared: Option<FeeDeclaration>,
    /// Whether the proof pays a fee, and the native credits it carries into the fee inbox.
    pub proven_fee: bool,
    pub inbox_credits: Vec<u128>,
    /// The receipt's fee figures, `None` if the sequencer returned no receipt or reading it
    /// failed. The transaction landed either way.
    pub charged: Option<FeeFigures>,
}

/// A payment published in the clear for a private account, by its position in the publication log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub position: u64,
    pub body: MessageBody,
}

/// Proves and sends the plans of some key sets, and keeps the notes their proofs leave.
#[derive(Clone)]
pub struct Prover {
    secrets: BTreeMap<AccountId, PrivateSecrets>,
    notes: Notes,
    /// The positions of the payments this prover claimed.
    claimed: BTreeSet<u64>,
}

impl std::fmt::Debug for Prover {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Prover")
            .field("key_sets", &self.secrets.len())
            .field("notes", &self.notes)
            .finish_non_exhaustive()
    }
}

/// A plan turned into the circuit's input.
struct Prepared {
    input: ProvingInput,
    simulation: Simulation,
    catalog: ProgramCatalog,
    paths: Paths,
}

/// Where the notes a plan spends and the payments it claims are in the state, under one root. The
/// chain keeps its roots, so they stay good.
#[derive(Clone, BorshSerialize, BorshDeserialize)]
struct Paths {
    notes: Vec<(Commitment, MembershipProof)>,
    /// Each payment's position in the publication log, in the plan's order.
    payments: Vec<(u64, MembershipProof)>,
    root: CommitmentSetDigest,
}

/// A transaction with its proof.
struct Made {
    tx: PrivacyPreservingTransaction,
    paths: Paths,
    /// The public cycles the simulation measured.
    cycles: u64,
}

impl Prover {
    #[must_use]
    pub fn new(key_sets: impl IntoIterator<Item = PrivateSecrets>) -> Self {
        Self {
            secrets: key_sets
                .into_iter()
                .map(|secrets| (secrets.keys().account(), secrets))
                .collect(),
            notes: Notes::default(),
            claimed: BTreeSet::new(),
        }
    }

    /// The notes the key sets' settled proofs left.
    #[must_use]
    pub const fn notes(&self) -> &Notes {
        &self.notes
    }

    /// The payments published in the clear for `address` that this prover has not claimed, oldest
    /// first.
    ///
    /// # Errors
    /// [`SdkError::Rpc`] if the sequencer fails.
    pub async fn unclaimed(
        &self,
        client: &SequencerClient,
        address: AccountId,
    ) -> Result<Vec<Waiting>, SdkError> {
        const PAGE: u32 = 256;
        let mut found = Vec::new();
        let mut from = 0;
        loop {
            let page = client
                .get_publications(from, PAGE)
                .await
                .map_err(|err| SdkError::Rpc(format!("getPublications: {err}")))?;
            let Some((last, _)) = page.publications.last() else {
                return Ok(found);
            };
            from = last.saturating_add(1);
            found.extend(
                page.publications.into_iter().filter_map(
                    |(position, publication)| match publication {
                        Publication::Clear(body)
                            if body.to.account_id == address
                                && !self.claimed.contains(&position) =>
                        {
                            Some(Waiting { position, body })
                        }
                        Publication::Clear(_) | Publication::Sealed(_) => None,
                    },
                ),
            );
        }
    }

    /// The key set of the private account `account`.
    fn secrets(&self, account: AccountId) -> Result<&PrivateSecrets, SdkError> {
        self.secrets.get(&account).ok_or_else(|| {
            SdkError::MissingState("a private account no key set given holds".to_owned())
        })
    }

    /// The accounts `plan` witnesses, with their key sets.
    fn holders(&self, plan: &PrivatePlan) -> Result<Vec<(AccountId, &PrivateSecrets)>, SdkError> {
        plan.private
            .iter()
            .map(|part| Ok((part.account, self.secrets(part.account)?)))
            .collect()
    }

    /// The amount an in-proof fee of `plan` should carry: the plan measured unproven (paying 0)
    /// and priced at the next block's ceiling, its public cycles fitted with the SDK's margin.
    /// `signer` signs where the plan names a public signer.
    ///
    /// # Errors
    /// [`SdkError::WouldRevert`] if the plan would fail, or does not pay in its proof;
    /// [`SdkError::Rpc`] if the sequencer fails; as [`fit_gas`].
    pub async fn price_in_proof(
        &self,
        client: &SequencerClient,
        wallet: &Wallet,
        plan: &PrivatePlan,
        signer: Option<&PublicAccountSecret>,
    ) -> Result<u128, SdkError> {
        self.price(client, wallet, plan, signer, None).await
    }

    async fn price(
        &self,
        client: &SequencerClient,
        wallet: &Wallet,
        plan: &PrivatePlan,
        signer: Option<&PublicAccountSecret>,
        at: Option<Moment<'_>>,
    ) -> Result<u128, SdkError> {
        if !matches!(plan.fee, PrivateFee::InProof { .. }) {
            return Err(SdkError::WouldRevert(
                "the plan does not pay in its proof".to_owned(),
            ));
        }
        let prepared = self
            .prepare(client, wallet, plan, Some(0), (at, None))
            .await?;
        let cycles = cycles(plan, &prepared)?;
        let output = execute_unproven(
            prepared.input,
            &prepared.simulation,
            &prepared.catalog,
            presenter(plan),
            promotion(plan),
            no_publication,
        )
        .map_err(would_revert)?;
        let signing = signing(client, wallet, plan, signer).await?;
        let zone = zone(wallet).await?;
        let tx = assemble(
            plan,
            &signing,
            output,
            None,
            Proof::from_inner(Vec::new()),
            &zone,
        );
        let quote = quote(client).await?;
        let gas = PRIVATE_VERIFY_GAS.saturating_add(fit_gas(cycles)?);
        Ok(max_fee(gas, charged_bytes(tx)?, &quote))
    }

    /// Proves `plan`, signs it with `signer` where it names a public signer, sends it and waits
    /// for its block, then takes in the notes it left. A declared fee is priced here (gas limit
    /// and `max_fee`); an in-proof fee carries the amount the plan names.
    ///
    /// Once the transaction is in a block and its notes are taken in, the result is `Ok`: a
    /// receipt that cannot be read leaves [`PrivateSent::charged`] `None`.
    ///
    /// # Errors
    /// [`SdkError::WouldRevert`] if it would fail or does not prove; [`SdkError::Reverted`] if it
    /// was included and reverted (only a fee fallback's note is taken in, see the module doc);
    /// [`SdkError::Rpc`] if the sequencer fails or refuses it before it is sent, or the send call
    /// itself fails (the sequencer may or may not have the transaction then; the notes are
    /// untouched);
    /// [`SdkError::Unconfirmed`], with its hash, if it was sent and whether it is in a block is not
    /// known (it may still land: confirm it, do not send it again); [`SdkError::MissingState`] for
    /// a note the key sets cannot read, or a revert whose fee fallback cannot be taken in.
    pub async fn send(
        &mut self,
        client: &SequencerClient,
        wallet: &Wallet,
        plan: &PrivatePlan,
        signer: Option<&PublicAccountSecret>,
    ) -> Result<PrivateSent, SdkError> {
        let made = self.make(client, wallet, plan, signer, None).await?;
        self.submit(client, plan, made).await
    }

    /// Proves `plan` on the public state as it is, or as it will be at `at`, and signs it.
    async fn make(
        &self,
        client: &SequencerClient,
        wallet: &Wallet,
        plan: &PrivatePlan,
        signer: Option<&PublicAccountSecret>,
        at: Option<Moment<'_>>,
    ) -> Result<Made, SdkError> {
        // Read before the proof is made, so a bad setting cannot waste it.
        settings()?;
        let prepared = self.prepare(client, wallet, plan, None, (at, None)).await?;
        let cycles = cycles(plan, &prepared)?;
        let quote = quote(client).await?;
        let signing = signing(client, wallet, plan, signer).await?;
        let zone = zone(wallet).await?;
        let Prepared {
            input,
            simulation,
            catalog,
            paths,
        } = prepared;
        let (output, proof) = execute_and_prove(
            input,
            &simulation,
            &catalog,
            presenter(plan),
            promotion(plan),
            no_publication,
        )
        .map_err(would_revert)?;
        let declared = match plan.fee {
            PrivateFee::InProof { .. } => None,
            PrivateFee::Declared { payer } => {
                let gas_limit = PRIVATE_VERIFY_GAS.saturating_add(fit_gas(cycles)?);
                let sized = assemble(
                    plan,
                    &signing,
                    output.clone(),
                    Some(FeeDeclaration::new(payer, gas_limit, 0, 0)),
                    proof.clone(),
                    &zone,
                );
                let ceiling = max_fee(gas_limit, charged_bytes(sized)?, &quote);
                Some(FeeDeclaration::new(payer, gas_limit, 0, ceiling))
            }
        };
        Ok(Made {
            tx: assemble(plan, &signing, output, declared, proof, &zone),
            paths,
            cycles,
        })
    }

    /// Sends the transaction `made` of `plan`, waits for its block and takes in the notes it left.
    async fn submit(
        &mut self,
        client: &SequencerClient,
        plan: &PrivatePlan,
        made: Made,
    ) -> Result<PrivateSent, SdkError> {
        // Read before anything is sent, so a bad setting cannot lose a sent hash.
        let (timeout, depth) = settings()?;
        let Made { tx, paths, cycles } = made;
        let declared = tx.message().fee;
        let execution = tx.message().execution.clone();
        let proven_fee = execution.proven_fee.is_some();
        let inbox_credits = inbox_credits(&tx)?;
        let hash = client
            .send_transaction(LeeTransaction::PrivacyPreserving(tx))
            .await
            .map_err(|err| SdkError::Rpc(format!("sendTransaction: {err}")))?
            .0;
        let block = match settled(hash, confirm(client, hash, POLL, timeout, depth).await)? {
            Settled::Landed(block) => block,
            Settled::Reverted(reason) => {
                return Err(self.reverted(client, &execution, plan, reason).await);
            }
        };
        self.claimed
            .extend(paths.payments.iter().map(|(position, _)| *position));
        let mut notes = self.notes.clone();
        notes.record(&execution, &self.holders(plan)?)?;
        self.notes = notes;
        let fetched = client
            .get_transaction_receipt(HashType(hash))
            .await
            .map_err(|err| SdkError::Rpc(format!("getTransactionReceipt: {err}")))
            .map(|receipt| {
                receipt.map(|receipt| FeeFigures {
                    gas_exec: receipt.fee.gas_exec,
                    gas_stor: receipt.fee.gas_stor,
                    fee_base: receipt.fee.fee_base,
                    tip: receipt.fee.tip,
                    refund: receipt.fee.refund,
                })
            });
        let charged = figures_if_fetched(fetched);
        Ok(PrivateSent {
            hash,
            block,
            cycles,
            declared,
            proven_fee,
            inbox_credits,
            charged,
        })
    }

    /// The error of a transaction proving `execution` that was included and reverted for `reason`.
    /// Paying in its proof, it settled to its fee fallback (LEZ v0.4.1 `apply.rs`
    /// `settle_private_transaction`; the wallet follows it the same way, `key_chain.rs`
    /// `sync_reverted_via_nullifier`): the fallback's note is checked to be in state and taken in.
    async fn reverted(
        &mut self,
        client: &SequencerClient,
        execution: &ProvenExecution,
        plan: &PrivatePlan,
        reason: String,
    ) -> SdkError {
        let Some(fallback) = execution
            .proven_fee
            .as_ref()
            .and_then(|fee| fee.fallback.as_ref())
        else {
            // No fallback (a declared fee): a revert spends none of the key sets' notes.
            return SdkError::Reverted(reason);
        };
        let in_state = match client
            .get_proofs_and_root(vec![fallback.commitment], Vec::new())
            .await
        {
            Ok((paths, _, _)) => paths.first().is_some_and(Option::is_some),
            Err(err) => return SdkError::Rpc(format!("getProofsAndRoot: {err}")),
        };
        if !in_state {
            return SdkError::MissingState(format!(
                "reverted ({reason}) and its fee fallback's note is not in state: the notes are stale"
            ));
        }
        let mut notes = self.notes.clone();
        let taken = self.holders(plan).and_then(|holders| {
            notes.record_fallback(&execution.private_actions, fallback, &holders)
        });
        match taken {
            Ok(()) => {
                self.notes = notes;
                SdkError::Reverted(format!(
                    "{reason} (settled to its fee fallback; the payer's note less the fee is taken in)"
                ))
            }
            Err(err) => SdkError::MissingState(format!(
                "reverted ({reason}) to a fee fallback whose note is not taken in ({err}): the notes are stale"
            )),
        }
    }

    /// The circuit's input for `plan`: its programs from the chain, the current public state of
    /// its public actors, and a witness of each private account with the membership proof of its
    /// latest note. `in_proof` replaces the amount of an in-proof fee (to measure it), and `at` the
    /// clock and the price ([`Moment`]). Paths already known are not asked for again: a node that is
    /// asked for the paths of two notes learns that one owner holds both.
    async fn prepare(
        &self,
        client: &SequencerClient,
        wallet: &Wallet,
        plan: &PrivatePlan,
        in_proof: Option<u128>,
        (at, known): (Option<Moment<'_>>, Option<&Paths>),
    ) -> Result<Prepared, SdkError> {
        let catalog = catalog(wallet, plan).await?;
        let mut states = std::collections::HashMap::new();
        for actor in &plan.public {
            let account = client
                .get_account(actor.account_id)
                .await
                .map_err(|err| SdkError::Rpc(format!("getAccount: {err}")))?;
            if let Some(state) = account
                .as_ref()
                .and_then(|account| account.data.actor_states.get(&actor.program_account_id))
            {
                let state = match at {
                    Some(at) => at.of(*actor, state.as_ref())?.into(),
                    None => state.clone(),
                };
                states.insert(*actor, state);
            }
        }
        let simulation = Simulation {
            public_actor_states: states,
            admitted_accounts: plan
                .admitted
                .as_ref()
                .map(|admitted| admitted.iter().copied().collect()),
        };
        let paths = match known {
            Some(paths) => paths.clone(),
            None => self.paths(client, plan).await?,
        };
        let root = paths.root;
        let mut received = received(plan, &paths)?.into_iter();
        let entry = entry(plan, &mut received)?;
        let witnesses = self
            .holders(plan)?
            .into_iter()
            .zip(&plan.private)
            .map(|((_, secrets), part)| {
                notes::witness(part, secrets, &self.notes, &paths.notes, root)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let marks = plan.public.iter().map(|actor| {
            let authority = if plan.signer_marks.contains(actor) {
                Authority::Signer
            } else {
                Authority::None
            };
            (*actor, authority)
        });
        let fee = match plan.fee {
            PrivateFee::InProof {
                payer,
                recipient,
                amount,
            } => Some(FeeTransfer {
                payer,
                recipient,
                amount: in_proof.unwrap_or(amount),
                refund_to: None,
                tip: 0,
            }),
            PrivateFee::Declared { .. } => None,
        };
        let input = ProvingInput {
            claims: received.collect(),
            root: entry,
            public_context: PublicExecutionContext {
                private_signers: plan.private_signers.iter().copied().collect(),
                ..PublicExecutionContext::new(marks, plan.signers.iter().copied())
            },
            private_witnesses: witnesses,
            dummy_inputs: dummy_inputs(plan, root),
            ciphertext_padding: Some(CIPHERTEXT_PAD_SIZE),
            recoveries: recoveries(plan),
            private_promotions: BTreeSet::new(),
            fee,
        };
        Ok(Prepared {
            input,
            simulation,
            catalog,
            paths,
        })
    }

    /// The [`Paths`] of `plan` now.
    async fn paths(&self, client: &SequencerClient, plan: &PrivatePlan) -> Result<Paths, SdkError> {
        let mut positions: Vec<u64> = Vec::new();
        for body in claimed(plan) {
            let found = self
                .unclaimed(client, body.to.account_id)
                .await?
                .into_iter()
                .find(|waiting| waiting.body == *body && !positions.contains(&waiting.position))
                .ok_or_else(|| {
                    SdkError::MissingState("no such payment waits to be claimed".to_owned())
                })?;
            positions.push(found.position);
        }
        let commitments = self.spends(plan);
        let (notes, payments, root) = client
            .get_proofs_and_root(commitments.clone(), positions.clone())
            .await
            .map_err(|err| SdkError::Rpc(format!("getProofsAndRoot: {err}")))?;
        let payments: Vec<(u64, MembershipProof)> = positions
            .iter()
            .zip(payments)
            .filter_map(|(position, path)| path.map(|path| (*position, path)))
            .collect();
        if payments.len() != positions.len() {
            return Err(SdkError::MissingState(
                "a published payment has no path yet".to_owned(),
            ));
        }
        Ok(Paths {
            notes: commitments
                .into_iter()
                .zip(notes)
                .filter_map(|(commitment, path)| path.map(|path| (commitment, path)))
                .collect(),
            payments,
            root,
        })
    }

    /// The latest notes of `plan`'s private accounts, which it spends.
    fn spends(&self, plan: &PrivatePlan) -> Vec<Commitment> {
        let accounts: Vec<AccountId> = plan.private.iter().map(|part| part.account).collect();
        self.notes.commitments(&accounts)
    }
}

/// How long a sent transaction may take to be in a block, and how deep that block must be.
fn settings() -> Result<(Duration, u64), SdkError> {
    Ok((
        inclusion_timeout().map_err(|err| SdkError::Rpc(err.to_string()))?,
        confirm_depth().map_err(|err| SdkError::Rpc(err.to_string()))?,
    ))
}

/// The payments `plan` claims, its entry's first.
fn claimed(plan: &PrivatePlan) -> impl Iterator<Item = &MessageBody> {
    let entered = match &plan.entry {
        Entry::Call { .. } => None,
        Entry::Claim(body) => Some(body),
    };
    entered.into_iter().chain(&plan.also_claimed)
}

/// The witness of each payment `plan` claims.
fn received(plan: &PrivatePlan, paths: &Paths) -> Result<Vec<MessageWitness>, SdkError> {
    if claimed(plan).count() != paths.payments.len() {
        return Err(SdkError::MissingState(
            "the paths kept are not this plan's".to_owned(),
        ));
    }
    Ok(claimed(plan)
        .zip(&paths.payments)
        .map(|(body, (_, path))| MessageWitness {
            body: body.clone(),
            rho: None,
            membership_proof: path.clone(),
            filler: padding::dummy_output(),
        })
        .collect())
}

/// How `plan` starts. A claim takes the first of the payments `received`.
fn entry(
    plan: &PrivatePlan,
    received: &mut impl Iterator<Item = MessageWitness>,
) -> Result<TransactionEntry<MessageWitness>, SdkError> {
    match &plan.entry {
        Entry::Call { to, message } => Ok(TransactionEntry::Sync(RootCall {
            to: *to,
            message: message.clone(),
        })),
        Entry::Claim(_) => received.next().map(TransactionEntry::Async).ok_or_else(|| {
            SdkError::MissingState("no such payment waits to be claimed".to_owned())
        }),
    }
}

/// The dummies that pad `plan`: a claimed payment takes a private action like an account does.
fn dummy_inputs(plan: &PrivatePlan, root: CommitmentSetDigest) -> Vec<lee_core::DummyInput> {
    let claims = claimed(plan).count();
    padding::dummies(plan.private.len().saturating_add(claims), root)
}

/// What binds `plan`'s aliases, each note under a fresh key.
fn recoveries(plan: &PrivatePlan) -> Vec<RecipientEncryption> {
    plan.bound
        .iter()
        .map(|binding| RecipientEncryption {
            recipient: Recipient {
                npk: binding.keys.npk,
                vpk: binding.keys.vpk.clone(),
                kind: PrivateAccountKind::Regular,
                opening: Some(binding.opening),
            },
            esk: EphemeralSecretKey(padding::random()),
        })
        .collect()
}

/// The programs `plan` runs, loaded from the chain; the native token is the protocol's own. One the
/// loader does not find is left out, as [`crate::live::load_programs`] does: a program that is only
/// read (the clock) needs no code, and one that runs makes the simulation fail by name.
async fn catalog(wallet: &Wallet, plan: &PrivatePlan) -> Result<ProgramCatalog, SdkError> {
    let mut wanted: BTreeSet<AccountId> = plan
        .public
        .iter()
        .chain([&plan.entry.destination()])
        .map(|actor| actor.program_account_id)
        .collect();
    wanted.extend(plan.private.iter().flat_map(|part| match &part.role {
        Role::Spends(programs) => programs.clone(),
        Role::PaysFee | Role::IsPaid => Vec::new(),
    }));
    wanted.remove(&NATIVE_TOKEN_PROGRAM_ID);
    let mut catalog = ProgramCatalog::default();
    for id in wanted {
        let loaded = ProgramLoader(wallet)
            .program(id)
            .await
            .map_err(|err| SdkError::Rpc(format!("loading program {id}: {err}")))?;
        let Some(program) = loaded else { continue };
        catalog.programs.insert(
            id,
            Dependency {
                program,
                kind: ProgramKind::Disclosed,
            },
        );
    }
    Ok(catalog)
}

/// The public cycles of `prepared`, simulated.
fn cycles(plan: &PrivatePlan, prepared: &Prepared) -> Result<u64, SdkError> {
    simulate_privacy_preserving_transaction(
        &prepared.input,
        &prepared.simulation,
        &prepared.catalog,
        presenter(plan),
        promotion(plan),
    )
    .map_err(would_revert)
}

fn presenter(plan: &PrivatePlan) -> impl FnMut(Actor) -> SenderPresentation + '_ {
    |actor| {
        plan.presented
            .iter()
            .find(|(presented, _)| *presented == actor)
            .map_or(SenderPresentation::Canonical, |(_, presentation)| {
                *presentation
            })
    }
}

fn promotion(plan: &PrivatePlan) -> impl FnMut(lee::Placement, &MessageBody) -> bool + '_ {
    |_, body| plan.promoted.contains(&body.to)
}

/// The flow publishes no async message: one would need a seal it does not choose.
fn no_publication(bodies: &[MessageBody]) -> Result<Vec<PublicationMode>, LeeError> {
    match bodies.first() {
        None => Ok(Vec::new()),
        Some(body) => Err(LeeError::InvalidInput(format!(
            "an async message to {:?} would need a seal",
            body.to
        ))),
    }
}

/// What confirming a sent transaction found.
#[derive(Debug, PartialEq, Eq)]
enum Settled {
    /// In this block, applied.
    Landed(u64),
    /// Included and reverted, for this reason.
    Reverted(String),
}

/// Reads what [`confirm`] returned for the sent transaction `hash`. Any failure other than a
/// revert leaves its outcome unknown (it may still land), so it becomes
/// [`SdkError::Unconfirmed`] carrying the hash: the caller confirms it rather than sending it
/// again.
fn settled(hash: [u8; 32], confirmed: Result<u64, SdkError>) -> Result<Settled, SdkError> {
    match confirmed {
        Ok(block) => Ok(Settled::Landed(block)),
        Err(SdkError::Reverted(reason)) => Ok(Settled::Reverted(reason)),
        Err(err) => Err(SdkError::Unconfirmed {
            hash,
            reason: err.to_string(),
        }),
    }
}

/// The fee figures of a transaction that has landed: `None` if its receipt could not be read. The
/// transaction stays landed either way, so a failed read is not an error.
fn figures_if_fetched(fetched: Result<Option<FeeFigures>, SdkError>) -> Option<FeeFigures> {
    fetched.ok().flatten()
}

fn would_revert(err: LeeError) -> SdkError {
    SdkError::WouldRevert(format!("{err:#}"))
}

async fn quote(client: &SequencerClient) -> Result<FeeStateQuote, SdkError> {
    client
        .get_fee_state()
        .await
        .map_err(|err| SdkError::Rpc(format!("getFeeState: {err}")))
}

/// The engine's error number in a revert reason, `Program error [6xxx]`, as the in-process
/// driver reads it; `None` if the reason carries none.
#[must_use]
pub fn error_code(reason: &str) -> Option<u32> {
    let (_, rest) = reason.split_once("Program error [")?;
    let (digits, _) = rest.split_once(']')?;
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::{FeeFigures, Settled, error_code, figures_if_fetched, settled};
    use crate::SdkError;

    const HASH: [u8; 32] = [0x2B; 32];

    #[test]
    fn a_transaction_in_a_block_gives_its_block() {
        assert_eq!(settled(HASH, Ok(7)), Ok(Settled::Landed(7)));
    }

    #[test]
    fn a_reverted_transaction_is_reported_as_reverted() {
        assert_eq!(
            settled(HASH, Err(SdkError::Reverted("out of gas".to_owned()))),
            Ok(Settled::Reverted("out of gas".to_owned()))
        );
    }

    #[test]
    fn a_sent_transaction_not_confirmed_carries_its_hash() {
        for failure in [
            SdkError::Rpc("transaction not included within 180s".to_owned()),
            SdkError::Rpc("getTransaction: connection refused".to_owned()),
        ] {
            let Err(SdkError::Unconfirmed { hash, reason }) = settled(HASH, Err(failure.clone()))
            else {
                panic!("not an unconfirmed send: {failure:?}");
            };
            assert_eq!(hash, HASH);
            assert!(reason.contains(&failure.to_string()), "{reason}");
        }
    }

    #[test]
    fn a_failed_receipt_fetch_leaves_a_landed_send_without_figures() {
        let figures = FeeFigures {
            gas_exec: 1,
            gas_stor: 2,
            fee_base: 3,
            tip: 4,
            refund: 5,
        };
        assert_eq!(figures_if_fetched(Ok(Some(figures))), Some(figures));
        assert_eq!(figures_if_fetched(Ok(None)), None);
        assert_eq!(
            figures_if_fetched(Err(SdkError::Rpc("getTransactionReceipt".to_owned()))),
            None
        );
    }

    #[test]
    fn the_fee_inbox_is_the_one_lez_derives() {
        assert_eq!(super::fee_inbox(), harness::private::fee_inbox());
    }

    #[test]
    fn a_revert_reason_gives_the_engines_error_number() {
        assert_eq!(
            error_code("execution failed: Program error [6031]: bid below the price"),
            Some(6031)
        );
    }

    #[test]
    fn a_revert_reason_without_a_number_gives_none() {
        assert_eq!(error_code("out of gas"), None);
        assert_eq!(error_code("Program error [abc]"), None);
        assert_eq!(error_code("Program error [6031"), None);
    }
}
