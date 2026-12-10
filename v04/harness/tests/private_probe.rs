//! Probes of LEZ v0.4.1 privacy-preserving transactions against the token's private holdings: the
//! questions `docs/spikes/S11.md` answers. Run with `RISC0_DEV_MODE=1`: the privacy circuit and
//! the guests execute and settlement really runs, but every proof is a dev-mode receipt.
//!
//! Shape: a holder's key set gives a regular private account `P` (the owner; it authorises a debit
//! inside the proof) and the token program's private PDA `H` bound to
//! `holding_seed(owner, definition)` (the holding). A shield is signed by a public payer; a
//! deshield has no public signer.

use std::collections::BTreeSet;

use harness::{
    Chain, Key,
    private::{decrypt_all, fee_inbox, pda_witness, proving_input, regular_witness, root},
};
use lee::{
    Account, AccountId, Actor, Authority, Balance, BoundaryStep, Delivery, FeeDeclaration,
    MessageBody, Placement, PrivacyPreservingTransaction, ProvingInput, PublicAccountEvidence,
    PublicExecutionContext, SenderPresentation, Simulation,
    error::LeeError,
    execute_and_prove_with_stats, native_token,
    program::DEFAULT_PUBLIC_CYCLE_BUDGET,
    test_utils::{TestPrivateKeys, no_seal},
};
use lee_core::{
    AuthorizationSecretKey, FeeTransfer, PrivacyPreservingCircuitOutput, PrivateAccountKind,
    account::Nonce, native_token::NATIVE_TOKEN_PROGRAM_ID,
};
use token_core::{Holding, TokenMsg, holding_actor, holding_seed};

const SUPPLY: u128 = 1_000;
/// Public A's native balance: it pays the native shield.
const A_NATIVE: Balance = 1_000_000;
/// What A shields of the token, and of the native token.
const SHIELDED: u128 = 400;
const SHIELDED_NATIVE: Balance = 10_000;
/// What a deshield moves of the token, and of the native token.
const DESHIELDED: u128 = 150;
const DESHIELDED_NATIVE: Balance = 3_000;
/// The in-proof fee of a transaction with no public signer.
const FEE: Balance = 50;

/// Blinding factors. The owner and holding aliases name the shield's target; the sender factors
/// are how a deshield presents its private senders to the public side.
const OWNER_ALIAS: [u8; 32] = [0x0A; 32];
const HOLDING_ALIAS: [u8; 32] = [0x0B; 32];
const HOLDING_SENDER: [u8; 32] = [0xB1; 32];
const NATIVE_SENDER: [u8; 32] = [0xC1; 32];

fn private_keys(tag: u8) -> TestPrivateKeys {
    TestPrivateKeys {
        ask: AuthorizationSecretKey([tag; 32]),
        d: [tag.wrapping_add(1); 32],
        z: [tag.wrapping_add(2); 32],
    }
}

/// Whether `id`'s 32 bytes occur anywhere in `bytes`.
fn mentions(bytes: &[u8], id: AccountId) -> bool {
    bytes.windows(32).any(|window| window == id.value())
}

fn encoded(tx: &PrivacyPreservingTransaction) -> Vec<u8> {
    borsh::to_vec(tx).expect("the transaction encodes")
}

/// A private transaction's fee transfer: `amount` of the payer's private native balance to
/// `recipient`'s public native balance, after the root. `evidence` admits a recipient that does
/// not exist yet.
struct Payout {
    recipient: AccountId,
    amount: Balance,
    evidence: Vec<PublicAccountEvidence>,
}

/// The fee the sequencer expects of a private transaction with no public signer: `amount` into
/// the fee inbox.
fn inbox_fee(amount: Balance) -> Payout {
    Payout {
        recipient: fee_inbox(),
        amount,
        evidence: Vec::new(),
    }
}

/// The `PrivateToPublic` crossings of `tx` into `to`.
fn crossings_into(tx: &PrivacyPreservingTransaction, to: Actor) -> Vec<&Delivery<Actor>> {
    tx.message()
        .execution
        .boundary
        .iter()
        .filter_map(|step| {
            if let BoundaryStep::PrivateToPublic(delivery) = step {
                (delivery.envelope.to == to).then_some(delivery)
            } else {
                None
            }
        })
        .collect()
}

