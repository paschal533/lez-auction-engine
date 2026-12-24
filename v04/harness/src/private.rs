//! Privacy-preserving transactions on the in-process [`Chain`]: witnesses for private accounts,
//! the decryption of a proof's notes, and the calls that wrap a proven output as a transaction and
//! settle it with `V03State::transition_from_privacy_preserving_transaction`.
//!
//! Proving goes through `lee::execute_and_prove_with_stats` as LEZ's own state tests do. Under
//! `RISC0_DEV_MODE=1` the circuit and the guests really execute, but the proof is a dev-mode
//! receipt: nothing here makes or verifies a real proof.
//!
//! The harness also charges a declared public fee the way the sequencer's first two settlement
//! phases do ([`Chain::send_charged`]), and a privacy-preserving transaction's declared fee by the
//! first ([`Chain::apply_private_charged`]); see `docs/spikes/S11.md` for what that leaves out.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use borsh::BorshSerialize;
use lee::{
    Account, AccountId, Actor, ActorState, Authority, Balance, ExecutionCharge, FeeDeclaration,
    PrivacyPreservingTransaction, ProvingInput, PublicAccountEvidence, PublicExecutionContext,
    PublicTransaction, RootCall, SharedSecretKey, TransactionEntry, ValidatedStateDiff,
    error::LeeError,
    is_fee_authorized, native_token,
    privacy_preserving_transaction::{Message, WitnessSet, circuit::Proof},
    public_transaction,
    signature::Signer,
    test_utils::TestPrivateKeys,
};
use lee_core::{
    Commitment, DUMMY_COMMITMENT_HASH, EncryptionScheme, MembershipProof, MessageWitness,
    NullifierWitness, PrivacyPreservingCircuitOutput, PrivateAccountKind, PrivateWitness,
    RegularKey, WitnessKind, account::Nonce, program::PdaSeed,
};

use crate::{Chain, Key, signer_marks};

/// Panics unless `RISC0_DEV_MODE` is on. Every proving helper and test here is written for
/// dev-mode receipts; without the variable risc0 makes real proofs, which take minutes each and
/// more memory than a hosted runner has, so a run without it must stop at once and say why.
///
/// # Panics
/// If `RISC0_DEV_MODE` is unset or not one of `1`, `true`, `yes` (risc0's own reading).
pub fn require_dev_mode() {
    let on = std::env::var("RISC0_DEV_MODE")
        .is_ok_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    assert!(
        on,
        "these tests prove in dev mode only: run them with RISC0_DEV_MODE=1"
    );
}

/// [`require_dev_mode`], unless `HARNESS_REAL_PROOFS=1` says that real proofs are wanted: for the
/// `real_` tests, which are ignored and run one at a time.
///
/// # Panics
/// As [`require_dev_mode`].
pub fn require_dev_mode_unless_asked() {
    if std::env::var("HARNESS_REAL_PROOFS").is_ok_and(|asked| asked == "1") {
        return;
    }
    require_dev_mode();
}

/// The fee program's seed for its inbox account: a copy of LEZ v0.4.1's `FEE_INBOX_SEED`
/// (`lez/programs/fee/core/src/lib.rs` line 16, used by `compute_fee_inbox_account_id` at lines
/// 84-86), which no crate this workspace depends on exports. Re-check it on a LEZ bump.
const FEE_INBOX_SEED: [u8; 32] = *b"/LEZ/v0.3/FeeSeed/Inbox/0000000/";

/// The fee inbox: the public account whose native balance receives every fee, a private
/// transaction's in-proof fee included (`system_accounts::fee_inbox_account_id`).
#[must_use]
pub fn fee_inbox() -> AccountId {
    AccountId::for_public_pda(
        &lez_programs::fee_account_id(),
        &PdaSeed::new(FEE_INBOX_SEED),
    )
}

/// A root sync call of `message` at `to`.
///
/// # Panics
/// If `message` does not encode.
pub fn root(to: Actor, message: &impl BorshSerialize) -> TransactionEntry<MessageWitness> {
    TransactionEntry::Sync(RootCall {
        to,
        message: borsh::to_vec(message).expect("the root message encodes"),
    })
}

