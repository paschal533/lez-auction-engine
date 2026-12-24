//! Private accounts on the in-process [`Chain`], for tokens held on the private account itself, as
//! upstream's token holds them (ADR-089): key sets, the latest state of each account, and proving
//! and settling a [`Call`] over them.
//!
//! A [`Call`] is one privacy-preserving transaction before it is proved. It can name a private
//! account by an alias, promote an async credit into the proof, introduce recovery bindings, claim
//! a published message, and pay its fee inside the proof or by a public signer's declaration.
//!
//! Proofs are dev-mode receipts: the circuit and the guests execute and settlement really runs, no
//! real proof is made or verified. Only `HARNESS_REAL_PROOFS=1` allows real ones
//! ([`crate::private::require_dev_mode_unless_asked`]).

use std::collections::{BTreeMap, BTreeSet};

use borsh::BorshSerialize;
use lee::{
    Account, AccountId, Actor, Authority, Balance, FeeDeclaration, MessageBody,
    PrivacyPreservingTransaction, ProvingInput, PublicAccountEvidence, PublicExecutionContext,
    Publication, RecipientEncryption, RootCall, SenderPresentation, SharedSecretKey, Simulation,
    TransactionEntry,
    error::LeeError,
    execute_and_prove_with_stats,
    privacy_preserving_transaction::{Message, WitnessSet},
    test_utils::{TestPrivateKeys, no_seal},
};
use lee_core::{
    AuthorizationSecretKey, Commitment, DUMMY_COMMITMENT_HASH, DummyInput, DummyOutput,
    EncryptedNote, EncryptionScheme, EphemeralSecretKey, FeeTransfer, MessageWitness, Nullifier,
    NullifierWitness, PrivacyPreservingCircuitOutput, PrivateAccountKind, PrivateWitness,
    Recipient, RegularKey, WitnessKind, encryption::Ciphertext,
};
use upstream_token_core::{TokenHolding, TokenState};

use crate::{Chain, Key, private::decrypt_all};

/// The key set `tag` picks.
#[must_use]
pub fn key_set(tag: u8) -> TestPrivateKeys {
    TestPrivateKeys {
        ask: AuthorizationSecretKey([tag; 32]),
        d: [tag.wrapping_add(1); 32],
        z: [tag.wrapping_add(2); 32],
    }
}

/// What [`PrivateWallet::settle`] says of a transaction that was included, failed, and paid its fee.
pub const REVERTED: &str = "reverted: only the fee inside the proof was paid";

/// What a private account does in a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Authorises its own actors at the root, as a signature does a public account's.
    Spends,
    /// Pays the transaction's in-proof fee and authorises nothing else.
    PaysFee,
    /// Is only paid: its nullifier key is there, its authorization key is not.
    IsPaid,
}

/// A private account taking part in a [`Call`], under the aliases `openings` open.
#[derive(Debug, Clone)]
pub struct Part {
    pub account: AccountId,
    pub role: Role,
    /// The programs whose actors a [`Role::Spends`] part authorises; `None`: every program of the
    /// call.
    pub programs: Option<Vec<AccountId>>,
    pub openings: Vec<[u8; 32]>,
}

/// Who pays a [`Call`]'s fee.
#[derive(Debug, Clone, Copy)]
pub enum Fee {
    /// Nobody: a setup transaction, as every harness `send` is.
    Exempt,
    /// The private `payer`, `amount` into `inbox` inside the proof.
    InProof {
        payer: AccountId,
        inbox: AccountId,
        amount: Balance,
    },
    /// The public signer `payer` declares it and is charged `reserve` before settlement.
    Declared {
        payer: AccountId,
        gas_limit: u64,
        reserve: Balance,
    },
}