struct Proven {
    output: PrivacyPreservingCircuitOutput,
    tx: PrivacyPreservingTransaction,
}

/// Executes and proves `input` (dev mode), then wraps it as a transaction.
fn prove(
    chain: &Chain,
    input: ProvingInput,
    simulation: &Simulation,
    present: impl FnMut(Actor) -> SenderPresentation,
    promote: impl FnMut(Placement, &MessageBody) -> bool,
    signers: &[&Key],
    evidence: &[PublicAccountEvidence],
) -> Result<Proven, LeeError> {
    harness::private::require_dev_mode();
    let (output, proof, stats) = execute_and_prove_with_stats(
        input,
        simulation,
        chain.catalog(),
        present,
        promote,
        no_seal,
    )?;
    println!(
        "executor statistics: segments={} total_cycles={} user_cycles={}",
        stats.segments, stats.total_cycles, stats.user_cycles
    );
    let tx = chain.private_tx(output.clone(), proof, signers, evidence)?;
    Ok(Proven { output, tx })
}

/// The decrypted post-state of `keys`' private holding in `output`, and its `Holding`.
fn holding_post(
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
fn owner_post(output: &PrivacyPreservingCircuitOutput, keys: &TestPrivateKeys) -> Account {
    decrypt_all(output, keys)
        .into_iter()
        .find_map(|(kind, account, _)| (kind == PrivateAccountKind::Regular).then_some(account))
        .expect("the proof carries the owner's note")
}

/// The private native balance of a decrypted regular account.
fn private_native(account: &Account) -> Balance {
    account.data.native_balance().expect("a native balance")
}

struct World {
    chain: Chain,
    token: AccountId,
    definition: AccountId,
    a_key: Key,
    a: AccountId,
}

impl World {
    /// The token program, a definition issuing `SUPPLY` to public A, A holding `A_NATIVE` of the
    /// native token, and the fee inbox.
    fn new() -> Self {
        let mut chain = Chain::new(&[("token", methods::TOKEN_ELF)]);
        let token = chain.program("token");
        let (a_key, a) = chain.key("a");
        let (d_key, definition) = chain.key("definition");
        chain.fund(a, A_NATIVE);
        chain.fund(fee_inbox(), 0);
        let msg = TokenMsg::NewDefinition {
            minter: None,
            initial_to: Some(a),
            initial_supply: SUPPLY,
        };
        let def_actor = Actor::new(definition, token);
        chain
            .send(
                def_actor,
                &[def_actor, holding_actor(token, a, definition)],
                &[&d_key],
                &msg,
            )
            .expect("the definition is created");
        Self {
            chain,
            token,
            definition,
            a_key,
            a,
        }
    }

    /// `owner`'s public holding.
    fn holding(&self, owner: AccountId) -> Actor {
        holding_actor(self.token, owner, self.definition)
    }

    /// The balance of `owner`'s public holding, `None` while it has no state.
    fn balance(&self, owner: AccountId) -> Option<u128> {
        self.chain
            .state::<Holding>(self.holding(owner))
            .map(|holding| holding.balance)
    }

    /// The private holding of `keys` whose recorded owner is `owner`.
    fn private_holding(&self, owner: AccountId, keys: &TestPrivateKeys) -> AccountId {
        AccountId::for_private_pda(
            &self.token,
            &holding_seed(owner, self.definition),
            &keys.npk(),
            &keys.vpk(),
        )
    }

    /// Public A moves `SHIELDED_NATIVE` of the native token to `keys`' new regular private
    /// account. Returns its post-state.
    fn shield_native(&mut self, keys: &TestPrivateKeys) -> Account {
        let p = keys.account_id();
        let a_native = Actor::native_balance(self.a);
        let msg = native_token::Message::Transfer {
            to: p,
            amount: SHIELDED_NATIVE,
        };
        let input = ProvingInput {
            public_context: PublicExecutionContext::new([(a_native, Authority::Signer)], [self.a]),
            private_witnesses: vec![regular_witness(keys, [], None)],
            ..proving_input(root(a_native, &msg))
        };
        let simulation = Simulation {
            public_actor_states: self.chain.actor_states(&[a_native]),
            admitted_accounts: None,
        };
        let p_native = Actor::native_balance(p);
        let a_key = self.a_key.clone();
        let proven = prove(
            &self.chain,
            input,
            &simulation,
            |_| SenderPresentation::Canonical,
            |_, body| body.to == p_native,
            &[&a_key],
            &[],
        )
        .expect("the native shield proves");
        self.chain
            .apply_private(&proven.tx)
            .expect("the native shield settles");
        let account = owner_post(&proven.output, keys);
        assert_eq!(private_native(&account), SHIELDED_NATIVE);
        account
    }

    /// Public A moves `SHIELDED` of the token into the private holding of `keys` whose recorded
    /// owner is `owner`; the transaction names the holding as `named` (the holding itself or an
    /// alias opened by one of `openings`). The holding has no state yet.
    fn shield_token(
        &mut self,
        keys: &TestPrivateKeys,
        owner: AccountId,
        named: AccountId,
        openings: &[[u8; 32]],
    ) -> Proven {
        let mut witness = pda_witness(
            keys,
            (self.token, holding_seed(owner, self.definition)),
            None,
        );
        witness.address_openings = openings.iter().copied().collect();
        let a_actor = Actor::new(self.a, self.token);
        let a_holding = self.holding(self.a);
        let msg = TokenMsg::TransferHeld {
            definition: self.definition,
            from_holding: a_holding.account_id,
            to: owner,
            to_holding: named,
            amount: SHIELDED,
        };
        let input = ProvingInput {
            public_context: PublicExecutionContext::new(
                [(a_actor, Authority::Signer), (a_holding, Authority::None)],
                [self.a],
            ),
            private_witnesses: vec![witness],
            ..proving_input(root(a_actor, &msg))
        };
        let simulation = Simulation {
            public_actor_states: self.chain.actor_states(&[a_actor, a_holding]),
            admitted_accounts: None,
        };
        let a_key = self.a_key.clone();
        let proven = prove(
            &self.chain,
            input,
            &simulation,
            |_| SenderPresentation::Canonical,
            |_, _| false,
            &[&a_key],
            &[],
        )
        .expect("the token shield proves");
        self.chain
            .apply_private(&proven.tx)
            .expect("the token shield settles");
        proven
    }

    /// The private holding of `keys` recorded to `owner` (current state `h_account`) pays
    /// `DESHIELDED` to `to`'s public holding. The owner's token actor is presented to the holding
    /// as `owner_presentation`, which must name `owner`. `p_account` is the regular account's
    /// current state, `None` if it has none. With `fee`, the regular account pays it from its
    /// private native balance inside the proof, as the transaction's fee transfer. Nobody signs.
    #[expect(
        clippy::too_many_arguments,
        reason = "one probe's knobs, named at each call"
    )]
    fn deshield_token(
        &self,
        keys: &TestPrivateKeys,
        owner: AccountId,
        owner_presentation: SenderPresentation,
        h_account: &Account,
        p_account: Option<&Account>,
        to: AccountId,
        fee: Option<Payout>,
    ) -> Result<Proven, LeeError> {
        let p = keys.account_id();
        let h = self.private_holding(owner, keys);
        let to_holding = self.holding(to);
        let paid = fee.as_ref().map(|fee| Actor::native_balance(fee.recipient));
        let msg = TokenMsg::TransferHeld {
            definition: self.definition,
            from_holding: h,
            to,
            to_holding: to_holding.account_id,
            amount: DESHIELDED,
        };
        let mut public = vec![to_holding];
        public.extend(paid);
        let input = ProvingInput {
            public_context: PublicExecutionContext::new(
                public.iter().map(|actor| (*actor, Authority::None)),
                [],
            ),
            private_witnesses: vec![
                regular_witness(keys, [self.token], self.pre(p, p_account)),
                pda_witness(
                    keys,
                    (self.token, holding_seed(owner, self.definition)),
                    self.pre(h, Some(h_account)),
                ),
            ],
            fee: fee.as_ref().map(|fee| FeeTransfer {
                payer: p,
                recipient: fee.recipient,
                amount: fee.amount,
                refund_to: None,
                tip: 0,
            }),
            ..proving_input(root(Actor::new(p, self.token), &msg))
        };
        // The recipient holding is admitted by its seed, the fee's recipient by its evidence or
        // because it exists.
        let simulation = Simulation {
            public_actor_states: self.chain.actor_states(&public),
            admitted_accounts: Some(paid.map(|actor| actor.account_id).into_iter().collect()),
        };
        let evidence = fee.map_or_else(Vec::new, |fee| fee.evidence);
        let token = self.token;
        let present = move |actor: Actor| {
            if actor == Actor::new(p, token) {
                owner_presentation
            } else if actor == Actor::native_balance(p) {
                SenderPresentation::Blinded(NATIVE_SENDER)
            } else if actor.account_id == h {
                SenderPresentation::Blinded(HOLDING_SENDER)
            } else {
                SenderPresentation::Canonical
            }
        };
        prove(
            &self.chain,
            input,
            &simulation,
            present,
            |_, _| false,
            &[],
            &evidence,
        )
    }

    /// `keys`' regular private account (current state `p_account`) pays `DESHIELDED_NATIVE` of
    /// its native balance to the public account of `to`, which need not exist, and `FEE` into the
    /// fee inbox. Nobody signs.
    fn deshield_native(
        &self,
        keys: &TestPrivateKeys,
        p_account: &Account,
        to: &Key,
    ) -> Result<Proven, LeeError> {
        let p = keys.account_id();
        let p_native = Actor::native_balance(p);
        let to_native = Actor::native_balance(to.account());
        let inbox = Actor::native_balance(fee_inbox());
        let msg = native_token::Message::Transfer {
            to: to.account(),
            amount: DESHIELDED_NATIVE,
        };
        let public = [to_native, inbox];
        let input = ProvingInput {
            public_context: PublicExecutionContext::new(
                public.map(|actor| (actor, Authority::None)),
                [],
            ),
            private_witnesses: vec![regular_witness(
                keys,
                [NATIVE_TOKEN_PROGRAM_ID],
                self.pre(p, Some(p_account)),
            )],
            fee: Some(FeeTransfer {
                payer: p,
                recipient: inbox.account_id,
                amount: FEE,
                refund_to: None,
                tip: 0,
            }),
            ..proving_input(root(p_native, &msg))
        };
        let simulation = Simulation {
            public_actor_states: self.chain.actor_states(&public),
            admitted_accounts: Some(BTreeSet::from([to.account(), inbox.account_id])),
        };
        let present = move |actor: Actor| {
            if actor.account_id == p {
                SenderPresentation::Blinded(NATIVE_SENDER)
            } else {
                SenderPresentation::Canonical
            }
        };
        prove(
            &self.chain,
            input,
            &simulation,
            present,
            |_, _| false,
            &[],
            &[to.evidence()],
        )
    }

    /// `account` at `account_id` with its membership proof, for a witness's `pre`.
    fn pre(
        &self,
        account_id: AccountId,
        account: Option<&Account>,
    ) -> Option<(Account, lee_core::MembershipProof)> {
        account.map(|account| {
            let proof = self
                .chain
                .membership(account_id, account)
                .expect("the account's commitment is in state");
            (account.clone(), proof)
        })
    }
}

