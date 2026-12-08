//! Attacks on the two checks private holdings widen in the token (ADR-086): a debit is also
//! accepted from the owner a holding records, and a credit also at a receiver the holding seed
//! authorises. Each test names the refusal it expects and checks that nothing moved; the property
//! test checks that supply is conserved across the private boundary after every step.
//!
//! Run with `RISC0_DEV_MODE=1`: the privacy circuit and the guests execute and settlement really
//! runs, but every proof is a dev-mode receipt.

use std::collections::BTreeSet;

use harness::{
    Key,
    private::{pda_witness, regular_witness, root},
    private_tokens::{
        Call, PrivateTokens, Proven, SUPPLY, holding_post, owner_post, private_keys, spender, text,
    },
    world::Forward,
};
use lee::{
    Account, AccountId, Actor, BoundaryStep, SenderPresentation, error::LeeError,
    test_utils::TestPrivateKeys,
};
use lee_core::program::{PdaSeed, TransactionEvent};
use proptest::{collection::vec, prelude::*};
use token_core::{DebitAction, Holding, TokenMsg, holding_actor, holding_seed};

/// What public A shields into the attacked holding.
const SHIELDED: u128 = 400;
/// What each attack tries to move.
const TAKEN: u128 = 100;
/// An owner alias and a sender factor an attacker picks.
const OWNER_ALIAS: [u8; 32] = [0x0A; 32];
const OTHER_ALIAS: [u8; 32] = [0x0C; 32];

/// A world where public A has shielded `SHIELDED` into the private holding of `keys` recorded to
/// their regular account `P`. Returns the holding's address and state.
fn shielded_world(keys: &TestPrivateKeys) -> (PrivateTokens, AccountId, Account) {
    let mut w = PrivateTokens::deploy();
    let p = keys.account_id();
    let h = w.private_holding(p, keys);
    let a_key = w.a_key.clone();
    let shield = w.shield(&a_key, keys, p, h, &[], None, SHIELDED);
    let (h_account, _) = holding_post(&shield.output, w.token, keys);
    (w, h, h_account)
}

/// `result` failed with `needle` in its text.
fn refused_with<T>(result: Result<T, LeeError>, needle: &str) {
    match result {
        Ok(_) => panic!("expected a refusal mentioning {needle:?}, but it went through"),
        Err(err) => assert!(text(&err).contains(needle), "{needle:?} not in {err:?}"),
    }
}

/// Public A signs `TransferHeld` of `TAKEN` from its public holding to `to`, naming `to_holding`;
/// `also_signing` adds a second signer.
fn send_held(
    w: &mut PrivateTokens,
    to: AccountId,
    to_holding: AccountId,
    also_signing: Option<&Key>,
) -> Result<Vec<TransactionEvent>, LeeError> {
    let a_actor = Actor::new(w.a, w.token);
    let msg = TokenMsg::TransferHeld {
        definition: w.definition,
        from_holding: w.holding(w.a).account_id,
        to,
        to_holding,
        amount: TAKEN,
    };
    let actors = [a_actor, w.holding(w.a), Actor::new(to_holding, w.token)];
    let a_key = w.a_key.clone();
    let mut signers = vec![&a_key];
    signers.extend(also_signing);
    w.chain.send(a_actor, &actors, &signers, &msg)
}

/// A's public balance and the supply are as `shielded_world` left them.
fn public_side_unchanged(w: &PrivateTokens) {
    assert_eq!(w.balance(w.a), Some(SUPPLY - SHIELDED));
    assert_eq!(w.supply(), SUPPLY);
}

