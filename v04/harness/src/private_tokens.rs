//! The token program on its own, for tests of private holdings: a definition issuing [`SUPPLY`]
//! to public A, and the proving calls that shields, deshields and reshields are built from.
//!
//! Proofs go through `lee::execute_and_prove_with_stats` as in [`crate::private`]; under
//! `RISC0_DEV_MODE=1` the circuit and the guests execute and settlement really runs, but every
//! proof is a dev-mode receipt.
//!
//! Shape (`docs/spikes/S11.md`): a holder's key set gives a regular private account `P`, the
//! owner, which authorises a debit inside the proof, and the token program's private PDA `H` bound
//! to `holding_seed(owner, definition)`, the holding. A shield is signed by a public payer; a
//! deshield is rooted at `(P, T)` and has no public signer.

use std::collections::BTreeSet;

use lee::{
    Account, AccountId, Actor, PrivacyPreservingTransaction, ProvingInput, PublicExecutionContext,
    SenderPresentation, Simulation, TransactionEntry,
    error::LeeError,
    execute_and_prove_with_stats,
    test_utils::{TestPrivateKeys, no_seal},
};
use lee_core::{
    AuthorizationSecretKey, MembershipProof, MessageWitness, PrivacyPreservingCircuitOutput,
    PrivateAccountKind, PrivateWitness, program::TransactionEvent,
};
use token_core::{Definition, Holding, TokenMsg, holding_actor, holding_seed, private_holding};

use crate::{
    Chain, Key,
    private::{decrypt_all, pda_witness, proving_input, regular_witness, root},
    signer_marks,
};

/// What the definition issues to public A.
pub const SUPPLY: u128 = 1_000;
/// How a spend presents a private holding to the public side.
pub const HOLDING_SENDER: [u8; 32] = [0xB1; 32];

/// A test key set; `tag` picks it.
#[must_use]
pub fn private_keys(tag: u8) -> TestPrivateKeys {
    TestPrivateKeys {
        ask: AuthorizationSecretKey([tag; 32]),
        d: [tag.wrapping_add(1); 32],
        z: [tag.wrapping_add(2); 32],
    }
}

/// A proven output and its transaction.
pub struct Proven {
    pub output: PrivacyPreservingCircuitOutput,
    pub tx: PrivacyPreservingTransaction,
}

/// The decrypted post-state of `keys`' private holding in `output`, and its `Holding`.
///
/// # Panics
/// If `output` carries no holding note `keys` can decrypt, or the note is not a holding.
#[must_use]
pub fn holding_post(
    output: &PrivacyPreservingCircuitOutput,
    token: AccountId,
    keys: &TestPrivateKeys,
) -> (Account, Holding) {
    let account = decrypt_all(output, keys)
        .into_iter()
        .find_map(|(kind, account, _)| {
            matches!(kind, PrivateAccountKind::Pda { .. }).then_some(account)
        })
        .expect("the proof carries the holding's note");
    let state = account
        .data
        .actor_states
        .get(&token)
        .expect("the holding has a token state");
    let holding = Holding::decode(state.as_ref()).expect("a holding");
    (account, holding)
}

/// The decrypted post-state of `keys`' regular private account in `output`.
///
/// # Panics
/// If `output` carries no regular note `keys` can decrypt.
#[must_use]
pub fn owner_post(output: &PrivacyPreservingCircuitOutput, keys: &TestPrivateKeys) -> Account {
    decrypt_all(output, keys)
        .into_iter()
        .find_map(|(kind, account, _)| (kind == PrivateAccountKind::Regular).then_some(account))
        .expect("the proof carries the owner's note")
}

/// The text of a refusal, display and debug, for matching a guest's panic.
#[must_use]
pub fn text(err: &LeeError) -> String {
    format!("{err} {err:?}")
}

/// A presentation for a spend rooted at `owner_actor`: that actor as `owner`, the private holding
/// `holding` blinded by [`HOLDING_SENDER`], everything else canonical.
pub fn spender(
    owner_actor: Actor,
    owner: SenderPresentation,
    holding: AccountId,
) -> impl FnMut(Actor) -> SenderPresentation {
    move |actor: Actor| {
        if actor == owner_actor {
            owner
        } else if actor.account_id == holding {
            SenderPresentation::Blinded(HOLDING_SENDER)
        } else {
            SenderPresentation::Canonical
        }
    }
}

/// One privacy-preserving transaction before it is proved: its root, the public actors it
/// declares (each `Signer` exactly when its account is one of `signers`', as [`signer_marks`]
/// does), its private witnesses, and the accounts the simulation admits (`None`: any).
pub struct Call<'k> {
    pub root: TransactionEntry<MessageWitness>,
    pub public: Vec<Actor>,
    pub signers: Vec<&'k Key>,
    pub witnesses: Vec<PrivateWitness>,
    pub admitted: Option<BTreeSet<AccountId>>,
}