/// A world where `keys` hold `SHIELDED_NATIVE` privately and `SHIELDED` of the token in the
/// holding recorded to their own regular account. Returns the regular account and the holding.
fn funded_world(keys: &TestPrivateKeys) -> (World, Account, Account) {
    let mut w = World::new();
    let p_account = w.shield_native(keys);
    let p = keys.account_id();
    let h = w.private_holding(p, keys);
    let shield = w.shield_token(keys, p, h, &[]);
    // Without aliases the shield names both the owner and the holding.
    let public = encoded(&shield.tx);
    assert!(mentions(&public, p) && mentions(&public, h));
    let (h_account, holding) = holding_post(&shield.output, w.token, keys);
    assert_eq!(holding.balance, SHIELDED);
    (w, p_account, h_account)
}

/// Q-A: a shield names its target by blinded addresses. The holding is recorded to an alias of
/// the owner and named by an alias the holding's witness opens, so the transaction carries
/// neither the owner's id nor the holding's address; a later deshield of that holding carries
/// none of the four.
#[test]
fn shield_target_can_be_blinded() {
    let mut w = World::new();
    let keys = private_keys(13);
    let p = keys.account_id();
    let owner = p.blinded(&OWNER_ALIAS);
    let h = w.private_holding(owner, &keys);
    let named = h.blinded(&HOLDING_ALIAS);

    let shield = w.shield_token(&keys, owner, named, &[HOLDING_ALIAS]);
    let public = encoded(&shield.tx);
    assert!(!mentions(&public, p), "the shield names the owner");
    assert!(!mentions(&public, h), "the shield names the holding");
    assert!(mentions(&public, owner) && mentions(&public, named));
    let Some(BoundaryStep::PublicToPrivate(credit)) =
        shield.tx.message().execution.boundary.first()
    else {
        panic!("the shield's first boundary step is not public-to-private");
    };
    assert_eq!(credit.envelope.to, Actor::new(named, w.token));
    let (h_account, holding) = holding_post(&shield.output, w.token, &keys);
    assert_eq!(
        (holding.owner, holding.definition, holding.balance),
        (owner, w.definition, SHIELDED)
    );
    assert_eq!(w.balance(w.a), Some(SUPPLY - SHIELDED));
    assert!(w.chain.membership(h, &h_account).is_some());

    let (_, fresh) = w.chain.key("fresh");
    let deshield = w
        .deshield_token(
            &keys,
            owner,
            SenderPresentation::Blinded(OWNER_ALIAS),
            &h_account,
            None,
            fresh,
            None,
        )
        .expect("the blinded holding's deshield proves");
    w.chain
        .apply_private(&deshield.tx)
        .expect("the blinded holding's deshield settles");
    let public = encoded(&deshield.tx);
    for id in [p, h, owner, named] {
        assert!(!mentions(&public, id), "the deshield names {id}");
    }
    assert_eq!(w.balance(fresh), Some(DESHIELDED));
    assert_eq!(
        holding_post(&deshield.output, w.token, &keys).1.balance,
        SHIELDED - DESHIELDED
    );
}