/// A credit aimed at an account that is no holding is refused at the credit check
/// (`receive_credit`, `token: WrongHolding`): an existing public account, the same account
/// signing the transaction (a signature authorises only the root call), a PDA of the token
/// program under another seed, and a regular private account whose witness is in the proof. The
/// public targets exist: an absent account that no seed admits is refused by LEZ before the token
/// runs (`UnadmittedPublicActor`), which would not reach the check.
#[test]
fn a_credit_to_an_address_that_is_not_a_holding_is_refused() {
    let keys = private_keys(31);
    let (mut w, _, _) = shielded_world(&keys);
    let (_, b) = w.chain.key("b");
    let (x_key, x) = w.chain.key("x");
    w.chain.fund(x, 1);
    let pda = AccountId::for_public_pda(&w.token, &PdaSeed::new([0x5A; 32]));
    w.chain.fund(pda, 1);

    refused_with(send_held(&mut w, b, x, None), "token: WrongHolding");
    refused_with(send_held(&mut w, b, x, Some(&x_key)), "token: WrongHolding");
    refused_with(send_held(&mut w, b, pda, None), "token: WrongHolding");
    for account in [x, pda] {
        assert_eq!(w.chain.raw_state(Actor::new(account, w.token)), None);
    }

    // A shield whose named holding is another key set's regular private account.
    let other = private_keys(32);
    let r = other.account_id();
    let a_key = w.a_key.clone();
    let mut call = w.shield_call(&a_key, &keys, b, r, &[], None, TAKEN);
    call.witnesses = vec![regular_witness(&other, [], None)];
    refused_with(
        w.settle(call, |_| SenderPresentation::Canonical),
        "token: WrongHolding",
    );

    assert_eq!(w.balance(b), None);
    public_side_unchanged(&w);
}

/// The credit names `owner` but its receiver is a holding of another owner `c`: a private PDA
/// bound to `holding_seed(c, definition)`, and `c`'s public holding, neither with token state yet
/// (the public one exists as an account, so LEZ admits it and the token's check is what refuses).
/// The credit's only seed is `owner`'s, which authorises neither (`token: WrongHolding`).
#[test]
fn a_credit_authorised_by_another_owners_holding_seed_is_refused() {
    let keys = private_keys(33);
    let p = keys.account_id();
    let mut w = PrivateTokens::deploy();
    let (_, c) = w.chain.key("c");
    let hc = w.private_holding(c, &keys);
    let a_key = w.a_key.clone();

    let mut call = w.shield_call(&a_key, &keys, p, hc, &[], None, TAKEN);
    call.witnesses = vec![w.holding_witness(&keys, c, None)];
    refused_with(
        w.settle(call, |_| SenderPresentation::Canonical),
        "token: WrongHolding",
    );
    let c_holding = w.holding(c).account_id;
    w.chain.fund(c_holding, 1);
    refused_with(send_held(&mut w, p, c_holding, None), "token: WrongHolding");

    assert_eq!(w.balance(c), None);
    assert_eq!(w.balance(w.a), Some(SUPPLY));
    assert_eq!(w.supply(), SUPPLY);
}

/// A `TransferHeld` to `b` naming a holding that belongs to `c` neither credits `c` nor `b`: it
/// is refused, as the public `Transfer` never credits anyone but its `to` (ADR-086). Shown on
/// `c`'s funded public holding and on a funded private holding recorded to another key set's
/// owner.
#[test]
fn transfer_held_into_another_owners_holding_is_refused() {
    let keys = private_keys(34);
    let (mut w, h, h_account) = shielded_world(&keys);
    let (_, b) = w.chain.key("b");
    let (_, c) = w.chain.key("c");
    let a_key = w.a_key.clone();
    w.transfer(&a_key, c, 50).expect("A pays C");

    let c_holding = w.holding(c).account_id;
    refused_with(send_held(&mut w, b, c_holding, None), "token: WrongHolding");

    let mut call = w.shield_call(&a_key, &keys, b, h, &[], None, TAKEN);
    call.witnesses = vec![w.holding_witness(&keys, keys.account_id(), Some(&h_account))];
    refused_with(
        w.settle(call, |_| SenderPresentation::Canonical),
        "token: WrongHolding",
    );

    assert_eq!(w.balance(c), Some(50));
    assert_eq!(w.balance(b), None);
    assert!(w.chain.membership(h, &h_account).is_some());
    assert_eq!(w.balance(w.a), Some(SUPPLY - SHIELDED - 50));
    assert_eq!(w.supply(), SUPPLY);
}