/// One privacy-preserving transaction before it is proved.
#[derive(Debug, Clone)]
pub struct Call {
    pub root: TransactionEntry<MessageBody>,
    /// The position in the publication log of the message an `Async` root claims.
    pub claimed: Option<u64>,
    /// Further published clear messages received by their recipients before the root runs.
    pub also_claimed: Vec<Waiting>,
    pub public: Vec<Actor>,
    /// The public actors marked `Signer`.
    pub signer_marks: Vec<Actor>,
    pub private: Vec<Part>,
    /// Private actors, as presented, whose authority a public root holds: their accounts must be
    /// [`Role::Spends`] parts that open the presented address.
    pub private_signers: Vec<Actor>,
    /// How private senders present themselves; every other actor is canonical.
    pub presented: Vec<(Actor, SenderPresentation)>,
    /// Async messages to these actors run inside the proof instead of being published.
    pub promoted: Vec<Actor>,
    /// Aliases this transaction binds, so that a public transaction can pay them later: the
    /// account and the alias's factor.
    pub bound: Vec<(AccountId, [u8; 32])>,
    /// The public accounts the simulation admits; `None`: any.
    pub admitted: Option<Vec<AccountId>>,
    pub evidence: Vec<PublicAccountEvidence>,
    /// Pads notes and private actions as LEZ's wallet does ([`Call::padded`]).
    pub padded: bool,
    pub fee: Fee,
}

/// LEZ v0.4.1's wallet pads every note to this many bytes (`CIPHERTEXT_PAD_SIZE`) and every
/// transaction to this many private actions (`PADDED_PRIVATE_ACTIONS`).
const PADDED_NOTE: usize = 512;
const PADDED_ACTIONS: usize = 7;

/// A padded dummy's output, distinct for each `tag`.
fn dummy_output(tag: u8) -> DummyOutput {
    let (_, epk) = SharedSecretKey::encapsulate(&key_set(tag).vpk());
    DummyOutput {
        commitment_seed: [tag; 32],
        note: EncryptedNote {
            ciphertext: Ciphertext::from_inner(vec![tag; PADDED_NOTE]),
            epk,
        },
    }
}

impl Call {
    /// `message` to `root`, with nothing else.
    ///
    /// # Panics
    /// If the message does not encode.
    #[must_use]
    pub fn new(root: Actor, message: &impl BorshSerialize) -> Self {
        Self::from_entry(TransactionEntry::Sync(RootCall {
            to: root,
            message: borsh::to_vec(message).expect("the root message encodes"),
        }))
    }

    /// A call from its `root`, with nothing else.
    #[must_use]
    pub const fn from_entry(root: TransactionEntry<MessageBody>) -> Self {
        Self {
            root,
            claimed: None,
            also_claimed: Vec::new(),
            public: Vec::new(),
            signer_marks: Vec::new(),
            private: Vec::new(),
            private_signers: Vec::new(),
            presented: Vec::new(),
            promoted: Vec::new(),
            bound: Vec::new(),
            admitted: None,
            evidence: Vec::new(),
            padded: false,
            fee: Fee::Exempt,
        }
    }

    /// The published clear message `waiting`, received by its recipient.
    #[must_use]
    pub fn claim(waiting: &Waiting) -> Self {
        Self {
            claimed: Some(waiting.position),
            ..Self::from_entry(TransactionEntry::Async(waiting.body.clone()))
        }
    }

    /// Also receives the published clear message `waiting`, before the root.
    #[must_use]
    pub fn also_claim(mut self, waiting: &Waiting) -> Self {
        self.also_claimed.push(waiting.clone());
        self
    }

    #[must_use]
    pub fn public(mut self, actors: impl IntoIterator<Item = Actor>) -> Self {
        self.public.extend(actors);
        self
    }

    /// Declares `actor` and marks it `Signer`.
    #[must_use]
    pub fn signed(mut self, actor: Actor) -> Self {
        self.public.push(actor);
        self.signer_marks.push(actor);
        self
    }

    #[must_use]
    pub fn private(mut self, account: AccountId, role: Role) -> Self {
        self.private.push(Part {
            account,
            role,
            programs: None,
            openings: Vec::new(),
        });
        self
    }

