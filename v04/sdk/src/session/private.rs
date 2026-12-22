//! The live half of the private bid ([`crate::private`]) for the examples: the bidder's secret key
//! set, the notes its proofs leave, the fee inbox, and proving, pricing, signing, sending and
//! confirming a [`PrivatePlan`] on a standalone sequencer. The plan is taken as it is (root,
//! message, public actors, signer marks, private accounts and their openings, presentations,
//! promotions, evidence and fee). The driver adds only what a plan leaves to the prover: for a
//! declared fee, its gas limit and `max_fee`; for an in-proof fee, `refund_to: None` and a tip of
//! 0; a fresh random seed in each private witness; and the signers' nonces and zone signature.
//!
//! Our token's private holdings: not valid against the engine on upstream's token until Plan 16
//! step 7 (see [`crate::private`]).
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
//! block's ceiling with the SDK's gas margin, and the caller plans again with that amount. A plan
//! whose fee a public signer declares names a gas limit of `PRIVATE_VERIFY_GAS` plus the fitted
//! public cycles and a `max_fee` priced like a public send; settlement refunds the payer what is
//! not used, in the same transaction.
//!
//! Secrets: [`PrivateSecrets`] spend and read the key set's accounts, [`Notes`] hold their latest
//! states. Neither prints anything in `Debug`, and the errors this module writes name no private
//! account; errors from LEZ and the sequencer are passed through as they come, so a caller that
//! logs errors must treat them as possibly naming one.
//!
//! A transaction that reverts after paying in its proof settles to the proof's fee fallback: the
//! payer's note is spent and its state less the fee written. [`Prover::send`] takes that note in
//! (it is checked to be in state first), so a retry spends the live note; if it cannot, the error
//! is [`SdkError::MissingState`], not [`SdkError::Reverted`], since the notes are then stale.

mod notes;
mod tx;

use std::time::Duration;

use common::{HashType, transaction::LeeTransaction};
use lee::{
    AccountId, Actor, Authority, FeeDeclaration, MessageBody, ProvingInput, PublicExecutionContext,
    PublicationMode, RootCall, SenderPresentation, SharedSecretKey, Simulation, TransactionEntry,
    error::LeeError,
    execute_and_prove, execute_unproven,
    privacy_preserving_transaction::circuit::{Dependency, ProgramCatalog, ProgramKind, Proof},
    signature::PublicAccountSecret,
    simulate_privacy_preserving_transaction,
};
use lee_core::{
    AuthorizationSecretKey, FeeTransfer, MembershipProof, NullifierPublicKey, NullifierSecretKey,
    PrivacyPreservingCircuitOutput,
    encryption::{EphemeralPublicKey, ViewingPublicKey},
    native_token::NATIVE_TOKEN_PROGRAM_ID,
    program::{PdaSeed, SystemProgramName},
};
use sequencer_service_rpc::{FeeStateQuote, RpcClient as _, SequencerClient};
use wallet::program_facades::program_loader::ProgramLoader;

pub use notes::Notes;

