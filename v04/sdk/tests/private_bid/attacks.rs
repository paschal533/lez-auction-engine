//! What a stranger, a mistake or bad luck can do to a private bid, and what it costs.

use harness::{
    private::fee_inbox,
    private_wallet::{Call, Fee, Role},
};
use lee::Actor;
use sdk::{
    SdkError,
    private::{Asset, BidOutcome, Event, Flight, advance, payout},
};
use upstream_token_core::Message;

use crate::{
    DESHIELDED, PAID, PROOFS, RECEIVED,
    bench::Bench,
    checks::{end, receipt},
    driver::{Driver, INBOX_FEE, fresh},
    prover::settle,
    start,
};

/// A target that holds another token could never claim what the engine paid it (the harness suite
/// `private_upstream_token` shows the loss). The flow refuses it before anything moves.
#[test]
fn a_target_that_holds_another_token_is_refused_before_anything_moves() {
    let mut b = Bench::new();
    b.open_private(b.q(), b.d.stable_def);
    let mut driver = Driver::start(&b, &start(&b));
    let read = driver.execute(&mut b);
    assert_eq!(read, Event::TargetHolds(Some(b.d.stable_def)));
    assert_eq!(
        advance(&driver.state, read, &[]).err(),
        Some(SdkError::TargetHoldsAnotherToken)
    );
    assert!(driver.journal.is_empty());
}

/// Dust sent to `F` after its money went home costs the bidder one fee and never strands it: `P`
/// pays for the reshield, not `F`.
#[test]
fn dust_on_the_one_time_account_is_swept() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    driver.run_until(&mut b, Flight::Reshield(Asset::Native));
    driver.step(&mut b);
    let f = driver.state.one_time.account;
    assert_eq!(
        b.w.chain.native_balance(f),
        0,
        "F cannot pay for anything now"
    );
    b.w.transfer(b.rival.account, b.d.stable_def, f, 1)
        .expect("anyone can pay F");
    let completed = driver.finish(&mut b);
    assert!(matches!(completed.outcome, BidOutcome::Filled { .. }));
    assert_eq!(b.w.stable_balance(f), 0);
    let stable: Vec<u128> = completed
        .receipts
        .iter()
        .filter(|receipt| receipt.asset == Asset::Stable)
        .map(|receipt| receipt.amount)
        .collect();
    assert_eq!(stable, [DESHIELDED - PAID, 1]);
}

/// The alias is public once the bid names it, and anyone can pay it. Such a payment is not the
/// auction's, so the flow neither claims it nor waits for it; its owner can still take it.
#[test]
fn a_strangers_payment_to_the_alias_does_not_disturb_the_flow() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    driver.run_until(&mut b, Flight::Bid);
    let alias = driver.state.bid.collateral_to;
    for (definition, amount) in [(b.w.collateral_def, 5), (b.d.stable_def, 7)] {
        let payer = if definition == b.d.stable_def {
            b.rival.account
        } else {
            b.w.whale
        };
        let key = b.w.holding_key(payer, definition).expect("a key");
        let at = b.w.holding(payer, definition);
        b.w.chain
            .send(at, &[at], &[&key], &Message::Transfer { to: alias, amount })
            .expect("a bound alias can be paid by anyone");
    }
    let completed = driver.finish(&mut b);
    assert_eq!(receipt(&completed, Asset::Collateral).amount, RECEIVED);
    end(&b, &driver.state, &completed, (PAID, RECEIVED), PROOFS);

    let opening = driver.state.payout_opening();
    let left = b.wallet.unclaimed(&b.w.chain, b.q(), &opening);
    assert_eq!(left.len(), 2);
    assert!(
        left.iter()
            .all(|w| payout(&b.d, &driver.state, &w.body).is_none())
    );
    let claim = |index: usize| {
        Call::claim(left.get(index).expect("a payment"))
            .public([Actor::native_balance(fee_inbox())])
            .paid_at_alias(b.q(), opening)
            .private(b.p(), Role::PaysFee)
            .blinded(Actor::native_balance(b.p()), fresh())
            .fee(Fee::InProof {
                payer: b.p(),
                inbox: fee_inbox(),
                amount: INBOX_FEE,
            })
    };
    let (gift, wrong) = (claim(0), claim(1));
    b.wallet
        .send(&mut b.w.chain, &gift, &[])
        .expect("the gift is claimed");
    assert_eq!(b.private_token(b.q(), b.w.collateral_def), RECEIVED + 5);
    assert!(
        b.wallet.send(&mut b.w.chain, &wrong, &[]).is_err(),
        "another token is not"
    );
}

