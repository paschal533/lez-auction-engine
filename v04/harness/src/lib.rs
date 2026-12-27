//! In-process test harness on LEZ v0.4.1: a `lee::V03State` with our guests and the clock
//! system program installed, public transactions signed per actor and per zone, simulation, and
//! harness-set time; and [`World`], the deployed token, oracle, mock host and engine the engine
//! tests share.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap},
};

use borsh::{BorshDeserialize, BorshSerialize};
use clock_core::{CLOCK_PROGRAM_ACCOUNT_ID, ClockAccountData};
use lee::{
    Account, AccountId, Actor, Authority, PublicAccountEvidence, PublicTransaction, Simulation,
    V03State,
    error::LeeError,
    privacy_preserving_transaction::circuit::ProgramCatalog,
    program::{DEFAULT_PUBLIC_CYCLE_BUDGET, Program},
    public_transaction::{Message, WitnessSet},
    signature::{INITIAL_KEY_TYPE, PublicAccountSecret, Signer, initial_key, public_account_id},
};
use lee_core::{BlockId, Timestamp, account::Nonce, program::TransactionEvent};
use sha2::{Digest as _, Sha256};

pub mod bidding;
pub mod cycles;
pub mod grant_fixtures;
pub mod holdings;
pub mod image_ids;
pub mod impostor;
pub mod init;
pub mod invariants;
pub mod levels;
pub mod levels_fixtures;
pub mod pending;
pub mod positions;
pub mod private;
pub mod private_tokens;
pub mod private_wallet;
pub mod system;
pub mod tier2;
pub mod token_probe;
pub mod world;
pub use world::World;

/// The name `Chain::program` knows the clock system program by.
pub const CLOCK: &str = "clock";

/// A public account's signing secret, as [`Chain::key`] hands it out. Its account signs with
/// the key the secret derives at the account's current nonce.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key(PublicAccountSecret);

impl Key {
    /// The key of `secret`: for an account whose secret was kept elsewhere, such as a saved
    /// one-time account.
    #[must_use]
    pub const fn from_secret(secret: PublicAccountSecret) -> Self {
        Self(secret)
    }

    /// The public account this key holds.
    #[must_use]
    pub fn account(&self) -> AccountId {
        public_account_id(&self.0)
    }

    /// The secret the key wraps.
    #[must_use]
    pub const fn secret(&self) -> &PublicAccountSecret {
        &self.0
    }

    /// Proof that the key's account is public (its initial key), which a fresh unsigned account
    /// needs to be admitted.
    #[must_use]
    pub fn evidence(&self) -> PublicAccountEvidence {
        PublicAccountEvidence::Key(initial_key(&self.0))
    }

    /// The account as a signer at `nonce`; harness accounts never rotate their key type.
    fn signer(&self, nonce: Nonce) -> Signer {
        Signer::new(&self.0, nonce, INITIAL_KEY_TYPE, INITIAL_KEY_TYPE)
    }
}

/// Declares `actors`, each [`Authority::Signer`] exactly when its account is one of the
/// `signers`' accounts and [`Authority::None`] otherwise (R13-8): a signer mark on an account
/// that does not sign is refused before execution.
#[must_use]
pub fn signer_marks(actors: &[Actor], signers: &[&Key]) -> Vec<(Actor, Authority)> {
    let signing: BTreeSet<AccountId> = signers.iter().map(|key| key.account()).collect();
    actors
        .iter()
        .map(|actor| {
            let authority = if signing.contains(&actor.account_id) {
                Authority::Signer
            } else {
                Authority::None
            };
            (*actor, authority)
        })
        .collect()
}

/// A single-node chain held in memory. Every `send` is its own block.
///
/// Known differences from the LEZ sequencer: the sequencer applies the clock tick last in each
/// block, while `set_now_ms` writes the clock account before the next send; there are no fees and
/// no gas metering in-process (`cycles` simulates, but `send` charges nothing; only
/// `send_charged` and `apply_private_charged` take a fee reserve, see `private`); `fund`
/// force-creates accounts instead of transferring from a genesis payer; and the harness skips the
/// sequencer's system-state guard, so the in-process run does not check it.
#[derive(Clone)]
pub struct Chain {
    state: V03State,
    catalog: ProgramCatalog,
    programs: BTreeMap<&'static str, AccountId>,
    keys: BTreeMap<String, Key>,
    block: BlockId,
    now_ms: Timestamp,
    /// The declared actors whose state the last `send` changed.
    last_changed: Vec<Actor>,
}