/// A spend of `P`'s private holding (its witness handed over) rooted at `(spender, T)`, `spender`
/// presented as `presentation`, paying `TAKEN` to `to`.
fn foreign_spend(
    w: &PrivateTokens,
    owner_keys: &TestPrivateKeys,
    h_account: &Account,
    spender_keys: &TestPrivateKeys,
    presentation: SenderPresentation,
    to: AccountId,
) -> Result<Proven, LeeError> {
    let p = owner_keys.account_id();
    let mut call = w.deshield_call(owner_keys, p, h_account, None, to, TAKEN);
    let spender_actor = Actor::new(spender_keys.account_id(), w.token);
    call.root = root(
        spender_actor,
        &TokenMsg::TransferHeld {
            definition: w.definition,
            from_holding: w.private_holding(p, owner_keys),
            to,
            to_holding: w.holding(to).account_id,
            amount: TAKEN,
        },
    );
    call.witnesses = vec![
        w.owner_witness(spender_keys, None),
        w.holding_witness(owner_keys, p, Some(h_account)),
    ];
    w.prove(
        call,
        spender(
            spender_actor,
            presentation,
            w.private_holding(p, owner_keys),
        ),
    )
}

/// Another key set `Q` that holds the holding's witness, so it can reach the holding, still
/// cannot debit it: the holding records `P` (`is_recorded_owner`, `token: NotHoldingOwner`),
/// whether `Q` presents itself canonically, blinded, or as a public signer.
#[test]
fn only_the_recorded_owner_debits_a_private_holding() {
    let keys = private_keys(35);
    let p = keys.account_id();
    let (mut w, h, h_account) = shielded_world(&keys);
    let (_, fresh) = w.chain.key("fresh");
    let q = private_keys(36);
    for presentation in [
        SenderPresentation::Canonical,
        SenderPresentation::Blinded(OTHER_ALIAS),
    ] {
        refused_with(
            foreign_spend(&w, &keys, &h_account, &q, presentation, fresh),
            "token: NotHoldingOwner",
        );
    }

    // A public signer B whose proof carries the holding's witness.
    let (b_key, b) = w.chain.key("b");
    w.chain.fund(b, 1);
    let b_actor = Actor::new(b, w.token);
    let to_holding = w.holding(fresh);
    let call = Call {
        root: root(
            b_actor,
            &TokenMsg::TransferHeld {
                definition: w.definition,
                from_holding: h,
                to: fresh,
                to_holding: to_holding.account_id,
                amount: TAKEN,
            },
        ),
        public: vec![b_actor, to_holding],
        signers: vec![&b_key],
        witnesses: vec![w.holding_witness(&keys, p, Some(&h_account))],
        admitted: None,
    };
    refused_with(
        w.settle(call, spender(b_actor, SenderPresentation::Canonical, h)),
        "token: NotHoldingOwner",
    );

    assert_eq!(w.balance(fresh), None);
    assert!(w.chain.membership(h, &h_account).is_some());
    public_side_unchanged(&w);
}