    /// `account` is paid under the alias `opening` opens.
    #[must_use]
    pub fn paid_at_alias(mut self, account: AccountId, opening: [u8; 32]) -> Self {
        self.private.push(Part {
            account,
            role: Role::IsPaid,
            programs: None,
            openings: vec![opening],
        });
        self
    }

    #[must_use]
    pub fn blinded(mut self, actor: Actor, factor: [u8; 32]) -> Self {
        self.presented
            .push((actor, SenderPresentation::Blinded(factor)));
        self
    }

    #[must_use]
    pub fn promote(mut self, actor: Actor) -> Self {
        self.promoted.push(actor);
        self
    }

    #[must_use]
    pub fn bind(mut self, account: AccountId, factor: [u8; 32]) -> Self {
        self.bound.push((account, factor));
        self
    }

    /// Pads it as LEZ's wallet pads its own transactions, and the SDK's live prover the bid's.
    #[must_use]
    pub const fn padded(mut self) -> Self {
        self.padded = true;
        self
    }

    #[must_use]
    pub const fn fee(mut self, fee: Fee) -> Self {
        self.fee = fee;
        self
    }
}

/// A clear message in the publication log, waiting for the private account it names.
#[derive(Debug, Clone)]
pub struct Waiting {
    pub position: u64,
    pub body: MessageBody,
}

impl Chain {
    /// Every clear message in the publication log, oldest first. Claimed ones stay in it: only
    /// the nullifier set knows, and it does not say which.
    #[must_use]
    pub fn waiting(&self) -> Vec<Waiting> {
        self.state
            .publications_from(0)
            .filter_map(|(position, publication)| match publication {
                Publication::Clear(body) => Some(Waiting { position, body }),
                Publication::Sealed(_) => None,
            })
            .collect()
    }

    /// The clear messages published for `address` ([`Chain::waiting`]).
    #[must_use]
    pub fn waiting_for(&self, address: AccountId) -> Vec<Waiting> {
        self.waiting()
            .into_iter()
            .filter(|waiting| waiting.body.to.account_id == address)
            .collect()
    }

    /// Whether `address` has a recovery binding, which a public payment to it needs.
    #[must_use]
    pub fn is_bound(&self, address: AccountId) -> bool {
        self.state.recovery_binding(address).is_some()
    }

    /// The recipient the binding of `address` names, as `keys` read it from the chain alone.
    #[must_use]
    pub fn recover(&self, address: AccountId, keys: &TestPrivateKeys) -> Option<Recipient> {
        let note = self.state.recovery_binding(address)?;
        Recipient::recover(address, note, &keys.d, &keys.z)
    }
}

/// Key sets and the latest state of their regular private accounts.
#[derive(Default)]
pub struct PrivateWallet {
    keys: BTreeMap<AccountId, TestPrivateKeys>,
    latest: BTreeMap<AccountId, Account>,
    /// Makes each proof's ephemeral keys fresh.
    proofs: u64,
}

impl PrivateWallet {
    /// Adds a key set; returns its regular private account.
    pub fn add(&mut self, keys: TestPrivateKeys) -> AccountId {
        let account = keys.account_id();
        self.keys.insert(account, keys);
        account
    }

    /// The key set of `account`.
    ///
    /// # Panics
    /// If the wallet does not hold it.
    #[must_use]
    pub fn keys(&self, account: AccountId) -> &TestPrivateKeys {
        self.keys.get(&account).expect("a key set of this wallet")
    }

    /// The latest state of `account`, `None` before it has one.
    #[must_use]
    pub fn account(&self, account: AccountId) -> Option<&Account> {
        self.latest.get(&account)
    }

    /// What `account` holds under `token`.
    ///
    /// # Panics
    /// If its token state is a definition.
    #[must_use]
    pub fn holding(&self, account: AccountId, token: AccountId) -> Option<TokenHolding> {
        let state = self.latest.get(&account)?.data.actor_states.get(&token)?;
        match TokenState::decode(state.as_ref())? {
            TokenState::Holding(holding) => Some(holding),
            TokenState::Definition(_) => panic!("a private definition"),
        }
    }

