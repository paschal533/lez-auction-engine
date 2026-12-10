//! Private token holdings: `TokenMsg::TransferHeld` and `DebitAction::TransferTo` on the in-process
//! chain. Shield, top-up, deshield and reshield, and the refusals that keep a private balance
//! whole. Every test checks both sides of the move and that the definition's supply is unchanged.
//!
//! Run with `RISC0_DEV_MODE=1`: the privacy circuit and the guests execute and settlement really
//! runs, but every proof is a dev-mode receipt.
//!
//! Shape (`docs/spikes/S11.md`): a holder's key set gives a regular private account `P`, the owner,
//! which authorises a debit inside the proof, and the token program's private PDA `H` bound to
//! `holding_seed(owner, definition)`, the holding. A shield is signed by a public payer; a deshield
//! is rooted at `(P, T)` and has no public signer.

use harness::private_tokens::{
    PrivateTokens, SUPPLY, holding_post, owner_post, private_keys, spender, text,
};
use lee::{Account, Actor, SenderPresentation, test_utils::TestPrivateKeys};
use token_core::holding_seed;

/// What public A shields first, and what a second shield adds.
const SHIELDED: u128 = 400;
const TOP_UP: u128 = 100;
/// What a deshield moves.
const DESHIELDED: u128 = 150;
/// What a deshield from a reshielded holding moves.
const RESPENT: u128 = 100;
const DAY_MS: u64 = 86_400_000;

/// The reshield's owner and holding aliases.
const OWNER_ALIAS: [u8; 32] = [0x0A; 32];
const HOLDING_ALIAS: [u8; 32] = [0x0B; 32];

/// A world where public A has shielded `SHIELDED` into the private holding of `keys` recorded to
/// their regular account. Returns the holding's state.
fn shielded_world(keys: &TestPrivateKeys) -> (PrivateTokens, Account) {
    let mut w = PrivateTokens::deploy();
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
    let mut w = PrivateTokens::deploy();
    let h = w.private_holding(p, &keys);
    // The helper names the address the circuit gives the holding's witness.
    let witness =
        harness::private::pda_witness(&keys, (w.token, holding_seed(p, w.definition)), None);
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

/// A holding recorded to an owner alias `P.blinded(k)`, the reshield's target, is spent by its
/// owner: the deshield is rooted at `(P, T)` and presents it to the holding as `Blinded(k)`, so the
/// holding sees its recorded owner.
#[test]
fn a_reshielded_alias_holding_can_be_spent() {
    let keys = private_keys(19);
    let p = keys.account_id();
    let (mut w, h_account) = shielded_world(&keys);
    let (f_key, f) = w.chain.key("one-time");
    let deshield = w
        .prove_deshield(&keys, &h_account, None, f, DESHIELDED)
        .expect("the deshield proves");
    w.chain
        .apply_private(&deshield.tx)
        .expect("the deshield settles");
    let p_account = owner_post(&deshield.output, &keys);

    let owner = p.blinded(&OWNER_ALIAS);
    let h_alias = w.private_holding(owner, &keys);
    let reshield = w.shield(
        &f_key,
        &keys,
        owner,
        h_alias.blinded(&HOLDING_ALIAS),
        &[HOLDING_ALIAS],
        None,
        DESHIELDED,
    );
    let (alias_account, _) = holding_post(&reshield.output, w.token, &keys);

    let (_, g) = w.chain.key("payee");
    let call = w.deshield_call(&keys, owner, &alias_account, Some(&p_account), g, RESPENT);
    let present = spender(
        Actor::new(p, w.token),
        SenderPresentation::Blinded(OWNER_ALIAS),
        h_alias,
    );
    let spend = w
        .settle(call, present)
        .expect("the alias holding's owner spends it");
    let (_, holding) = holding_post(&spend.output, w.token, &keys);
    assert_eq!(
        (holding.owner, holding.balance),
        (owner, DESHIELDED - RESPENT)
    );
    assert_eq!(w.balance(g), Some(RESPENT));
    assert_eq!(w.balance(f), Some(0));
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
    let (settled, holding) = holding_post(&deshield.output, w.token, &keys);
    assert_eq!(holding.balance, SHIELDED - DESHIELDED);

    let replay = w
        .chain
        .apply_private(&deshield.tx)
        .expect_err("a replay is refused");
    assert!(text(&replay).contains("already seen"), "{replay:?}");
    assert_eq!(w.balance(fresh), Some(DESHIELDED));
    // The private balance is still the one the first deshield left: its holding state is the
    // live one.
    let h = w.private_holding(keys.account_id(), &keys);
    assert!(w.chain.membership(h, &settled).is_some());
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

    let a_key = w.a_key.clone();
    for (to, amount) in [(b, 10), (b, 5)] {
        w.transfer(&a_key, to, amount)
            .expect("the public transfer applies");
    }
    w.chain.set_now_ms(2 * DAY_MS);
    w.transfer(&a_key, recipient, EARLIER)
        .expect("the public transfer applies");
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