/// A holding of a second definition `D2`, recorded to the right owner, cannot be debited by a
/// message that names the first definition (`is_recorded_owner` and `is_holding_owner` both
/// compare the definition; `token: NotHoldingOwner`): `P`'s private `D2` holding, and A's public
/// `D2` holding.
#[test]
fn a_holding_of_another_definition_cannot_be_debited_as_this_one() {
    let keys = private_keys(37);
    let p = keys.account_id();
    let mut w = PrivateTokens::deploy();
    let d1 = w.definition;
    let d2 = w.new_definition("second definition", SUPPLY);
    let (_, fresh) = w.chain.key("fresh");
    let a_key = w.a_key.clone();

    // Shield D2 into P's private D2 holding.
    w.definition = d2;
    let h2 = w.private_holding(p, &keys);
    let shield = w.shield(&a_key, &keys, p, h2, &[], None, SHIELDED);
    let (h2_account, _) = holding_post(&shield.output, w.token, &keys);
    let call = w.deshield_call(&keys, p, &h2_account, None, fresh, TAKEN);
    w.definition = d1;

    // The same spend, its message naming D1.
    let mut call = call;
    let to_holding = holding_actor(w.token, fresh, d1);
    call.root = root(
        Actor::new(p, w.token),
        &TokenMsg::TransferHeld {
            definition: d1,
            from_holding: h2,
            to: fresh,
            to_holding: to_holding.account_id,
            amount: TAKEN,
        },
    );
    call.public = vec![to_holding];
    let present = spender(Actor::new(p, w.token), SenderPresentation::Canonical, h2);
    refused_with(w.settle(call, present), "token: NotHoldingOwner");

    // A's public D2 holding, named as a D1 holding.
    let (_, b) = w.chain.key("b");
    let a_actor = Actor::new(w.a, w.token);
    let a_d2 = holding_actor(w.token, w.a, d2);
    let b_holding = w.holding(b);
    let msg = TokenMsg::TransferHeld {
        definition: d1,
        from_holding: a_d2.account_id,
        to: b,
        to_holding: b_holding.account_id,
        amount: TAKEN,
    };
    refused_with(
        w.chain
            .send(a_actor, &[a_actor, a_d2, b_holding], &[&a_key], &msg),
        "token: NotHoldingOwner",
    );

    assert_eq!(holding_balance(&w, fresh, d1), None);
    assert_eq!(holding_balance(&w, b, d1), None);
    assert_eq!(holding_balance(&w, w.a, d2), Some(SUPPLY - SHIELDED));
    assert!(w.chain.membership(h2, &h2_account).is_some());
    assert_eq!(w.balance(w.a), Some(SUPPLY));
    assert_eq!(w.supply(), SUPPLY);
}

fn holding_balance(w: &PrivateTokens, owner: AccountId, definition: AccountId) -> Option<u128> {
    w.chain
        .state::<Holding>(holding_actor(w.token, owner, definition))
        .map(|holding| holding.balance)
}

/// A `Debit` that does not come from the token program is refused even when its sender sits at
/// the recorded owner's account (`is_recorded_owner` requires `from_own_program`;
/// `token: NotHoldingOwner`): a relay at `P`'s account inside a proof, a relay at A's account in
/// public, and a root `Debit` at the private holding.
#[test]
fn a_debit_from_outside_the_token_program_is_refused() {
    let keys = private_keys(38);
    let p = keys.account_id();
    let (mut w, h, h_account) = shielded_world(&keys);
    let relay = w.chain.program("relay");
    let (_, fresh) = w.chain.key("fresh");
    let to_holding = w.holding(fresh);
    let debit = TokenMsg::Debit {
        definition: w.definition,
        action: DebitAction::TransferTo {
            to: fresh,
            holding: to_holding.account_id,
            amount: TAKEN,
        },
    };

    // A relay at P's account forwards the debit to P's private holding.
    let p_relay = Actor::new(p, relay);
    let call = Call {
        root: root(p_relay, &Forward::new(Actor::new(h, w.token), &debit)),
        public: vec![to_holding],
        signers: Vec::new(),
        witnesses: vec![
            regular_witness(&keys, [relay], None),
            w.holding_witness(&keys, p, Some(&h_account)),
        ],
        admitted: Some(BTreeSet::new()),
    };
    refused_with(
        w.settle(call, spender(p_relay, SenderPresentation::Canonical, h)),
        "token: NotHoldingOwner",
    );

    // A root debit at the private holding.
    let call = Call {
        root: root(Actor::new(h, w.token), &debit),
        public: vec![to_holding],
        signers: Vec::new(),
        witnesses: vec![w.holding_witness(&keys, p, Some(&h_account))],
        admitted: Some(BTreeSet::new()),
    };
    refused_with(
        w.settle(call, |_| SenderPresentation::Canonical),
        "token: NotHoldingOwner",
    );

    // A relay at A's account forwards the debit to A's public holding, which records A.
    let a_relay = Actor::new(w.a, relay);
    let a_holding = w.holding(w.a);
    refused_with(
        w.chain.send(
            a_relay,
            &[a_relay, a_holding, to_holding],
            &[],
            &Forward::new(a_holding, &debit),
        ),
        "token: NotHoldingOwner",
    );

    assert_eq!(w.balance(fresh), None);
    assert!(w.chain.membership(h, &h_account).is_some());
    public_side_unchanged(&w);
}