    /// `account`'s private native balance.
    ///
    /// # Panics
    /// If its native state is not a balance.
    #[must_use]
    pub fn native(&self, account: AccountId) -> Balance {
        self.latest.get(&account).map_or(0, |account| {
            account.data.native_balance().expect("a native balance")
        })
    }

    /// The clear messages published for `account` under its alias `opening` that it has not
    /// received yet, oldest first: only its nullifier key tells.
    #[must_use]
    pub fn unclaimed(&self, chain: &Chain, account: AccountId, opening: &[u8; 32]) -> Vec<Waiting> {
        let nsk = self.keys(account).nsk();
        chain
            .waiting_for(account.blinded(opening))
            .into_iter()
            .filter(|waiting| {
                let commitment = Commitment::for_message(&waiting.body);
                let nullifier = Nullifier::for_message(&nsk, &commitment, waiting.position);
                !chain.state.is_spent(&nullifier)
            })
            .collect()
    }

    fn witness(
        &self,
        chain: &Chain,
        part: &Part,
        programs: &BTreeSet<AccountId>,
        seed: [u8; 32],
    ) -> PrivateWitness {
        let keys = self.keys(part.account);
        let kind = match part.role {
            Role::Spends => RegularKey::Authorized(keys.ask),
            Role::PaysFee => RegularKey::FeeOnly(keys.ask),
            Role::IsPaid => RegularKey::Nullifying(keys.nsk()),
        };
        let nullifier = match self.latest.get(&part.account) {
            None => NullifierWitness::Init {
                commitment_root: DUMMY_COMMITMENT_HASH,
            },
            Some(account) => NullifierWitness::Update {
                account: account.clone(),
                membership_proof: chain
                    .membership(part.account, account)
                    .expect("the wallet's latest state is on chain"),
            },
        };
        PrivateWitness {
            vpk: keys.vpk(),
            random_seed: seed,
            kind: WitnessKind::Regular(kind),
            nullifier,
            address_openings: part.openings.iter().copied().collect(),
            signer_programs: match (&part.programs, part.role) {
                (Some(programs), Role::Spends) => programs.iter().copied().collect(),
                (None, Role::Spends) => programs.clone(),
                (_, Role::PaysFee | Role::IsPaid) => BTreeSet::new(),
            },
        }
    }

    /// The fee payer's note in `output`'s fee fallback: its state before the transaction, less the
    /// fee.
    fn fallback_note(
        &self,
        call: &Call,
        output: &PrivacyPreservingCircuitOutput,
    ) -> Option<(AccountId, Account)> {
        let Fee::InProof { payer, .. } = call.fee else {
            return None;
        };
        let fallback = output.execution.proven_fee.as_ref()?.fallback.as_ref()?;
        let action = fallback.action(&output.execution.private_actions)?;
        let keys = self.keys(payer);
        let secret =
            SharedSecretKey::decapsulate(&action.encrypted_post_state.epk, &keys.d, &keys.z)?;
        let (_, account) = EncryptionScheme::decrypt_fee_fallback(
            &action.encrypted_post_state.ciphertext,
            &secret,
            &action.commitment,
        )?;
        Some((payer, account))
    }