/// Q-B: the native balance and the token leave the private side in two deshields to the same
/// fresh account, each paying its own fee into the inbox in its proof. Both spend the owner's
/// regular account, so the second is proved from the first's post-state.
fn two_deshields(tag: u8, native_first: bool) {
    let keys = private_keys(tag);
    let (mut w, p_account, h_account) = funded_world(&keys);
    let p = keys.account_id();
    let (f_key, f) = w.chain.key("one-time");
    assert!(!w.chain.account_exists(f));
    let deshield_token = |w: &World, p_account: &Account| {
        w.deshield_token(
            &keys,
            p,
            SenderPresentation::Canonical,
            &h_account,
            Some(p_account),
            f,
            Some(inbox_fee(FEE)),
        )
        .expect("the token deshield proves")
    };

    let mut p_account = p_account;
    for native in [native_first, !native_first] {
        let proven = if native {
            w.deshield_native(&keys, &p_account, &f_key)
                .expect("the native deshield proves")
        } else {
            deshield_token(&w, &p_account)
        };
        w.chain
            .apply_private(&proven.tx)
            .expect("the deshield settles");
        p_account = owner_post(&proven.output, &keys);
    }
    assert_eq!(w.balance(f), Some(DESHIELDED));
    assert_eq!(w.chain.native_balance(f), DESHIELDED_NATIVE);
    assert_eq!(w.chain.native_balance(fee_inbox()), FEE + FEE);
    assert_eq!(
        private_native(&p_account),
        SHIELDED_NATIVE - DESHIELDED_NATIVE - FEE - FEE
    );
}

