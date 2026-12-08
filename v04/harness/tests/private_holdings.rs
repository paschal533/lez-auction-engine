//! Private token holdings: `TokenMsg::TransferHeld` and `DebitAction::TransferTo` on the in-process
//! chain. Shield, top-up, deshield and reshield, and the refusals that keep a private balance
//! whole. Every test checks both sides of the move and that the definition's supply is unchanged.
//!
//! Run with `RISC0_DEV_MODE=1`: the privacy circuit and the guests execute and settlement really
//! runs, but every proof is a dev-mode receipt.
//!
//! Shape (`docs/spikes/S11.md`): a holder's key set gives a regular private account `P`, the
//! owner, which authorises a debit inside the proof, and the token program's private PDA `H` bound
//! to `holding_seed(owner, definition)`, the holding. A shield is signed by a public payer; a
//! deshield is rooted at `(P, T)` and has no public signer.

use std::collections::BTreeSet;

use harness::{
    Chain, Key,
    private::{decrypt_all, pda_witness, proving_input, regular_witness, root},
};
use lee::{
    Account, AccountId, Actor, Authority, PrivacyPreservingTransaction, ProvingInput,
    PublicExecutionContext, SenderPresentation, Simulation,
    error::LeeError,
    execute_and_prove_with_stats,
    test_utils::{TestPrivateKeys, no_seal},
};
use lee_core::{
    AuthorizationSecretKey, MembershipProof, PrivacyPreservingCircuitOutput, PrivateAccountKind,
};
use token_core::{Definition, Holding, TokenMsg, holding_actor, holding_seed, private_holding};

const SUPPLY: u128 = 1_000;
/// What public A shields first, and what a second shield adds.
const SHIELDED: u128 = 400;
const TOP_UP: u128 = 100;
/// What a deshield moves.
const DESHIELDED: u128 = 150;
const DAY_MS: u64 = 86_400_000;

/// How a deshield presents the private holding to the public side.
const HOLDING_SENDER: [u8; 32] = [0xB1; 32];
/// The reshield's owner and holding aliases.
const OWNER_ALIAS: [u8; 32] = [0x0A; 32];
const HOLDING_ALIAS: [u8; 32] = [0x0B; 32];

fn private_keys(tag: u8) -> TestPrivateKeys {
    TestPrivateKeys {
        ask: AuthorizationSecretKey([tag; 32]),
        d: [tag.wrapping_add(1); 32],
        z: [tag.wrapping_add(2); 32],
    }
}

struct Proven {
    output: PrivacyPreservingCircuitOutput,
    tx: PrivacyPreservingTransaction,
}