/// The token program and a relay, and a definition issuing [`SUPPLY`] to public A.
pub struct PrivateTokens {
    pub chain: Chain,
    pub token: AccountId,
    pub definition: AccountId,
    pub a_key: Key,
    pub a: AccountId,
}

impl PrivateTokens {
    /// Deploys the token program and the relay and creates the definition.
    ///
    /// # Panics
    /// If the definition is not created.
    #[must_use]
    pub fn deploy() -> Self {
        let mut chain = Chain::new(&[("token", methods::TOKEN_ELF), ("relay", methods::RELAY_ELF)]);
        let token = chain.program("token");
        let (a_key, a) = chain.key("a");
        chain.fund(a, 1);
        let mut tokens = Self {
            chain,
            token,
            definition: a,
            a_key,
            a,
        };
        tokens.definition = tokens.new_definition("definition", SUPPLY);
        tokens
    }

    /// A definition at the account of key `label`, issuing `supply` to public A.
    ///
    /// # Panics
    /// If the definition is not created.
    pub fn new_definition(&mut self, label: &str, supply: u128) -> AccountId {
        let (d_key, definition) = self.chain.key(label);
        let msg = TokenMsg::NewDefinition {
            minter: None,
            initial_to: Some(self.a),
            initial_supply: supply,
        };
        let def_actor = Actor::new(definition, self.token);
        let actors = [def_actor, holding_actor(self.token, self.a, definition)];
        self.chain
            .send(def_actor, &actors, &[&d_key], &msg)
            .expect("the definition is created");
        definition
    }

    /// `owner`'s public holding.
    #[must_use]
    pub fn holding(&self, owner: AccountId) -> Actor {
        holding_actor(self.token, owner, self.definition)
    }

    /// The balance of `owner`'s public holding, `None` while it has no state.
    #[must_use]
    pub fn balance(&self, owner: AccountId) -> Option<u128> {
        self.chain
            .state::<Holding>(self.holding(owner))
            .map(|holding| holding.balance)
    }

    /// The definition's supply.
    ///
    /// # Panics
    /// If the definition has no state.
    #[must_use]
    pub fn supply(&self) -> u128 {
        self.chain
            .state::<Definition>(Actor::new(self.definition, self.token))
            .expect("the definition exists")
            .supply
    }

    /// The private holding of `keys` whose recorded owner is `owner`.
    #[must_use]
    pub fn private_holding(&self, owner: AccountId, keys: &TestPrivateKeys) -> AccountId {
        private_holding(self.token, owner, self.definition, &keys.npk(), &keys.vpk())
    }

    /// `account` at `account_id` with its membership proof, for a witness's pre-state.
    ///
    /// # Panics
    /// If the account's commitment is not in state.
    #[must_use]
    pub fn pre(
        &self,
        account_id: AccountId,
        account: Option<&Account>,
    ) -> Option<(Account, MembershipProof)> {
        account.map(|account| {
            let proof = self
                .chain
                .membership(account_id, account)
                .expect("the account's commitment is in state");
            (account.clone(), proof)
        })
    }

    /// The witness of `keys`' regular account, authorising its token actor at the root.
    /// `p_account` is its current state, `None` if it has none.
    #[must_use]
    pub fn owner_witness(
        &self,
        keys: &TestPrivateKeys,
        p_account: Option<&Account>,
    ) -> PrivateWitness {
        regular_witness(keys, [self.token], self.pre(keys.account_id(), p_account))
    }

    /// The witness of the private holding of `keys` recorded to `owner` (state `h_account`,
    /// `None` if it has none).
    #[must_use]
    pub fn holding_witness(
        &self,
        keys: &TestPrivateKeys,
        owner: AccountId,
        h_account: Option<&Account>,
    ) -> PrivateWitness {
        let h = self.private_holding(owner, keys);
        pda_witness(
            keys,
            (self.token, holding_seed(owner, self.definition)),
            self.pre(h, h_account),
        )
    }

    /// A public `Transfer` of `amount` from `from`'s holding to `to`'s, signed by `from`.
    ///
    /// # Errors
    /// The token's refusal.
    pub fn transfer(
        &mut self,
        from: &Key,
        to: AccountId,
        amount: u128,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let from_actor = Actor::new(from.account(), self.token);
        let msg = TokenMsg::Transfer {
            definition: self.definition,
            to,
            amount,
        };
        let actors = [from_actor, self.holding(from.account()), self.holding(to)];
        self.chain.send(from_actor, &actors, &[from], &msg)
    }