#[test]
fn token_and_native_deshield_take_two_transactions_native_first() {
    two_deshields(21, true);
}

#[test]
fn token_and_native_deshield_take_two_transactions_token_first() {
    two_deshields(22, false);
}

/// Q-B: one transaction carrying both. The only entry a proof may add after its root is its fee
/// transfer, a native `Transfer` from the payer to any recipient, so a token deshield whose fee
/// transfer pays the fresh account moves both at once. The state machine settles it. It has no
/// crossing into the fee inbox, which is exactly what the sequencer's classifier refuses as
/// `MissingPrivateFee` for a transaction with no public signer
/// (`lez/chain_state/src/classify.rs` lines 182-184); that refusal is not run here.
#[test]
fn token_and_native_deshield_in_one_transaction() {
    let keys = private_keys(23);
    let (mut w, p_account, h_account) = funded_world(&keys);
    let p = keys.account_id();
    let (f_key, f) = w.chain.key("one-time");
    let both = w
        .deshield_token(
            &keys,
            p,
            SenderPresentation::Canonical,
            &h_account,
            Some(&p_account),
            f,
            Some(Payout {
                recipient: f,
                amount: DESHIELDED_NATIVE,
                evidence: vec![f_key.evidence()],
            }),
        )
        .expect("the token deshield paying the fresh account proves");
    let message = both.tx.message();
    assert!(message.nonces.is_empty() && message.fee.is_none());
    assert!(
        crossings_into(&both.tx, Actor::native_balance(fee_inbox())).is_empty(),
        "no fee reaches the inbox"
    );
    let to_f = crossings_into(&both.tx, Actor::native_balance(f));
    let [native] = to_f.as_slice() else {
        panic!(
            "{} native crossings into the fresh account, not one",
            to_f.len()
        );
    };
    let credit: native_token::Message =
        borsh::from_slice(&native.envelope.message).expect("a native message");
    assert_eq!(credit, native_token::Message::Credit(DESHIELDED_NATIVE));

    w.chain
        .apply_private(&both.tx)
        .expect("the state machine settles it");
    assert_eq!(w.balance(f), Some(DESHIELDED));
    assert_eq!(w.chain.native_balance(f), DESHIELDED_NATIVE);
    assert_eq!(w.chain.native_balance(fee_inbox()), 0);
}

