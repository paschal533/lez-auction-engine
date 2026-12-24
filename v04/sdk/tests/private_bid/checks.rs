//! What a finished flow must leave: nothing on `F`, nothing waiting at the alias, the private
//! balances and receipts that follow from the bid, the engine invariants; that no transaction of
//! the flow names the holder or either private account; and that what came back can be spent with
//! the key sets alone.

use harness::{
    invariants,
    private::fee_inbox,
    private_wallet::{Call, Fee, Role, names},
};
use lee::{AccountId, Actor};
use sdk::private::{Asset, Completed, Flight, FlowState, Held, Receipt};
use upstream_token_core::Message;

use crate::{
    DESHIELDED, DESHIELDED_NATIVE,
    bench::{Bench, SHIELDED, SHIELDED_NATIVE},
    driver::{BID_RESERVE, INBOX_FEE, OPEN_RESERVE, Payer, Sent, fresh},
};

/// The receipt of `asset`; there is exactly one.
pub fn receipt(completed: &Completed, asset: Asset) -> &Receipt {
    let found: Vec<&Receipt> = completed
        .receipts
        .iter()
        .filter(|r| r.asset == asset)
        .collect();
    let [one] = found.as_slice() else {
        panic!("{} receipts of {asset:?}, not one", found.len());
    };
    one
}

/// `from` less `amount`, which it covers.
fn less(from: u128, amount: u128) -> u128 {
    from.checked_sub(amount).expect("covered")
}

/// The end of a flow whose bid paid `paid` and received `received`, after `proofs` proofs that each
/// paid [`INBOX_FEE`]: nothing is left and the flow is released; `P` holds the stablecoin it
/// shielded less `paid`, and its native money less every fee; `Q` holds the collateral; the
/// receipts say the same; the engine invariants hold.
pub fn end(
    b: &Bench,
    state: &FlowState,
    completed: &Completed,
    (paid, received): (u128, u128),
    proofs: u128,
) {
    let held = b.held(state);
    assert_eq!(held, Held::default(), "nothing is left");
    assert_eq!(
        state.release(&held).expect("a finished flow is released"),
        *completed
    );
    let (p, q) = (b.p(), b.q());
    assert_eq!(b.private_token(p, b.d.stable_def), less(SHIELDED, paid));
    assert_eq!(b.private_token(q, b.w.collateral_def), received);
    let fees = proofs.checked_mul(INBOX_FEE).expect("small fees");
    let after_f = less(less(SHIELDED_NATIVE, OPEN_RESERVE), BID_RESERVE);
    assert_eq!(b.wallet.native(p), less(after_f, fees), "P's native");

    let stable = receipt(completed, Asset::Stable);
    assert_eq!((stable.account, stable.amount), (p, less(DESHIELDED, paid)));
    let native = receipt(completed, Asset::Native);
    let left = DESHIELDED_NATIVE - OPEN_RESERVE - BID_RESERVE;
    assert_eq!((native.account, native.amount), (p, left));
    if received > 0 {
        let collateral = receipt(completed, Asset::Collateral);
        assert_eq!((collateral.account, collateral.amount), (q, received));
    }
    invariants::check(&b.w);
}

/// No transaction of the flow is signed or paid for by the holder's known public account, and
/// none names the holder or either of the bidder's private accounts.
pub fn private_only(b: &Bench, journal: &[Sent]) {
    let holder = b.holder.account();
    for sent in journal {
        assert!(!sent.signers.contains(&holder), "{:?}", sent.flight);
        assert_ne!(sent.payer, Payer::Declared(holder), "{:?}", sent.flight);
        for id in [holder, b.p(), b.q()] {
            assert!(!names(&sent.public, id), "the {:?} names {id}", sent.flight);
        }
    }
}

/// What an observer does see: which transactions name `F` and which the alias the collateral was
/// paid to, and that the claim names neither, nor the collateral, nor the auction.
pub fn links(b: &Bench, journal: &[Sent], f: AccountId, alias: AccountId) {
    let naming = |id: AccountId| -> Vec<Flight> {
        journal
            .iter()
            .filter(|sent| names(&sent.public, id))
            .map(|sent| sent.flight)
            .collect()
    };
    assert_eq!(
        naming(f),
        [
            Flight::Deshield(Asset::Native),
            Flight::OpenHolding,
            Flight::Deshield(Asset::Stable),
            Flight::Bid,
            Flight::Reshield(Asset::Stable),
            Flight::Reshield(Asset::Native),
        ],
        "F is public in everything it does"
    );
    assert_eq!(
        naming(alias),
        [Flight::Deshield(Asset::Stable), Flight::Bid],
        "the alias links the deshield that binds it to the bid, and nothing else"
    );
    assert_eq!(
        naming(b.w.collateral_def),
        [Flight::OpenTarget, Flight::Bid],
        "opening the target shows the collateral's definition"
    );
}

/// The flights of `journal`, in order.
pub fn flights(journal: &[Sent]) -> Vec<Flight> {
    journal.iter().map(|sent| sent.flight).collect()
}

/// What the bidder won and what it got back is usable with the key sets alone: both private
/// holdings are deshielded whole to fresh public accounts, with no receipt and no flow state.
pub fn spend_all(b: &mut Bench) {
    let p = b.p();
    for (account, definition, label) in [
        (b.q(), b.w.collateral_def, "collector"),
        (p, b.d.stable_def, "payee"),
    ] {
        let amount = b.private_token(account, definition);
        assert!(amount > 0);
        let (key, to) = b.w.chain.key(label);
        b.w.chain.fund(to, 1);
        let at = b.d.holding(to);
        b.w.chain
            .send(
                at,
                &[at, b.d.holding(definition)],
                &[&key],
                &Message::InitializeHolding { definition },
            )
            .expect("a public holding opens");
        let root = b.d.holding(account);
        let mut call = Call::new(root, &Message::Transfer { to, amount })
            .public([at, Actor::native_balance(fee_inbox())])
            .private(account, Role::Spends)
            .blinded(root, fresh())
            .blinded(Actor::native_balance(p), fresh())
            .fee(Fee::InProof {
                payer: p,
                inbox: fee_inbox(),
                amount: INBOX_FEE,
            });
        if account != p {
            call = call.private(p, Role::PaysFee);
        }
        b.wallet
            .send(&mut b.w.chain, &call, &[])
            .expect("the private holding is spent");
        assert_eq!(b.w.balance(to, definition), amount);
        assert_eq!(b.private_token(account, definition), 0);
    }
}