/// A bid given up for lost that lands after all: the payout at the alias corrects the outcome and
/// is claimed.
#[test]
fn a_bid_that_lands_after_it_was_given_up_is_still_claimed() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    driver.run_until(&mut b, Flight::Bid);
    let _landed: Event = driver.execute(&mut b);
    driver.report(Event::NotLanded(Flight::Bid));
    let completed = driver.finish(&mut b);
    assert_eq!(
        completed.outcome,
        BidOutcome::Filled {
            paid: PAID,
            received: RECEIVED
        }
    );
    end(&b, &driver.state, &completed, (PAID, RECEIVED), PROOFS);
}

/// The saved state is lost after the bid, `F`'s key with it: the collateral is still found and
/// claimed from the chain and the target's keys. What was left on `F` is lost.
#[test]
fn the_collateral_survives_the_loss_of_the_saved_state() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    driver.run_until(&mut b, Flight::Reshield(Asset::Collateral));
    let vault = b.d.vault(b.position, 0);
    drop(driver);

    // Every payment the auction's vault made is public; the binding of each payee opens only
    // with its owner's viewing key.
    let keys = b.wallet.keys(b.q());
    let (waiting, opening) =
        b.w.chain
            .waiting()
            .into_iter()
            .filter(|waiting| waiting.body.from == vault)
            .find_map(|waiting| {
                let owner = b.w.chain.recover(waiting.body.to.account_id, keys)?;
                Some((waiting, owner.opening.expect("an alias")))
            })
            .expect("the payout is found");
    let claim = Call::claim(&waiting)
        .public([Actor::native_balance(fee_inbox())])
        .paid_at_alias(b.q(), opening)
        .private(b.p(), Role::PaysFee)
        .blinded(Actor::native_balance(b.p()), fresh())
        .fee(Fee::InProof {
            payer: b.p(),
            inbox: fee_inbox(),
            amount: INBOX_FEE,
        });
    b.wallet.send(&mut b.w.chain, &claim, &[]).expect("claimed");
    assert_eq!(b.private_token(b.q(), b.w.collateral_def), RECEIVED);
}

/// The claim is good for one time: the same plan proved again is refused.
#[test]
fn the_payout_is_claimed_once() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    driver.run_until(&mut b, Flight::Reshield(Asset::Collateral));
    let fee = sdk::private::InboxFee {
        inbox: fee_inbox(),
        amount: INBOX_FEE,
    };
    let plan = sdk::private::plan_reshield(&b.d, &driver.state, Asset::Collateral, fee)
        .expect("the claim plans");
    driver.step(&mut b);
    assert!(settle(&mut b.w.chain, &mut b.wallet, &plan, None).is_err());
    assert_eq!(b.private_token(b.q(), b.w.collateral_def), RECEIVED);
}

/// A bid before the alias is bound would pay nobody: settlement refuses it whole and `F` keeps
/// its stablecoin.
#[test]
fn a_bid_whose_alias_is_not_bound_moves_nothing() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    driver.run_until(&mut b, Flight::Bid);
    let f = driver.state.one_time.account;
    let other = b.q().blinded(&fresh());
    let args = sdk::BidArgs {
        collateral_to: other,
        ..driver.state.bid
    };
    let plan = sdk::private::plan_private_bid(&b.d, &args).expect("plans");
    let msg: engine_core::msg::EngineMsg = borsh::from_slice(&plan.message).expect("a bid");
    let sent =
        b.w.chain
            .send(plan.root, &plan.actors, &[&driver.f_key()], &msg);
    let refused = sent.expect_err("no binding");
    assert!(format!("{refused:?}").contains("UnboundAsyncDestination"));
    assert_eq!(b.w.stable_balance(f), DESHIELDED);
}