/// A `TransferHeld` that debits and credits the same holding is refused as a payment to itself
/// (`token: SelfTransfer`): A's public holding, `P`'s private holding, and a holding recorded to
/// an owner alias `P.blinded(k)` (the reshield's target), whose owner the proxy at `P` cannot
/// recognise, so the holding itself refuses.
#[test]
fn transfer_held_to_its_own_holding_is_refused() {
    let keys = private_keys(39);
    let p = keys.account_id();
    let (mut w, h, h_account) = shielded_world(&keys);

    let (a, a_holding) = (w.a, w.holding(w.a).account_id);
    refused_with(send_held(&mut w, a, a_holding, None), "token: SelfTransfer");

    let p_actor = Actor::new(p, w.token);
    let own = TokenMsg::TransferHeld {
        definition: w.definition,
        from_holding: h,
        to: p,
        to_holding: h,
        amount: TAKEN,
    };
    let call = Call {
        root: root(p_actor, &own),
        public: Vec::new(),
        signers: Vec::new(),
        witnesses: vec![
            w.owner_witness(&keys, None),
            w.holding_witness(&keys, p, Some(&h_account)),
        ],
        admitted: Some(BTreeSet::new()),
    };
    refused_with(
        w.settle(call, spender(p_actor, SenderPresentation::Canonical, h)),
        "token: SelfTransfer",
    );

    // A holding recorded to the alias, then a transfer from it to the alias at the same holding.
    let alias = p.blinded(&OWNER_ALIAS);
    let h_alias = w.private_holding(alias, &keys);
    let a_key = w.a_key.clone();
    let shield = w.shield(&a_key, &keys, alias, h_alias, &[], None, SHIELDED);
    let (alias_account, _) = holding_post(&shield.output, w.token, &keys);
    let call = Call {
        root: root(
            p_actor,
            &TokenMsg::TransferHeld {
                definition: w.definition,
                from_holding: h_alias,
                to: alias,
                to_holding: h_alias,
                amount: TAKEN,
            },
        ),
        public: Vec::new(),
        signers: Vec::new(),
        witnesses: vec![
            w.owner_witness(&keys, None),
            w.holding_witness(&keys, alias, Some(&alias_account)),
        ],
        admitted: Some(BTreeSet::new()),
    };
    let present = spender(p_actor, SenderPresentation::Blinded(OWNER_ALIAS), h_alias);
    refused_with(w.settle(call, present), "token: SelfTransfer");

    assert!(w.chain.membership(h, &h_account).is_some());
    assert!(w.chain.membership(h_alias, &alias_account).is_some());
    assert_eq!(w.balance(w.a), Some(SUPPLY - SHIELDED - SHIELDED));
    assert_eq!(w.supply(), SUPPLY);
}