/// A `ProvingInput` with its root and nothing else: no public actors, witnesses, claims or fee.
#[must_use]
pub fn proving_input(root: TransactionEntry<MessageWitness>) -> ProvingInput {
    ProvingInput {
        claims: Vec::new(),
        root,
        public_context: PublicExecutionContext::default(),
        private_witnesses: Vec::new(),
        dummy_inputs: Vec::new(),
        ciphertext_padding: None,
        recoveries: Vec::new(),
        private_promotions: BTreeSet::new(),
        fee: None,
    }
}

/// The witness of `keys`' regular private account, holding its authorization key: at the root
/// the account's actor of each of `signer_programs` holds a grant over itself. `pre` is the
/// account and its membership proof, `None` for an account with no commitment yet.
#[must_use]
pub fn regular_witness(
    keys: &TestPrivateKeys,
    signer_programs: impl IntoIterator<Item = AccountId>,
    pre: Option<(Account, MembershipProof)>,
) -> PrivateWitness {
    PrivateWitness {
        vpk: keys.vpk(),
        random_seed: [0; 32],
        kind: WitnessKind::Regular(RegularKey::Authorized(keys.ask)),
        nullifier: nullifier_witness(pre),
        address_openings: BTreeSet::new(),
        signer_programs: signer_programs.into_iter().collect(),
    }
}

/// The witness of the private PDA of `binding` (program, seed) held by `keys`. It can receive a
/// message carrying the seed from the program, but holds no authorization at the root. `pre` as
/// for [`regular_witness`].
#[must_use]
pub fn pda_witness(
    keys: &TestPrivateKeys,
    binding: (AccountId, PdaSeed),
    pre: Option<(Account, MembershipProof)>,
) -> PrivateWitness {
    PrivateWitness {
        vpk: keys.vpk(),
        random_seed: [0; 32],
        kind: WitnessKind::Pda {
            nsk: keys.nsk(),
            binding,
        },
        nullifier: nullifier_witness(pre),
        address_openings: BTreeSet::new(),
        signer_programs: BTreeSet::new(),
    }
}

fn nullifier_witness(pre: Option<(Account, MembershipProof)>) -> NullifierWitness {
    match pre {
        None => NullifierWitness::Init {
            commitment_root: DUMMY_COMMITMENT_HASH,
        },
        Some((account, membership_proof)) => NullifierWitness::Update {
            account,
            membership_proof,
        },
    }
}

/// Every private post-state in `output` that `keys` can decrypt, with its commitment.
#[must_use]
pub fn decrypt_all(
    output: &PrivacyPreservingCircuitOutput,
    keys: &TestPrivateKeys,
) -> Vec<(PrivateAccountKind, Account, Commitment)> {
    let commitments = output.execution.commitments();
    output
        .execution
        .private_actions
        .iter()
        .filter_map(|action| {
            let note = &action.encrypted_post_state;
            let ssk = SharedSecretKey::decapsulate(&note.epk, &keys.d, &keys.z)?;
            commitments.iter().find_map(|commitment| {
                EncryptionScheme::decrypt(&note.ciphertext, &ssk, commitment)
                    .map(|(kind, account)| (kind, account, *commitment))
            })
        })
        .collect()
}

impl Chain {
    /// The current nonce of a public account.
    #[must_use]
    pub fn nonce(&self, account: AccountId) -> Nonce {
        self.state.get_account_by_id(account).nonce
    }

    /// The native balance of a public account; 0 for an account that does not exist.
    ///
    /// # Panics
    /// If the account's native state is not a balance.
    #[must_use]
    pub fn native_balance(&self, account: AccountId) -> Balance {
        self.state
            .get_account_by_id(account)
            .data
            .native_balance()
            .expect("a native balance decodes")
    }