/// Q-C: a deshield with no public signer pays its fee inside its proof, from the owner's private
/// native balance, as exactly one native credit crossing into the fee inbox: the shape the
/// sequencer's fee classifier accepts (`lez/chain_state/src/classify.rs`, `private_fee_reserve`).
#[test]
fn a_deshield_with_no_public_signer_pays_its_fee_in_the_proof() {
    let keys = private_keys(31);
    let (mut w, p_account, h_account) = funded_world(&keys);
    let p = keys.account_id();
    let (_, f) = w.chain.key("one-time");

    let deshield = w
        .deshield_token(
            &keys,
            p,
            SenderPresentation::Canonical,
            &h_account,
            Some(&p_account),
            f,
            Some(inbox_fee(FEE)),
        )
        .expect("the deshield with its fee proves");
    let message = deshield.tx.message();
    assert!(message.nonces.is_empty(), "no public signer");
    assert_eq!(message.fee, None, "no declared fee");
    assert!(message.execution.proven_fee.is_some());
    let crossings = crossings_into(&deshield.tx, Actor::native_balance(fee_inbox()));
    let [crossing] = crossings.as_slice() else {
        panic!("{} crossings into the fee inbox, not one", crossings.len());
    };
    let credit: native_token::Message =
        borsh::from_slice(&crossing.envelope.message).expect("a native message");
    assert_eq!(credit, native_token::Message::Credit(FEE));
    assert_ne!(
        crossing.envelope.from.account_id, p,
        "the payer is presented blinded"
    );

    w.chain
        .apply_private(&deshield.tx)
        .expect("the deshield settles");
    assert_eq!(w.chain.native_balance(fee_inbox()), FEE);
    assert_eq!(w.balance(f), Some(DESHIELDED));
    assert_eq!(
        private_native(&owner_post(&deshield.output, &keys)),
        SHIELDED_NATIVE - FEE
    );
}