use super::{confirm_depth, inclusion_timeout};
use crate::{
    SdkError, confirm, fit_gas,
    live::{Wallet, max_fee},
    private::{PrivateFee, PrivateKeys, PrivatePlan},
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

/// Proves and sends the plans of one key set, and keeps the notes its proofs leave.
#[derive(Debug, Clone)]
pub struct Prover {
    secrets: PrivateSecrets,
    notes: Notes,
}

/// A plan turned into the circuit's input.
struct Prepared {
    input: ProvingInput,
    simulation: Simulation,
    catalog: ProgramCatalog,
    addresses: Vec<AccountId>,
}

impl Prover {
    #[must_use]
    pub fn new(secrets: PrivateSecrets) -> Self {
        Self {
            secrets,
            notes: Notes::default(),
        }
    }

    /// The public halves of the key set.
    #[must_use]
    pub fn keys(&self) -> PrivateKeys {
        self.secrets.keys()
    }

    /// The notes the key set's settled proofs left.
    #[must_use]
    pub const fn notes(&self) -> &Notes {
        &self.notes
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
        if !matches!(plan.fee, PrivateFee::InProof { .. }) {
            return Err(SdkError::WouldRevert(
                "the plan does not pay in its proof".to_owned(),
            ));
        }
        let prepared = self.prepare(client, wallet, plan, Some(0)).await?;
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
    /// a note the key set cannot read, or a revert whose fee fallback cannot be taken in.
    pub async fn send(
        &mut self,
        client: &SequencerClient,
        wallet: &Wallet,
        plan: &PrivatePlan,
        signer: Option<&PublicAccountSecret>,
    ) -> Result<PrivateSent, SdkError> {
        // Read before anything is sent, so a bad setting cannot lose a sent hash.
        let timeout = inclusion_timeout().map_err(|err| SdkError::Rpc(err.to_string()))?;
        let depth = confirm_depth().map_err(|err| SdkError::Rpc(err.to_string()))?;
        let prepared = self.prepare(client, wallet, plan, None).await?;
        let cycles = cycles(plan, &prepared)?;
        let quote = quote(client).await?;
        let signing = signing(client, wallet, plan, signer).await?;
        let zone = zone(wallet).await?;
        let Prepared {
            input,
            simulation,
            catalog,
            addresses,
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
        let tx = assemble(plan, &signing, output.clone(), declared, proof, &zone);
        let proven_fee = tx.message().execution.proven_fee.is_some();
        let inbox_credits = inbox_credits(&tx)?;
        let hash = client
            .send_transaction(LeeTransaction::PrivacyPreserving(tx))
            .await
            .map_err(|err| SdkError::Rpc(format!("sendTransaction: {err}")))?
            .0;
        let block = match settled(hash, confirm(client, hash, POLL, timeout, depth).await)? {
            Settled::Landed(block) => block,
            Settled::Reverted(reason) => {
                return Err(self.reverted(client, &output, &addresses, reason).await);
            }
        };
        self.notes.record(&output, &self.secrets, &addresses)?;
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

    /// The error of a transaction proving `output` that was included and reverted for `reason`.
    /// Paying in its proof, it settled to its fee fallback (LEZ v0.4.1 `apply.rs`
    /// `settle_private_transaction`; the wallet follows it the same way, `key_chain.rs`
    /// `sync_reverted_via_nullifier`): the fallback's note is checked to be in state and taken in.
    async fn reverted(
        &mut self,
        client: &SequencerClient,
        output: &PrivacyPreservingCircuitOutput,
        addresses: &[AccountId],
        reason: String,
    ) -> SdkError {
        let Some(fallback) = output
            .execution
            .proven_fee
            .as_ref()
            .and_then(|fee| fee.fallback.as_ref())
        else {
            // No fallback (a declared fee): a revert spends none of the key set's notes.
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
                "reverted ({reason}) and its fee fallback's note is not in state: the key set's notes are stale"
            ));
        }
        match self.notes.record_fallback(
            &output.execution.private_actions,
            fallback,
            &self.secrets,
            addresses,
        ) {
            Ok(()) => SdkError::Reverted(format!(
                "{reason} (settled to its fee fallback; the payer's note less the fee is taken in)"
            )),
            Err(err) => SdkError::MissingState(format!(
                "reverted ({reason}) to a fee fallback whose note is not taken in ({err}): the key set's notes are stale"
            )),
        }
    }

    /// The circuit's input for `plan`: its programs from the chain, the current public state of
    /// its public actors, and a witness of each private account with the membership proof of its
    /// latest note. `in_proof` replaces the amount of an in-proof fee (to measure it).
    async fn prepare(
        &self,
        client: &SequencerClient,
        wallet: &Wallet,
        plan: &PrivatePlan,
        in_proof: Option<u128>,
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
                states.insert(*actor, state.clone());
            }
        }
        let simulation = Simulation {
            public_actor_states: states,
            admitted_accounts: plan
                .admitted
                .as_ref()
                .map(|admitted| admitted.iter().copied().collect()),
        };
        let addresses: Vec<AccountId> = plan.private.iter().map(notes::address).collect();
        let commitments = self.notes.commitments(&addresses);
        let (paths, _, root) = client
            .get_proofs_and_root(commitments.clone(), Vec::new())
            .await
            .map_err(|err| SdkError::Rpc(format!("getProofsAndRoot: {err}")))?;
        let proofs: Vec<(lee_core::Commitment, MembershipProof)> = commitments
            .into_iter()
            .zip(paths)
            .filter_map(|(commitment, path)| path.map(|path| (commitment, path)))
            .collect();
        let witnesses = plan
            .private
            .iter()
            .map(|account| notes::witness(account, &self.secrets, &self.notes, &proofs, root))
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
            claims: Vec::new(),
            root: TransactionEntry::Sync(RootCall {
                to: plan.root,
                message: plan.message.clone(),
            }),
            public_context: PublicExecutionContext::new(marks, plan.signers.iter().copied()),
            private_witnesses: witnesses,
            dummy_inputs: Vec::new(),
            ciphertext_padding: None,
            recoveries: Vec::new(),
            private_promotions: std::collections::BTreeSet::new(),
            fee,
        };
        Ok(Prepared {
            input,
            simulation,
            catalog,
            addresses,
        })
    }
}

/// The programs `plan` runs, loaded from the chain; the native token is the protocol's own.
async fn catalog(wallet: &Wallet, plan: &PrivatePlan) -> Result<ProgramCatalog, SdkError> {
    let mut wanted: std::collections::BTreeSet<AccountId> = plan
        .public
        .iter()
        .chain([&plan.root])
        .map(|actor| actor.program_account_id)
        .collect();
    wanted.extend(plan.private.iter().filter_map(|account| match account {
        crate::private::PrivateAccount::Holding { binding, .. } => Some(binding.0),
        crate::private::PrivateAccount::Regular { .. } => None,
    }));
    wanted.remove(&NATIVE_TOKEN_PROGRAM_ID);
    let mut catalog = ProgramCatalog::default();
    for id in wanted {
        let program = ProgramLoader(wallet)
            .program(id)
            .await
            .map_err(|err| SdkError::Rpc(format!("loading program {id}: {err}")))?
            .ok_or_else(|| SdkError::MissingState(format!("no program deployed at {id}")))?;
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