/// A private PDA of the token program bound to `P`'s holding seed but never credited has no
/// state, so it records no owner (`is_recorded_owner` decodes nothing; `token: NotHoldingOwner`).
#[test]
fn an_uninitialised_private_pda_cannot_be_debited() {
    let keys = private_keys(40);
    let p = keys.account_id();
    let mut w = PrivateTokens::deploy();
    let h = w.private_holding(p, &keys);
    let (_, fresh) = w.chain.key("fresh");
    let to_holding = w.holding(fresh);
    let p_actor = Actor::new(p, w.token);
    let call = Call {
        root: root(
            p_actor,
            &TokenMsg::TransferHeld {
                definition: w.definition,
                from_holding: h,
                to: fresh,
                to_holding: to_holding.account_id,
                amount: TAKEN,
            },
        ),
        public: vec![to_holding],
        signers: Vec::new(),
        witnesses: vec![
            w.owner_witness(&keys, None),
            w.holding_witness(&keys, p, None),
        ],
        admitted: Some(BTreeSet::new()),
    };
    refused_with(
        w.settle(call, spender(p_actor, SenderPresentation::Canonical, h)),
        "token: NotHoldingOwner",
    );
    assert_eq!(w.balance(fresh), None);
    assert_eq!(w.balance(w.a), Some(SUPPLY));
    assert_eq!(w.supply(), SUPPLY);
}

/// An authorisation that does not come from the token program's holding seed does not admit a
/// credit. A root `Credit` whose receiver its signature authorises (public X at `(X, T)`), and
/// one whose receiver a private owner's authorisation key authorises (`(P, T)` in a proof), pass
/// the receiver check and are refused as foreign (`token: ForeignCredit`); a root `Credit` at a
/// private holding has no authorisation at all (`token: WrongHolding`).
#[test]
fn a_credit_with_an_authorisation_the_token_did_not_grant_is_refused() {
    let keys = private_keys(41);
    let p = keys.account_id();
    let (mut w, h, h_account) = shielded_world(&keys);
    let (x_key, x) = w.chain.key("x");
    w.chain.fund(x, 1);
    let x_actor = Actor::new(x, w.token);
    let definition = w.definition;
    let credit = move |owner| TokenMsg::Credit {
        owner,
        definition,
        amount: TAKEN,
    };
    refused_with(
        w.chain.send(x_actor, &[x_actor], &[&x_key], &credit(x)),
        "token: ForeignCredit",
    );

    let p_actor = Actor::new(p, w.token);
    let call = Call {
        root: root(p_actor, &credit(p)),
        public: Vec::new(),
        signers: Vec::new(),
        witnesses: vec![w.owner_witness(&keys, None)],
        admitted: Some(BTreeSet::new()),
    };
    refused_with(
        w.settle(call, |_| SenderPresentation::Canonical),
        "token: ForeignCredit",
    );

    let call = Call {
        root: root(Actor::new(h, w.token), &credit(p)),
        public: Vec::new(),
        signers: Vec::new(),
        witnesses: vec![pda_witness(
            &keys,
            (w.token, holding_seed(p, w.definition)),
            w.pre(h, Some(&h_account)),
        )],
        admitted: Some(BTreeSet::new()),
    };
    refused_with(
        w.settle(call, |_| SenderPresentation::Canonical),
        "token: WrongHolding",
    );

    assert_eq!(w.chain.raw_state(x_actor), None);
    assert!(w.chain.membership(h, &h_account).is_some());
    public_side_unchanged(&w);
}

/// The credits a shield and a deshield send carry no grant and exactly the holding seed of the
/// message's own owner and definition (`credit_at`): the boundary records both.
#[test]
fn a_credit_carries_only_its_holding_seed() {
    let keys = private_keys(42);
    let p = keys.account_id();
    let mut w = PrivateTokens::deploy();
    let h = w.private_holding(p, &keys);
    let a_key = w.a_key.clone();
    let shield = w.shield(&a_key, &keys, p, h, &[], None, SHIELDED);
    let (h_account, _) = holding_post(&shield.output, w.token, &keys);
    let (_, fresh) = w.chain.key("fresh");
    let deshield = w
        .prove_deshield(&keys, &h_account, None, fresh, TAKEN)
        .expect("the deshield proves");

    for (proven, to, owner) in [
        (&shield, Actor::new(h, w.token), p),
        (&deshield, w.holding(fresh), fresh),
    ] {
        let credits: Vec<_> = proven
            .tx
            .message()
            .execution
            .boundary
            .iter()
            .filter_map(|step| match step {
                BoundaryStep::PublicToPrivate(delivery)
                | BoundaryStep::PrivateToPublic(delivery) => {
                    (delivery.envelope.to == to).then_some(delivery)
                }
                BoundaryStep::EndPrivateSubtree | BoundaryStep::EndPublicSubtree => None,
            })
            .collect();
        let [credit] = credits.as_slice() else {
            panic!("{} credits cross into {to:?}, not one", credits.len());
        };
        assert!(credit.grants.is_empty(), "{:?}", credit.grants);
        assert_eq!(
            credit.pda_seeds,
            BTreeSet::from([holding_seed(owner, w.definition)])
        );
    }
}