/// Q-C: a fresh account funded only by a native deshield signs a public transaction and pays its
/// declared fee from that balance. The harness charges it as the sequencer's first two phases do
/// (reserve into the inbox, then the metered action); the refund of the unspent reserve is not
/// run. A fee payer that does not sign is refused.
#[test]
fn a_fresh_account_pays_for_its_own_public_transaction_from_deshielded_native() {
    const RESERVE: Balance = 1_000;
    const SENT: Balance = 500;
    let keys = private_keys(41);
    let mut w = World::new();
    let p_account = w.shield_native(&keys);
    let (f_key, f) = w.chain.key("one-time");
    let (_, b) = w.chain.key("b");
    w.chain.fund(b, 1);

    let native = w
        .deshield_native(&keys, &p_account, &f_key)
        .expect("the native deshield proves");
    w.chain
        .apply_private(&native.tx)
        .expect("the native deshield settles");
    assert_eq!(w.chain.native_balance(f), DESHIELDED_NATIVE);
    assert_eq!(w.chain.nonce(f), Nonce(0));

    let (f_native, b_native) = (Actor::native_balance(f), Actor::native_balance(b));
    let msg = native_token::Message::Transfer {
        to: b,
        amount: SENT,
    };
    let declared = |payer| FeeDeclaration::new(payer, DEFAULT_PUBLIC_CYCLE_BUDGET, 0, RESERVE);

    let refused = w
        .chain
        .send_charged(
            f_native,
            &[f_native, b_native],
            &[&f_key],
            declared(b),
            RESERVE,
            &msg,
        )
        .expect_err("a payer that does not sign is refused");
    assert!(refused.to_string().contains("does not sign"), "{refused}");
    assert_eq!(w.chain.native_balance(f), DESHIELDED_NATIVE);
    assert_eq!(w.chain.native_balance(b), 1);
    assert_eq!(w.chain.native_balance(fee_inbox()), FEE);
    assert_eq!(w.chain.nonce(f), Nonce(0));

    let charge = w
        .chain
        .send_charged(
            f_native,
            &[f_native, b_native],
            &[&f_key],
            declared(f),
            RESERVE,
            &msg,
        )
        .expect("the fresh account's charged transaction applies");
    assert_eq!(charge.revert, None);
    assert_eq!(
        w.chain.native_balance(f),
        DESHIELDED_NATIVE - RESERVE - SENT
    );
    assert_eq!(w.chain.native_balance(b), 1 + SENT);
    assert_eq!(w.chain.native_balance(fee_inbox()), FEE + RESERVE);
    assert_eq!(w.chain.nonce(f), Nonce(1));
}

/// Q-D: a deshield rooted at the holding itself, with the holding as the only private account.
/// Refused: a private PDA's witness holds no authorization at the root, so the root call carries
/// no grant and the token refuses to forward the debit.
#[test]
fn one_account_deshield_is_refused() {
    let keys = private_keys(51);
    let mut w = World::new();
    let p = keys.account_id();
    let h = w.private_holding(p, &keys);
    let shield = w.shield_token(&keys, p, h, &[]);
    let (h_account, _) = holding_post(&shield.output, w.token, &keys);
    let (_, f) = w.chain.key("one-time");
    let to_holding = w.holding(f);
    let msg = TokenMsg::TransferHeld {
        definition: w.definition,
        from_holding: h,
        to: f,
        to_holding: to_holding.account_id,
        amount: DESHIELDED,
    };
    let input = ProvingInput {
        public_context: PublicExecutionContext::new([(to_holding, Authority::None)], []),
        private_witnesses: vec![pda_witness(
            &keys,
            (w.token, holding_seed(p, w.definition)),
            w.pre(h, Some(&h_account)),
        )],
        ..proving_input(root(Actor::new(h, w.token), &msg))
    };
    let simulation = Simulation {
        public_actor_states: w.chain.actor_states(&[to_holding]),
        admitted_accounts: Some(BTreeSet::new()),
    };
    let result = prove(
        &w.chain,
        input,
        &simulation,
        |_| SenderPresentation::Blinded(HOLDING_SENDER),
        |_, _| false,
        &[],
        &[],
    )
    .and_then(|proven| w.chain.apply_private(&proven.tx));
    let err = result.expect_err("a deshield rooted at the holding is refused");
    println!("one-account deshield refused: {err} | {err:?}");
    assert!(
        format!("{err} {err:?}").contains("token: Unauthorized"),
        "{err:?}"
    );
    assert_eq!(w.balance(f), None);
}