    /// Executes and proves `call` (dev mode), then wraps it as a transaction signed by its
    /// signers.
    ///
    /// # Errors
    /// The refusal while proving (a guest's panic among them), or a signer set the proof does not
    /// authorise.
    pub fn prove(
        &self,
        call: Call<'_>,
        present: impl FnMut(Actor) -> SenderPresentation,
    ) -> Result<Proven, LeeError> {
        crate::private::require_dev_mode();
        let authorized: BTreeSet<AccountId> =
            call.signers.iter().map(|key| key.account()).collect();
        let input = ProvingInput {
            public_context: PublicExecutionContext::new(
                signer_marks(&call.public, &call.signers),
                authorized,
            ),
            private_witnesses: call.witnesses,
            ..proving_input(call.root)
        };
        let simulation = Simulation {
            public_actor_states: self.chain.actor_states(&call.public),
            admitted_accounts: call.admitted,
        };
        let (output, proof, _) = execute_and_prove_with_stats(
            input,
            &simulation,
            self.chain.catalog(),
            present,
            |_, _| false,
            no_seal,
        )?;
        let tx = self
            .chain
            .private_tx(output.clone(), proof, &call.signers, &[])?;
        Ok(Proven { output, tx })
    }

    /// [`PrivateTokens::prove`], then settles the transaction in the next block.
    ///
    /// # Errors
    /// The refusal while proving or at settlement.
    pub fn settle(
        &mut self,
        call: Call<'_>,
        present: impl FnMut(Actor) -> SenderPresentation,
    ) -> Result<Proven, LeeError> {
        let proven = self.prove(call, present)?;
        self.chain.apply_private(&proven.tx)?;
        Ok(proven)
    }

    /// A shield: public `payer` moves `amount` from its public holding into the private holding
    /// of `keys` recorded to `owner`, naming it `named` (the holding itself, or an alias one of
    /// `openings` opens). `h_account` is the holding's current state, `None` if it has none.
    #[expect(
        clippy::too_many_arguments,
        reason = "the shield's target, named at each call"
    )]
    #[must_use]
    pub fn shield_call<'k>(
        &self,
        payer: &'k Key,
        keys: &TestPrivateKeys,
        owner: AccountId,
        named: AccountId,
        openings: &[[u8; 32]],
        h_account: Option<&Account>,
        amount: u128,
    ) -> Call<'k> {
        let mut witness = self.holding_witness(keys, owner, h_account);
        witness.address_openings = openings.iter().copied().collect();
        let payer_actor = Actor::new(payer.account(), self.token);
        let payer_holding = self.holding(payer.account());
        let msg = TokenMsg::TransferHeld {
            definition: self.definition,
            from_holding: payer_holding.account_id,
            to: owner,
            to_holding: named,
            amount,
        };
        Call {
            root: root(payer_actor, &msg),
            public: vec![payer_actor, payer_holding],
            signers: vec![payer],
            witnesses: vec![witness],
            admitted: None,
        }
    }

    /// [`PrivateTokens::shield_call`], proved and settled.
    ///
    /// # Panics
    /// If the shield does not prove or settle.
    #[expect(
        clippy::too_many_arguments,
        reason = "the shield's target, named at each call"
    )]
    pub fn shield(
        &mut self,
        payer: &Key,
        keys: &TestPrivateKeys,
        owner: AccountId,
        named: AccountId,
        openings: &[[u8; 32]],
        h_account: Option<&Account>,
        amount: u128,
    ) -> Proven {
        let call = self.shield_call(payer, keys, owner, named, openings, h_account, amount);
        self.settle(call, |_| SenderPresentation::Canonical)
            .expect("the shield proves and settles")
    }

    /// A deshield: `amount` from the private holding of `keys` recorded to `owner` (state
    /// `h_account`) to `to`'s public holding, rooted at `keys`' regular account (state
    /// `p_account`, `None` if it has none). Nobody signs; the recipient holding is admitted by its
    /// seed alone.
    #[must_use]
    pub fn deshield_call(
        &self,
        keys: &TestPrivateKeys,
        owner: AccountId,
        h_account: &Account,
        p_account: Option<&Account>,
        to: AccountId,
        amount: u128,
    ) -> Call<'static> {
        let to_holding = self.holding(to);
        let msg = TokenMsg::TransferHeld {
            definition: self.definition,
            from_holding: self.private_holding(owner, keys),
            to,
            to_holding: to_holding.account_id,
            amount,
        };
        Call {
            root: root(Actor::new(keys.account_id(), self.token), &msg),
            public: vec![to_holding],
            signers: Vec::new(),
            witnesses: vec![
                self.owner_witness(keys, p_account),
                self.holding_witness(keys, owner, Some(h_account)),
            ],
            admitted: Some(BTreeSet::new()),
        }
    }

    /// Proves, without settling, a deshield from the holding of `keys` recorded to their own
    /// regular account `P`, presented canonically.
    ///
    /// # Errors
    /// As [`PrivateTokens::prove`].
    pub fn prove_deshield(
        &self,
        keys: &TestPrivateKeys,
        h_account: &Account,
        p_account: Option<&Account>,
        to: AccountId,
        amount: u128,
    ) -> Result<Proven, LeeError> {
        let p = keys.account_id();
        let call = self.deshield_call(keys, p, h_account, p_account, to, amount);
        let present = spender(
            Actor::new(p, self.token),
            SenderPresentation::Canonical,
            self.private_holding(p, keys),
        );
        self.prove(call, present)
    }
}