/// One step of the conservation property, over two owners `i` in {0, 1}: owner `i` has a public
/// account (A, B) and a key set whose regular account owns a private holding.
#[derive(Debug, Clone)]
enum Step {
    /// Public account `from` pays the other public account.
    Pay { from: usize, amount: u128 },
    /// Public account `owner` shields into its own key set's holding.
    Shield { owner: usize, amount: u128 },
    /// Key set `owner`'s holding pays public account `to`.
    Deshield {
        owner: usize,
        to: usize,
        amount: u128,
    },
    /// Public account `from` shields into a fresh alias holding of key set `owner`.
    Reshield {
        from: usize,
        owner: usize,
        amount: u128,
    },
}

fn step() -> impl Strategy<Value = Step> {
    let owner = 0..2_usize;
    let amount = 0..=600_u128;
    prop_oneof![
        (owner.clone(), amount.clone()).prop_map(|(from, amount)| Step::Pay { from, amount }),
        (owner.clone(), amount.clone()).prop_map(|(owner, amount)| Step::Shield { owner, amount }),
        (owner.clone(), owner.clone(), amount.clone())
            .prop_map(|(owner, to, amount)| Step::Deshield { owner, to, amount }),
        (owner.clone(), owner, amount).prop_map(|(from, owner, amount)| Step::Reshield {
            from,
            owner,
            amount
        }),
    ]
}

/// A private holding the model tracks: its key set, recorded owner, address and live state.
struct Tracked {
    keys: usize,
    owner: AccountId,
    address: AccountId,
    state: Option<Account>,
}

impl Tracked {
    fn balance(&self, token: AccountId) -> u128 {
        self.state.as_ref().map_or(0, |account| {
            let state = account
                .data
                .actor_states
                .get(&token)
                .expect("a token state");
            Holding::decode(state.as_ref()).expect("a holding").balance
        })
    }
}

/// The world, the owners' public keys and key sets, the owners' regular accounts' states, and the
/// tracked holdings (the two primary ones first).
struct Model {
    w: PrivateTokens,
    public: [Key; 2],
    keys: [TestPrivateKeys; 2],
    regular: [Option<Account>; 2],
    held: Vec<Tracked>,
    reshields: u8,
}

impl Model {
    fn new() -> Self {
        let mut w = PrivateTokens::deploy();
        let (b_key, b) = w.chain.key("b");
        w.chain.fund(b, 1);
        let keys = [private_keys(51), private_keys(52)];
        let held = keys
            .iter()
            .enumerate()
            .map(|(index, set)| Tracked {
                keys: index,
                owner: set.account_id(),
                address: w.private_holding(set.account_id(), set),
                state: None,
            })
            .collect();
        let public = [w.a_key.clone(), b_key];
        Self {
            w,
            public,
            keys,
            regular: [None, None],
            held,
            reshields: 0,
        }
    }

    fn public_account(&self, index: usize) -> AccountId {
        self.public.get(index).expect("two owners").account()
    }