    /// Proves `call` (dev mode) against the chain and signs it with `signers`, without sending it.
    ///
    /// # Errors
    /// The refusal while proving, a guest's panic among them.
    ///
    /// # Panics
    /// If the call names an account the wallet does not hold.
    pub fn prove(
        &mut self,
        chain: &Chain,
        call: &Call,
        signers: &[&Key],
    ) -> Result<Proof, LeeError> {
        crate::private::require_dev_mode_unless_asked();
        self.proofs = self.proofs.checked_add(1).expect("few proofs");
        let mut seed = [0_u8; 32];
        seed[..8].copy_from_slice(&self.proofs.to_le_bytes());

        let programs: BTreeSet<AccountId> = call
            .public
            .iter()
            .chain(&call.private_signers)
            .map(|actor| actor.program_account_id)
            .chain([call.root.destination().program_account_id])
            .collect();
        let marks = call.public.iter().map(|actor| {
            let authority = if call.signer_marks.contains(actor) {
                Authority::Signer
            } else {
                Authority::None
            };
            (*actor, authority)
        });
        let received = |body: &MessageBody, position: u64, tag: u8| MessageWitness {
            body: body.clone(),
            rho: None,
            membership_proof: chain
                .state
                .get_proof_for_position(position)
                .expect("a published message has a path"),
            filler: if call.padded {
                dummy_output(tag)
            } else {
                DummyOutput::default()
            },
        };
        let claims: Vec<MessageWitness> = (0xD1_u8..)
            .zip(&call.also_claimed)
            .map(|(tag, waiting)| received(&waiting.body, waiting.position, tag))
            .collect();
        let root = match (&call.root, call.claimed) {
            (TransactionEntry::Sync(call), _) => TransactionEntry::Sync(call.clone()),
            (TransactionEntry::Async(body), Some(position)) => {
                TransactionEntry::Async(received(body, position, 0xD0))
            }
            (TransactionEntry::Async(_), None) => panic!("a claim names its position"),
        };
        let recoveries = call
            .bound
            .iter()
            .map(|(account, factor)| {
                let keys = self.keys(*account);
                RecipientEncryption {
                    recipient: Recipient {
                        npk: keys.npk(),
                        vpk: keys.vpk(),
                        kind: PrivateAccountKind::Regular,
                        opening: Some(*factor),
                    },
                    esk: EphemeralSecretKey(*factor),
                }
            })
            .collect();
        let (fee, declared) = match call.fee {
            Fee::Exempt => (None, None),
            Fee::InProof {
                payer,
                inbox,
                amount,
            } => {
                let transfer = FeeTransfer {
                    payer,
                    recipient: inbox,
                    amount,
                    refund_to: None,
                    tip: 0,
                };
                (Some(transfer), None)
            }
            Fee::Declared {
                payer,
                gas_limit,
                reserve,
            } => (
                None,
                Some(FeeDeclaration::new(payer, gas_limit, 0, reserve)),
            ),
        };
        let actions = call
            .private
            .len()
            .saturating_add(usize::from(call.claimed.is_some()))
            .saturating_add(call.also_claimed.len());
        let dummies = (0_u8..)
            .take(if call.padded {
                PADDED_ACTIONS.saturating_sub(actions)
            } else {
                0
            })
            .map(|tag| DummyInput {
                nullifier_seed: *AccountId::new(seed).blinded(&[tag; 32]).value(),
                commitment_root: DUMMY_COMMITMENT_HASH,
                output: dummy_output(tag),
            })
            .collect();
        let input = ProvingInput {
            root,
            claims,
            fee,
            public_context: PublicExecutionContext {
                private_signers: call.private_signers.iter().copied().collect(),
                ..PublicExecutionContext::new(marks, signers.iter().map(|key| key.account()))
            },
            private_witnesses: call
                .private
                .iter()
                .map(|part| self.witness(chain, part, &programs, seed))
                .collect(),
            dummy_inputs: dummies,
            ciphertext_padding: call
                .padded
                .then(|| u32::try_from(PADDED_NOTE).expect("fits")),
            recoveries,
            private_promotions: BTreeSet::new(),
        };
        let simulation = Simulation {
            public_actor_states: chain.actor_states(&call.public),
            admitted_accounts: call
                .admitted
                .as_ref()
                .map(|accounts| accounts.iter().copied().collect()),
        };
        let present = |actor: Actor| {
            call.presented
                .iter()
                .find(|(presented, _)| *presented == actor)
                .map_or(SenderPresentation::Canonical, |(_, how)| *how)
        };
        let promote = |_, body: &MessageBody| call.promoted.contains(&body.to);
        let (output, proof, stats) = execute_and_prove_with_stats(
            input,
            &simulation,
            chain.catalog(),
            present,
            promote,
            no_seal,
        )?;
        let (nonces, signing) = chain.signing(signers);
        let message = Message {
            admission_evidence: call.evidence.clone(),
            fee: declared,
            ..Message::from_circuit_output(nonces, output.clone())
        };
        let witness = WitnessSet::sign(&message, proof, &chain.zone(), &signing);
        let notes = call
            .private
            .iter()
            .map(|part| {
                let account = decrypt_all(&output, self.keys(part.account))
                    .into_iter()
                    .find(|(_, account, commitment)| {
                        Commitment::new(&part.account, account) == *commitment
                    })
                    .map(|(_, account, _)| account)
                    .expect("the proof carries a note of each of its accounts");
                (part.account, account)
            })
            .collect();
        Ok(Proof {
            tx: PrivacyPreservingTransaction::new(message, witness),
            fallback: self.fallback_note(call, &output),
            notes,
            reserve: match call.fee {
                Fee::Declared { reserve, .. } => Some(reserve),
                Fee::Exempt | Fee::InProof { .. } => None,
            },
            segments: stats.segments,
            user_cycles: stats.user_cycles,
            total_cycles: stats.total_cycles,
        })
    }