/// Executes and proves `input` (dev mode), then wraps it as a transaction signed by `signers`.
fn prove(
    chain: &Chain,
    input: ProvingInput,
    simulation: &Simulation,
    present: impl FnMut(Actor) -> SenderPresentation,
    signers: &[&Key],
) -> Result<Proven, LeeError> {
    let (output, proof, _) = execute_and_prove_with_stats(
        input,
        simulation,
        chain.catalog(),
        present,
        |_, _| false,
        no_seal,
    )?;
    let tx = chain.private_tx(output.clone(), proof, signers, &[])?;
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

/// The text of a refusal, display and debug, for matching a guest's panic.
fn text(err: &LeeError) -> String {
    format!("{err} {err:?}")
}

struct World {
    chain: Chain,
    token: AccountId,
    definition: AccountId,
    a_key: Key,
    a: AccountId,
}

impl World {
    /// The token program and a definition issuing `SUPPLY` to public A.
    fn new() -> Self {
        let mut chain = Chain::new(&[("token", methods::TOKEN_ELF)]);
        let token = chain.program("token");
        let (a_key, a) = chain.key("a");
        let (d_key, definition) = chain.key("definition");
        chain.fund(a, 1);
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

    fn supply(&self) -> u128 {
        self.chain
            .state::<Definition>(Actor::new(self.definition, self.token))
            .expect("the definition exists")
            .supply
    }

    /// The private holding of `keys` whose recorded owner is `owner`.
    fn private_holding(&self, owner: AccountId, keys: &TestPrivateKeys) -> AccountId {
        private_holding(self.token, owner, self.definition, &keys.npk(), &keys.vpk())
    }

    /// `account` at `account_id` with its membership proof, for a witness's pre-state.
    fn pre(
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

    /// A public `Transfer` of `amount` from A to `to`.
    fn transfer(&mut self, to: AccountId, amount: u128) {
        let a_actor = Actor::new(self.a, self.token);
        let msg = TokenMsg::Transfer {
            definition: self.definition,
            to,
            amount,
        };
        let actors = [a_actor, self.holding(self.a), self.holding(to)];
        let a_key = self.a_key.clone();
        self.chain
            .send(a_actor, &actors, &[&a_key], &msg)
            .expect("the public transfer applies");
    }

    /// Public `payer` moves `amount` from its public holding into the private holding of `keys`
    /// recorded to `owner`, naming it `named` (the holding itself, or an alias one of `openings`
    /// opens). `h_account` is the holding's current state, `None` if it has none. Proves and
    /// settles; returns the proof.
    #[expect(
        clippy::too_many_arguments,
        reason = "the shield's target, named at each call"
    )]
    fn shield(
        &mut self,
        payer: &Key,
        keys: &TestPrivateKeys,
        owner: AccountId,
        named: AccountId,
        openings: &[[u8; 32]],
        h_account: Option<&Account>,
        amount: u128,
    ) -> Proven {
        let h = self.private_holding(owner, keys);
        let mut witness = pda_witness(
            keys,
            (self.token, holding_seed(owner, self.definition)),
            self.pre(h, h_account),
        );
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
        let input = ProvingInput {
            public_context: PublicExecutionContext::new(
                [
                    (payer_actor, Authority::Signer),
                    (payer_holding, Authority::None),
                ],
                [payer.account()],
            ),
            private_witnesses: vec![witness],
            ..proving_input(root(payer_actor, &msg))
        };
        let simulation = Simulation {
            public_actor_states: self.chain.actor_states(&[payer_actor, payer_holding]),
            admitted_accounts: None,
        };
        let proven = prove(
            &self.chain,
            input,
            &simulation,
            |_| SenderPresentation::Canonical,
            &[payer],
        )
        .expect("the shield proves");
        self.chain
            .apply_private(&proven.tx)
            .expect("the shield settles");
        proven
    }

    /// Proves, without settling, a deshield of `amount` from the private holding of `keys`
    /// recorded to their own regular account `P` (holding state `h_account`) to `to`'s public
    /// holding. `p_account` is `P`'s current state, `None` if it has none. Nobody signs.
    fn prove_deshield(
        &self,
        keys: &TestPrivateKeys,
        h_account: &Account,
        p_account: Option<&Account>,
        to: AccountId,
        amount: u128,
    ) -> Result<Proven, LeeError> {
        let p = keys.account_id();
        let h = self.private_holding(p, keys);
        let to_holding = self.holding(to);
        let msg = TokenMsg::TransferHeld {
            definition: self.definition,
            from_holding: h,
            to,
            to_holding: to_holding.account_id,
            amount,
        };
        let input = ProvingInput {
            public_context: PublicExecutionContext::new([(to_holding, Authority::None)], []),
            private_witnesses: vec![
                regular_witness(keys, [self.token], self.pre(p, p_account)),
                pda_witness(
                    keys,
                    (self.token, holding_seed(p, self.definition)),
                    self.pre(h, Some(h_account)),
                ),
            ],
            ..proving_input(root(Actor::new(p, self.token), &msg))
        };
        // The recipient holding is admitted by its seed alone.
        let simulation = Simulation {
            public_actor_states: self.chain.actor_states(&[to_holding]),
            admitted_accounts: Some(BTreeSet::new()),
        };
        let present = move |actor: Actor| {
            if actor.account_id == h {
                SenderPresentation::Blinded(HOLDING_SENDER)
            } else {
                SenderPresentation::Canonical
            }
        };
        prove(&self.chain, input, &simulation, present, &[])
    }
}

/// A world where public A has shielded `SHIELDED` into the private holding of `keys` recorded to
/// their regular account. Returns the holding's state.
fn shielded_world(keys: &TestPrivateKeys) -> (World, Account) {
    let mut w = World::new();
    let p = keys.account_id();
    let h = w.private_holding(p, keys);
    let a_key = w.a_key.clone();
    let shield = w.shield(&a_key, keys, p, h, &[], None, SHIELDED);
    let (h_account, holding) = holding_post(&shield.output, w.token, keys);
    assert_eq!(holding.balance, SHIELDED);
    (w, h_account)
}

#[test]
fn shield_moves_a_public_balance_to_a_private_holding() {
    let keys = private_keys(11);
    let p = keys.account_id();
    let mut w = World::new();
    let h = w.private_holding(p, &keys);
    // The helper names the address the circuit gives the holding's witness.
    let witness = pda_witness(&keys, (w.token, holding_seed(p, w.definition)), None);
    assert_eq!(witness.account_id(), h);

    let a_key = w.a_key.clone();
    let shield = w.shield(&a_key, &keys, p, h, &[], None, SHIELDED);
    let (h_account, holding) = holding_post(&shield.output, w.token, &keys);
    assert_eq!(
        (holding.owner, holding.definition, holding.balance),
        (p, w.definition, SHIELDED)
    );
    assert!(w.chain.membership(h, &h_account).is_some());
    assert_eq!(w.balance(w.a), Some(SUPPLY - SHIELDED));
    assert_eq!(w.balance(p), None, "the owner has no public holding");
    assert!(
        !w.chain.account_exists(h),
        "the holding is not a public account"
    );
    assert_eq!(w.supply(), SUPPLY);
}

#[test]
fn a_second_shield_tops_up() {
    let keys = private_keys(12);
    let p = keys.account_id();
    let (mut w, h_account) = shielded_world(&keys);
    let h = w.private_holding(p, &keys);
    let a_key = w.a_key.clone();
    let top_up = w.shield(&a_key, &keys, p, h, &[], Some(&h_account), TOP_UP);
    assert_eq!(
        holding_post(&top_up.output, w.token, &keys).1.balance,
        SHIELDED + TOP_UP
    );
    assert_eq!(w.balance(w.a), Some(SUPPLY - SHIELDED - TOP_UP));
    assert_eq!(w.supply(), SUPPLY);
}

#[test]
fn deshield_pays_a_fresh_account_that_does_not_exist() {
    let keys = private_keys(13);
    let (mut w, h_account) = shielded_world(&keys);
    let (_, fresh) = w.chain.key("fresh");
    assert!(!w.chain.account_exists(fresh));

    let deshield = w
        .prove_deshield(&keys, &h_account, None, fresh, DESHIELDED)
        .expect("the deshield proves");
    assert!(deshield.tx.message().nonces.is_empty(), "no public signer");
    w.chain
        .apply_private(&deshield.tx)
        .expect("the deshield settles");

    assert_eq!(w.balance(fresh), Some(DESHIELDED));
    assert_eq!(
        holding_post(&deshield.output, w.token, &keys).1.balance,
        SHIELDED - DESHIELDED
    );
    assert!(
        !w.chain.account_exists(fresh),
        "the fresh account itself is still absent"
    );
    assert_eq!(w.balance(w.a), Some(SUPPLY - SHIELDED));
    assert_eq!(w.supply(), SUPPLY);
}

/// The fresh account moves what the deshield paid it back to the holder's key set, to a fresh
/// owner alias and holding alias.
#[test]
fn reshield_from_a_public_account_to_a_private_holding() {
    let keys = private_keys(14);
    let p = keys.account_id();
    let (mut w, h_account) = shielded_world(&keys);
    let (f_key, f) = w.chain.key("one-time");
    let deshield = w
        .prove_deshield(&keys, &h_account, None, f, DESHIELDED)
        .expect("the deshield proves");
    w.chain
        .apply_private(&deshield.tx)
        .expect("the deshield settles");
    assert_eq!(w.balance(f), Some(DESHIELDED));

    let owner = p.blinded(&OWNER_ALIAS);
    let named = w.private_holding(owner, &keys).blinded(&HOLDING_ALIAS);
    let reshield = w.shield(
        &f_key,
        &keys,
        owner,
        named,
        &[HOLDING_ALIAS],
        None,
        DESHIELDED,
    );
    let (_, holding) = holding_post(&reshield.output, w.token, &keys);
    assert_eq!(
        (holding.owner, holding.definition, holding.balance),
        (owner, w.definition, DESHIELDED)
    );
    assert_eq!(w.balance(f), Some(0));
    assert_eq!(
        holding_post(&deshield.output, w.token, &keys).1.balance,
        SHIELDED - DESHIELDED
    );
    assert_eq!(w.balance(w.a), Some(SUPPLY - SHIELDED));
    assert_eq!(w.supply(), SUPPLY);
}

#[test]
fn a_replayed_deshield_is_refused() {
    let keys = private_keys(15);
    let (mut w, h_account) = shielded_world(&keys);
    let (_, fresh) = w.chain.key("fresh");
    let deshield = w
        .prove_deshield(&keys, &h_account, None, fresh, DESHIELDED)
        .expect("the deshield proves");
    w.chain
        .apply_private(&deshield.tx)
        .expect("the deshield settles");

    let replay = w
        .chain
        .apply_private(&deshield.tx)
        .expect_err("a replay is refused");
    assert!(text(&replay).contains("already seen"), "{replay:?}");
    assert_eq!(w.balance(fresh), Some(DESHIELDED));
    assert_eq!(w.balance(w.a), Some(SUPPLY - SHIELDED));
    assert_eq!(w.supply(), SUPPLY);
}

/// After a deshield settles, a new proof from the holding's old state is refused by the old
/// state's spent nullifier. The owner's state is the current one, and the amount differs, so the
/// holding's nullifier is the only thing spent before.
#[test]
fn a_spent_pre_state_is_refused() {
    let keys = private_keys(16);
    let (mut w, h_account) = shielded_world(&keys);
    let (_, fresh) = w.chain.key("fresh");
    let first = w
        .prove_deshield(&keys, &h_account, None, fresh, DESHIELDED)
        .expect("the deshield proves");
    w.chain
        .apply_private(&first.tx)
        .expect("the deshield settles");

    let p_account = owner_post(&first.output, &keys);
    let stale = w
        .prove_deshield(&keys, &h_account, Some(&p_account), fresh, 10)
        .expect("a proof from the old state still proves");
    let refused = w
        .chain
        .apply_private(&stale.tx)
        .expect_err("the spent state is refused");
    assert!(
        text(&refused).contains("Nullifier already seen"),
        "{refused:?}"
    );
    assert_eq!(w.balance(fresh), Some(DESHIELDED));
    assert_eq!(
        holding_post(&first.output, w.token, &keys).1.balance,
        SHIELDED - DESHIELDED
    );
    assert_eq!(w.supply(), SUPPLY);
}

/// Two deshields proved from one pre-state cannot both settle: the first spends it, the second is
/// refused. Spends from one holding are sequenced.
#[test]
fn two_deshields_from_one_holding_must_be_sequenced() {
    let keys = private_keys(17);
    let (mut w, h_account) = shielded_world(&keys);
    let (_, first_to) = w.chain.key("first");
    let (_, second_to) = w.chain.key("second");
    let first = w
        .prove_deshield(&keys, &h_account, None, first_to, DESHIELDED)
        .expect("the first deshield proves");
    let second = w
        .prove_deshield(&keys, &h_account, None, second_to, 100)
        .expect("the second deshield proves");

    w.chain
        .apply_private(&first.tx)
        .expect("the first deshield settles");
    let refused = w
        .chain
        .apply_private(&second.tx)
        .expect_err("the second, from the same pre-state, is refused");
    assert!(text(&refused).contains("already seen"), "{refused:?}");

    assert_eq!(w.balance(first_to), Some(DESHIELDED));
    assert_eq!(w.balance(second_to), None);
    assert_eq!(
        holding_post(&first.output, w.token, &keys).1.balance,
        SHIELDED - DESHIELDED
    );
    assert_eq!(w.balance(w.a), Some(SUPPLY - SHIELDED));
    assert_eq!(w.supply(), SUPPLY);
}

/// A deshield proof binds nothing about the recipient's state, the time or the latest commitment
/// root: it settles after public transfers, two days of clock, a public credit into the recipient
/// and two other shields.
#[test]
fn an_old_proof_settles_after_time_and_state_move() {
    const EARLIER: u128 = 77;
    let keys = private_keys(18);
    let (mut w, h_account) = shielded_world(&keys);
    let (_, b) = w.chain.key("b");
    let (_, recipient) = w.chain.key("recipient");
    let deshield = w
        .prove_deshield(&keys, &h_account, None, recipient, DESHIELDED)
        .expect("the deshield proves");
    let proved_at = w.chain.block();

    w.transfer(b, 10);
    w.transfer(b, 5);
    w.chain.set_now_ms(2 * DAY_MS);
    w.transfer(recipient, EARLIER);
    let a_key = w.a_key.clone();
    for (tag, amount) in [(61, 20), (62, 30)] {
        let other = private_keys(tag);
        let owner = other.account_id();
        let h = w.private_holding(owner, &other);
        w.shield(&a_key, &other, owner, h, &[], None, amount);
    }
    assert!(w.chain.block() > proved_at);

    w.chain
        .apply_private(&deshield.tx)
        .expect("the old proof settles");
    assert_eq!(w.balance(recipient), Some(EARLIER + DESHIELDED));
    assert_eq!(
        holding_post(&deshield.output, w.token, &keys).1.balance,
        SHIELDED - DESHIELDED
    );
    assert_eq!(w.balance(b), Some(15));
    assert_eq!(
        w.balance(w.a),
        Some(SUPPLY - SHIELDED - 15 - EARLIER - 20 - 30)
    );
    assert_eq!(w.supply(), SUPPLY);
}

/// A deshield of `amount` is refused while proving with `needle` in its error; nothing moves and
/// the holding's state is unchanged: its commitment is still in state, and a valid deshield from
/// it still proves and settles.
fn deshield_is_refused(tag: u8, amount: u128, needle: &str) {
    let keys = private_keys(tag);
    let p = keys.account_id();
    let (mut w, h_account) = shielded_world(&keys);
    let (_, fresh) = w.chain.key("fresh");

    let Err(err) = w.prove_deshield(&keys, &h_account, None, fresh, amount) else {
        panic!("a deshield of {amount} proves");
    };
    assert!(text(&err).contains(needle), "{err:?}");
    assert_eq!(w.balance(fresh), None);
    assert_eq!(w.balance(w.a), Some(SUPPLY - SHIELDED));
    assert_eq!(w.supply(), SUPPLY);

    let h = w.private_holding(p, &keys);
    assert!(w.chain.membership(h, &h_account).is_some());
    let spend = w
        .prove_deshield(&keys, &h_account, None, fresh, DESHIELDED)
        .expect("the unchanged holding still proves a deshield");
    w.chain.apply_private(&spend.tx).expect("and it settles");
    assert_eq!(
        holding_post(&spend.output, w.token, &keys).1.balance,
        SHIELDED - DESHIELDED
    );
    assert_eq!(w.balance(fresh), Some(DESHIELDED));
    assert_eq!(w.supply(), SUPPLY);
}

#[test]
fn a_deshield_of_zero_is_refused() {
    deshield_is_refused(21, 0, "token: ZeroAmount");
}

#[test]
fn a_deshield_above_the_balance_is_refused() {
    deshield_is_refused(22, SHIELDED + 1, "token: InsufficientBalance");
}

#[test]
fn a_deshield_of_u128_max_is_refused() {
    deshield_is_refused(23, u128::MAX, "token: InsufficientBalance");
}