    /// The current states of those of `actors` that have one, as a simulation takes them.
    #[must_use]
    pub fn actor_states(&self, actors: &[Actor]) -> HashMap<Actor, ActorState> {
        actors
            .iter()
            .filter_map(|actor| {
                self.state
                    .get_account_by_id_ref(actor.account_id)?
                    .data
                    .actor_states
                    .get(&actor.program_account_id)
                    .map(|state| (*actor, state.clone()))
            })
            .collect()
    }

    /// The membership proof of the commitment of `account` at `account_id`, if it is in state.
    #[must_use]
    pub fn membership(&self, account_id: AccountId, account: &Account) -> Option<MembershipProof> {
        self.state
            .get_proof_for_commitment(&Commitment::new(&account_id, account))
    }

    /// Wraps a proven output as a transaction carrying `evidence` and signed by `signers` at
    /// their accounts' current nonces.
    ///
    /// # Errors
    /// `LeeError::InvalidInput` unless the signing accounts are exactly the accounts the proof
    /// was made for (`public_context.authorized_accounts`): settlement would refuse it anyway.
    pub fn private_tx(
        &self,
        output: PrivacyPreservingCircuitOutput,
        proof: Proof,
        signers: &[&Key],
        evidence: &[PublicAccountEvidence],
    ) -> Result<PrivacyPreservingTransaction, LeeError> {
        let (nonces, signers) = self.signing(signers);
        let signing_accounts: BTreeSet<AccountId> = nonces.keys().copied().collect();
        if signing_accounts != output.public_context.authorized_accounts {
            return Err(LeeError::InvalidInput(format!(
                "the signers {signing_accounts:?} are not the accounts the proof authorizes {:?}",
                output.public_context.authorized_accounts
            )));
        }
        let message = Message {
            admission_evidence: evidence.to_vec(),
            ..Message::from_circuit_output(nonces, output)
        };
        let witness = WitnessSet::sign(&message, proof, &self.zone(), &signers);
        Ok(PrivacyPreservingTransaction::new(message, witness))
    }

    /// The signing accounts' current nonces and their signers at those nonces.
    pub(crate) fn signing(&self, keys: &[&Key]) -> (BTreeMap<AccountId, Nonce>, Vec<Signer>) {
        keys.iter()
            .map(|key| {
                let account = key.account();
                let nonce = self.nonce(account);
                ((account, nonce), key.signer(nonce))
            })
            .unzip()
    }

    /// Settles `tx` in the next block at the chain's current time. The block advances whether or
    /// not settlement accepts `tx`, as it does for an applied [`Chain::send`].
    ///
    /// # Errors
    /// Whatever settlement refuses: a spent nullifier, an unknown root, a public part that runs
    /// differently from the proof's prediction, a bad signature.
    ///
    /// # Panics
    /// If the block id overflows.
    pub fn apply_private(&mut self, tx: &PrivacyPreservingTransaction) -> Result<(), LeeError> {
        let result =
            self.state
                .transition_from_privacy_preserving_transaction(tx, self.block, self.now_ms);
        self.block = self.block.checked_add(1).expect("block id overflow");
        result
    }

    /// The block the next transaction lands in.
    #[must_use]
    pub const fn block(&self) -> u64 {
        self.block
    }