    /// Shields `amount` from public `from` into tracked holding `slot`; adopts the post-state if
    /// it settles.
    fn shield_into(
        &mut self,
        from: usize,
        slot: usize,
        openings: &[[u8; 32]],
        named: AccountId,
        amount: u128,
    ) {
        let payer = self.public.get(from).expect("two owners").clone();
        let target = self.held.get(slot).expect("a tracked holding");
        let keys = self.keys.get(target.keys).expect("two key sets");
        let call = self.w.shield_call(
            &payer,
            keys,
            target.owner,
            named,
            openings,
            target.state.as_ref(),
            amount,
        );
        if let Ok(proven) = self.w.settle(call, |_| SenderPresentation::Canonical) {
            let (account, _) = holding_post(&proven.output, self.w.token, keys);
            self.held.get_mut(slot).expect("a tracked holding").state = Some(account);
        }
    }

    fn apply(&mut self, step: &Step) {
        match *step {
            Step::Pay { from, amount } => {
                let payer = self.public.get(from).expect("two owners").clone();
                let to = self.public_account(usize::from(from == 0));
                // A refused payment changes nothing; the property is checked either way.
                let _ = self.w.transfer(&payer, to, amount);
            }
            Step::Shield { owner, amount } => {
                let named = self.held.get(owner).expect("a primary holding").address;
                self.shield_into(owner, owner, &[], named, amount);
            }
            Step::Deshield { owner, to, amount } => {
                let target = self.held.get(owner).expect("a primary holding");
                let Some(h_account) = target.state.clone() else {
                    return;
                };
                let keys = self.keys.get(owner).expect("two key sets");
                let regular = self.regular.get(owner).expect("two key sets").clone();
                let to = self.public_account(to);
                if let Ok(proven) =
                    self.w
                        .prove_deshield(keys, &h_account, regular.as_ref(), to, amount)
                    && self.w.chain.apply_private(&proven.tx).is_ok()
                {
                    let (account, _) = holding_post(&proven.output, self.w.token, keys);
                    let regular_post = owner_post(&proven.output, keys);
                    self.held.get_mut(owner).expect("a primary holding").state = Some(account);
                    *self.regular.get_mut(owner).expect("two key sets") = Some(regular_post);
                }
            }
            Step::Reshield {
                from,
                owner,
                amount,
            } => {
                self.reshields = self.reshields.checked_add(1).expect("few reshields");
                let set = self.keys.get(owner).expect("two key sets");
                let alias = set.account_id().blinded(&[self.reshields; 32]);
                let address = self.w.private_holding(alias, set);
                let opening = [self.reshields.wrapping_add(0x80); 32];
                self.held.push(Tracked {
                    keys: owner,
                    owner: alias,
                    address,
                    state: None,
                });
                let slot = self.held.len().checked_sub(1).expect("just pushed");
                self.shield_into(from, slot, &[opening], address.blinded(&opening), amount);
            }
        }
    }

    /// Public balances plus decrypted private balances equal the supply, which is still
    /// `SUPPLY`; every tracked private state is the live one.
    fn check(&self) {
        let token = self.w.token;
        let public = (0..2).try_fold(0_u128, |sum, index| {
            sum.checked_add(self.w.balance(self.public_account(index)).unwrap_or(0))
        });
        let private = self
            .held
            .iter()
            .try_fold(0_u128, |sum, held| sum.checked_add(held.balance(token)));
        let total = public
            .zip(private)
            .and_then(|(public, private)| public.checked_add(private));
        assert_eq!(
            total,
            Some(SUPPLY),
            "public {public:?} + private {private:?}"
        );
        assert_eq!(self.w.supply(), SUPPLY);
        for held in &self.held {
            if let Some(state) = &held.state {
                assert!(self.w.chain.membership(held.address, state).is_some());
            }
        }
    }
}

proptest! {
    // Every private step is a dev-mode proof of one or two segments of 2^20 cycles (S11): eight
    // sequences of up to six steps keep the run to a few minutes and its memory to one proof at a
    // time. Failures are not persisted to a regressions file.
    #![proptest_config(ProptestConfig {
        cases: 8,
        max_shrink_iters: 32,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn supply_is_conserved_across_the_boundary(steps in vec(step(), 1..=6)) {
        let mut model = Model::new();
        model.check();
        for step in &steps {
            model.apply(step);
            model.check();
        }
    }
}