    /// Settles `proof` in the next block and takes in its notes.
    ///
    /// A transaction that pays its fee inside its proof can be included and still fail: the chain
    /// then applies its fee fallback alone and `V03State` answers `Ok`. Such a transaction is an
    /// error here, and the payer's note less the fee is taken in, as a wallet must.
    ///
    /// # Errors
    /// Settlement's refusal, which leaves the notes as they were, or [`REVERTED`].
    ///
    /// # Panics
    /// If neither the proof's notes nor its fallback's are in state.
    pub fn settle(&mut self, chain: &mut Chain, proof: &Proof) -> Result<(), LeeError> {
        match proof.reserve {
            Some(reserve) => chain.apply_private_charged(&proof.tx, reserve)?,
            None => chain.apply_private(&proof.tx)?,
        }
        if proof
            .notes
            .iter()
            .all(|(id, account)| chain.membership(*id, account).is_some())
        {
            self.latest.extend(proof.notes.iter().cloned());
            return Ok(());
        }
        let (payer, account) = proof
            .fallback
            .clone()
            .filter(|(id, account)| chain.membership(*id, account).is_some())
            .expect("a settled transaction leaves its notes or its fee fallback's");
        self.latest.insert(payer, account);
        Err(LeeError::InvalidInput(REVERTED.to_owned()))
    }

    /// [`PrivateWallet::prove`], then [`PrivateWallet::settle`].
    ///
    /// # Errors
    /// The refusal while proving or at settlement.
    pub fn send(
        &mut self,
        chain: &mut Chain,
        call: &Call,
        signers: &[&Key],
    ) -> Result<Proof, LeeError> {
        let proof = self.prove(chain, call, signers)?;
        self.settle(chain, &proof)?;
        Ok(proof)
    }
}

/// A proved [`Call`] and the notes it leaves once settled.
pub struct Proof {
    pub tx: PrivacyPreservingTransaction,
    notes: Vec<(AccountId, Account)>,
    /// The fee payer's note if only its fee is paid.
    fallback: Option<(AccountId, Account)>,
    reserve: Option<Balance>,
    /// The circuit's size: segments, cycles of the guest's own code, and cycles with padding.
    pub segments: usize,
    pub user_cycles: u64,
    pub total_cycles: u64,
}

impl Proof {
    /// The transaction's bytes, what the chain sees.
    ///
    /// # Panics
    /// If the transaction does not encode.
    #[must_use]
    pub fn public_bytes(&self) -> Vec<u8> {
        borsh::to_vec(&self.tx).expect("the transaction encodes")
    }

    /// Whether the transaction names `account` anywhere.
    #[must_use]
    pub fn names(&self, account: AccountId) -> bool {
        names(&self.public_bytes(), account)
    }
}

/// Whether `account`'s 32 bytes occur anywhere in `bytes`.
#[must_use]
pub fn names(bytes: &[u8], account: AccountId) -> bool {
    bytes.windows(32).any(|window| window == account.value())
}