impl Chain {
    /// Installs each `(name, elf)` at its builtin address and the clock program at its
    /// name-derived address with its clock account, as LEZ's testnet genesis does. The chain's
    /// zone is `V03State`'s default, `[0; 32]`.
    pub fn new(programs: &[(&'static str, &'static [u8])]) -> Self {
        Self::new_at(programs, &[])
    }

    /// [`Chain::new`], and each `(name, account, elf)` of `placed` installed at `account`, as a
    /// loader deploy to that account would: for a program whose own account must sign (the
    /// account of [`Chain::label_key`]).
    pub fn new_at(
        programs: &[(&'static str, &'static [u8])],
        placed: &[(&'static str, AccountId, &'static [u8])],
    ) -> Self {
        let load =
            |elf: &'static [u8]| Program::new(Cow::Borrowed(elf)).expect("a valid guest ELF");
        let installed: Vec<(&'static str, AccountId, Program)> = programs
            .iter()
            .map(|&(name, elf)| {
                let program = load(elf);
                (name, AccountId::from_builtin_program(program.id()), program)
            })
            .chain(
                placed
                    .iter()
                    .map(|&(name, account, elf)| (name, account, load(elf))),
            )
            .chain([(
                CLOCK,
                lez_programs::clock_account_id(),
                lez_programs::clock(),
            )])
            .collect();
        let names: BTreeMap<&'static str, AccountId> =
            installed.iter().map(|(name, id, _)| (*name, *id)).collect();
        assert_eq!(names.len(), installed.len(), "program names must be unique");
        let ids: BTreeSet<AccountId> = installed.iter().map(|(_, id, _)| *id).collect();
        assert_eq!(
            ids.len(),
            installed.len(),
            "program accounts must be unique"
        );
        let (user, at_accounts) = installed.split_at(programs.len());
        let state = V03State::new()
            .with_programs(user.iter().map(|(_, _, program)| program.clone()))
            .with_programs_at(
                at_accounts
                    .iter()
                    .map(|(_, id, program)| (*id, program.clone(), true)),
            );
        let catalog = installed
            .into_iter()
            .map(|(_, id, program)| (id, program))
            .collect();
        let mut chain = Self {
            state,
            catalog,
            programs: names,
            keys: BTreeMap::new(),
            block: 1,
            now_ms: 0,
            last_changed: Vec::new(),
        };
        chain.set_now_ms(0);
        chain
    }

    /// The account a program named in `new` (or `CLOCK`) is deployed at.
    pub fn program(&self, name: &str) -> AccountId {
        *self
            .programs
            .get(name)
            .unwrap_or_else(|| panic!("no program named {name}"))
    }

    /// The clock actor: the clock program on its one clock account (`clock_core::clock_actor()`).
    #[must_use]
    pub fn clock(&self) -> Actor {
        clock_core::clock_actor()
    }

    /// The zone every signature on this chain is bound to.
    #[must_use]
    pub const fn zone(&self) -> [u8; 32] {
        self.state.zone()
    }

    /// Replaces `account` with a fresh account holding `native` of the native token.
    pub fn fund(&mut self, account: AccountId, native: u128) {
        self.state
            .force_insert_account(account, Account::funded(native));
    }

    /// A signing key and its public account, the same for the same label on every run: the
    /// secret is the label's SHA-256.
    pub fn key(&mut self, label: &str) -> (Key, AccountId) {
        let key = self
            .keys
            .entry(label.to_owned())
            .or_insert_with(|| Self::label_key(label))
            .clone();
        let account = key.account();
        (key, account)
    }

    /// The key [`Chain::key`] hands out for `label`, without a chain: for an account that must
    /// be known before the chain exists ([`Chain::new_at`]).
    #[must_use]
    pub fn label_key(label: &str) -> Key {
        Key(PublicAccountSecret::new(Sha256::digest(label).into()))
    }

    /// The public account of every key [`Chain::key`] has handed out, in label order.
    pub fn key_accounts(&self) -> Vec<AccountId> {
        self.keys.values().map(Key::account).collect()
    }

    /// Signs and applies one public transaction in the next block at `now_ms`, each declared
    /// actor marked as [`signer_marks`] does.
    pub fn send(
        &mut self,
        root: Actor,
        actors: &[Actor],
        signers: &[&Key],
        msg: &impl BorshSerialize,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        self.send_with_evidence(root, actors, signers, &[], msg)
    }

    /// [`Chain::send`] with each declared actor's authority given explicitly.
    pub fn send_marked(
        &mut self,
        root: Actor,
        actors: &[(Actor, Authority)],
        signers: &[&Key],
        msg: &impl BorshSerialize,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let tx = self.transaction(self.zone(), root, actors, signers, &[], msg);
        self.apply(tx)
    }

    /// [`Chain::send`] signed for `zone` instead of the chain's: for tests of zone binding.
    #[doc(hidden)]
    pub fn send_for_zone(
        &mut self,
        zone: [u8; 32],
        root: Actor,
        actors: &[Actor],
        signers: &[&Key],
        msg: &impl BorshSerialize,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let marks = signer_marks(actors, signers);
        let tx = self.transaction(zone, root, &marks, signers, &[], msg);
        self.apply(tx)
    }

    /// [`Chain::send`] carrying `evidence` that claimed fresh public accounts are public, which
    /// the sequencer needs to admit an actor on an account that does not exist yet.
    pub fn send_with_evidence(
        &mut self,
        root: Actor,
        actors: &[Actor],
        signers: &[&Key],
        evidence: &[PublicAccountEvidence],
        msg: &impl BorshSerialize,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let marks = signer_marks(actors, signers);
        let tx = self.transaction(self.zone(), root, &marks, signers, evidence, msg);
        self.apply(tx)
    }

    /// Applies `tx` (if it built) in the next block at `now_ms`, recording which declared
    /// actors' state it changed.
    fn apply(
        &mut self,
        tx: Result<PublicTransaction, LeeError>,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        self.last_changed.clear();
        let tx = tx?;
        let declared: Vec<Actor> = tx.message().public_context.actors.keys().copied().collect();
        let before: Vec<Option<Vec<u8>>> = declared.iter().map(|a| self.raw_state(*a)).collect();
        let result = self
            .state
            .transition_from_public_transaction(&tx, self.block, self.now_ms);
        self.block = self.block.checked_add(1).expect("block id overflow");
        self.last_changed = declared
            .into_iter()
            .zip(before)
            .filter(|(actor, was)| self.raw_state(*actor) != *was)
            .map(|(actor, _)| actor)
            .collect();
        result
    }

    /// The actors whose state differs after the last `send` (created, rewritten or removed);
    /// empty after a revert. Only declared actors can change, so these are the declared ones
    /// whose state bytes moved.
    pub fn changed_actors(&self) -> Vec<Actor> {
        self.last_changed.clone()
    }

    /// Whether `account` exists in state, the condition settlement admits it on.
    pub fn account_exists(&self, account: AccountId) -> bool {
        self.state.get_account_by_id_ref(account).is_some()
    }

    /// Every installed program, keyed by the account it is deployed at, as simulation takes it.
    pub fn catalog(&self) -> &ProgramCatalog {
        &self.catalog
    }

    /// Sets chain time: the next transactions run at `ms`, and the clock account
    /// (`CLOCK_PROGRAM_ACCOUNT_ID`) holds `ms`, as after the sequencer's per-block clock tick
    /// (same `ClockAccountData` encoding).
    pub fn set_now_ms(&mut self, ms: u64) {
        self.now_ms = ms;
        let clock_program = self.program(CLOCK);
        let data = ClockAccountData {
            block_id: self.block,
            timestamp: ms,
        };
        let account = self
            .state
            .get_account_by_id(CLOCK_PROGRAM_ACCOUNT_ID)
            .with_actor_state(clock_program, data.to_bytes().into());
        self.state
            .force_insert_account(CLOCK_PROGRAM_ACCOUNT_ID, account);
    }

    /// Puts `bytes` in the place of `actor`'s state, past every program: for a state that takes
    /// thousands of transactions to reach.
    pub fn set_raw_state(&mut self, actor: Actor, bytes: Vec<u8>) {
        let account = self
            .state
            .get_account_by_id(actor.account_id)
            .with_actor_state(actor.program_account_id, bytes.into());
        self.state.force_insert_account(actor.account_id, account);
    }

    /// The raw bytes of `actor`'s state, `None` if the account holds none for that program.
    pub fn raw_state(&self, actor: Actor) -> Option<Vec<u8>> {
        self.state
            .get_account_by_id_ref(actor.account_id)?
            .data
            .actor_states
            .get(&actor.program_account_id)
            .map(|state| state.to_vec())
    }

    /// `actor`'s state decoded as borsh `T`, `None` if absent. Panics if it does not decode.
    pub fn state<T: BorshDeserialize>(&self, actor: Actor) -> Option<T> {
        self.raw_state(actor).map(|bytes| {
            borsh::from_slice(&bytes)
                .unwrap_or_else(|err| panic!("state of {actor:?} does not decode: {err}"))
        })
    }

    /// Simulates the transaction `send` would apply against current state, admitting the
    /// accounts settlement would (those that exist): cycles used and the outcome.
    pub fn cycles(
        &self,
        root: Actor,
        actors: &[Actor],
        signers: &[&Key],
        msg: &impl BorshSerialize,
    ) -> (u64, Result<(), LeeError>) {
        self.cycles_with_evidence(root, actors, signers, &[], msg)
    }

    /// [`Chain::cycles`] for a transaction carrying `evidence`; the accounts it proves public
    /// are admitted too.
    pub fn cycles_with_evidence(
        &self,
        root: Actor,
        actors: &[Actor],
        signers: &[&Key],
        evidence: &[PublicAccountEvidence],
        msg: &impl BorshSerialize,
    ) -> (u64, Result<(), LeeError>) {
        let marks = signer_marks(actors, signers);
        let tx = match self.transaction(self.zone(), root, &marks, signers, evidence, msg) {
            Ok(tx) => tx,
            Err(err) => return (0, Err(err)),
        };
        let mut states = HashMap::new();
        let mut admitted: BTreeSet<AccountId> = evidence
            .iter()
            .filter_map(PublicAccountEvidence::account_id)
            .collect();
        for actor in tx.message().public_context.actors.keys() {
            if let Some(account) = self.state.get_account_by_id_ref(actor.account_id) {
                admitted.insert(actor.account_id);
                if let Some(state) = account.data.actor_states.get(&actor.program_account_id) {
                    states.insert(*actor, state.clone());
                }
            }
        }
        let simulation = Simulation {
            public_actor_states: states,
            admitted_accounts: Some(admitted),
        };
        lee::simulate_public_transaction(
            &tx,
            &simulation,
            &self.catalog,
            DEFAULT_PUBLIC_CYCLE_BUDGET,
        )
    }

    /// The fee-exempt transaction declaring `actors` with their marks, signed for `zone` by
    /// each of `signers` with its key at its account's current nonce.
    fn transaction(
        &self,
        zone: [u8; 32],
        root: Actor,
        actors: &[(Actor, Authority)],
        signers: &[&Key],
        evidence: &[PublicAccountEvidence],
        msg: &impl BorshSerialize,
    ) -> Result<PublicTransaction, LeeError> {
        let signing: Vec<(AccountId, Nonce, Signer)> = signers
            .iter()
            .map(|key| {
                let account = key.account();
                let nonce = self.state.get_account_by_id(account).nonce;
                (account, nonce, key.signer(nonce))
            })
            .collect();
        let nonces = signing
            .iter()
            .map(|(account, nonce, _)| (*account, *nonce))
            .collect();
        let message = Message {
            admission_evidence: evidence.to_vec(),
            ..Message::try_new(root, actors.iter().copied(), nonces, msg)?
        };
        let signers: Vec<Signer> = signing.into_iter().map(|(_, _, signer)| signer).collect();
        let witness = WitnessSet::sign(&message, &zone, &signers);
        Ok(PublicTransaction::new(message, witness))
    }
}

/// Panics unless `result` is a revert whose error mentions `needle`. A guest panic surfaces as
/// `ProgramExecutionFailed("Guest panicked: <text>")`, so `needle` is the panic text.
pub fn expect_revert(result: Result<Vec<TransactionEvent>, LeeError>, needle: &str) {
    match result {
        Ok(_) => panic!("expected a revert mentioning {needle:?}, but the transaction applied"),
        Err(err) => {
            let text = format!("{err} {err:?}");
            assert!(
                text.contains(needle),
                "revert does not mention {needle:?}: {err:?}"
            );
        }
    }
}