    /// Signs and applies, in the next block, a public transaction whose fee `fee.payer`
    /// declares, charged as the sequencer charges it in its first two phases
    /// (`lez/chain_state/src/apply.rs`, `settle_charged_transaction`): `reserve` moves from the
    /// payer's native balance into the [`fee_inbox`] by a fee-settlement invocation (no
    /// signature, no nonce), then the transaction runs metered under `fee.gas_limit`. The third
    /// phase, which settles the base fee and refunds the unspent reserve, is not run, so the whole
    /// reserve stays in the inbox. The reserve is the caller's: the harness has no fee market.
    ///
    /// Returns the metered charge; a reverted action keeps the reserve and only advances the
    /// signers' nonces, with the reason in `ExecutionCharge::revert`. As with [`Chain::send`], a
    /// transaction refused before it is built (here: a payer that does not sign) leaves the block
    /// where it is; any other outcome advances it.
    ///
    /// # Errors
    /// `LeeError::InvalidInput` if the payer does not sign; the reserve's refusal (the payer
    /// cannot afford it), which applies nothing; or the transaction's refusal before execution
    /// (a bad signature), after the reserve was taken.
    ///
    /// # Panics
    /// If the reserve message does not encode or the block id overflows.
    pub fn send_charged(
        &mut self,
        root: Actor,
        actors: &[Actor],
        signers: &[&Key],
        fee: FeeDeclaration,
        reserve: Balance,
        msg: &impl BorshSerialize,
    ) -> Result<ExecutionCharge, LeeError> {
        let (nonces, signing) = self.signing(signers);
        let message = public_transaction::Message::try_new_with_fees(
            root,
            signer_marks(actors, signers),
            nonces,
            msg,
            fee,
        )?;
        if !is_fee_authorized(&message) {
            return Err(LeeError::InvalidInput(format!(
                "the fee payer {} does not sign",
                fee.payer
            )));
        }
        let witness = public_transaction::WitnessSet::sign(&message, &self.zone(), &signing);
        let tx = PublicTransaction::new(message, witness);

        let reserved = self.reserve_fee(fee.payer, reserve);
        let charged = reserved.and_then(|()| {
            let (charge, action) = ValidatedStateDiff::from_public_transaction_metered(
                &tx,
                &self.state,
                self.block,
                self.now_ms,
                fee.gas_limit,
            );
            action
                .and_then(|diff| self.state.apply_state_diff(diff))
                .map(|_| charge)
        });
        self.block = self.block.checked_add(1).expect("block id overflow");
        charged
    }

    /// Settles, in the next block, a privacy-preserving transaction whose fee a public signer
    /// declares (`tx.message().fee`), charged as [`Chain::send_charged`] charges a public one:
    /// `reserve` moves from the payer's native balance into the [`fee_inbox`] first, then the
    /// transaction settles as [`Chain::apply_private`] settles it, unmetered. As there, the third
    /// phase (base fee, tip, refund of the unspent reserve) is not run.
    ///
    /// # Errors
    /// `LeeError::InvalidInput` if the transaction declares no fee or its payer does not sign,
    /// which applies nothing and leaves the block where it is; the reserve's refusal (the payer
    /// cannot afford it); or settlement's refusal, after the reserve was taken.
    ///
    /// # Panics
    /// If the reserve message does not encode or the block id overflows.
    pub fn apply_private_charged(
        &mut self,
        tx: &PrivacyPreservingTransaction,
        reserve: Balance,
    ) -> Result<(), LeeError> {
        let message = tx.message();
        let Some(fee) = message.fee else {
            return Err(LeeError::InvalidInput(
                "the transaction declares no fee".to_owned(),
            ));
        };
        if !message.nonces.contains_key(&fee.payer) {
            return Err(LeeError::InvalidInput(format!(
                "the fee payer {} does not sign",
                fee.payer
            )));
        }
        let settled = self.reserve_fee(fee.payer, reserve).and_then(|()| {
            self.state
                .transition_from_privacy_preserving_transaction(tx, self.block, self.now_ms)
        });
        self.block = self.block.checked_add(1).expect("block id overflow");
        settled
    }

    /// The sequencer's first settlement phase: `reserve` from `payer`'s native balance into the
    /// [`fee_inbox`] by a fee-settlement invocation (no signature, no nonce).
    fn reserve_fee(&mut self, payer: AccountId, reserve: Balance) -> Result<(), LeeError> {
        let from = Actor::native_balance(payer);
        let inbox = Actor::native_balance(fee_inbox());
        let transfer = borsh::to_vec(&native_token::Message::Transfer {
            to: inbox.account_id,
            amount: reserve,
        })
        .expect("a native transfer encodes");
        let diff = ValidatedStateDiff::from_fee_settlement_invocation(
            from,
            &transfer,
            [(from, Authority::Signer), (inbox, Authority::None)],
            &HashSet::from([payer]),
            &self.state,
            self.block,
            self.now_ms,
        )?;
        self.state.apply_state_diff(diff)?;
        Ok(())
    }
}
