//! The private bid end to end on upstream's token, on the in-process harness against a really
//! liquidated position: a holder shields its stablecoin and native money into the bidder's
//! private account `P`, then the SDK's state machine runs the flow and the driver does exactly
//! what it asks, proving each privacy-preserving transaction from the SDK's plans.
//!
//! Run with `RISC0_DEV_MODE=1`: the privacy circuit and the guests execute and settlement really
//! runs, but every proof is a dev-mode receipt.
//!
//! Fees: each proof pays `INBOX_FEE` into the fee inbox inside itself, from `P`. `F` pays for its
//! two public transactions from the native money the first deshield gave it
//! (`Chain::send_charged`: the reserve, then the metered action). The harness runs neither the
//! sequencer's fee classifier nor its third phase (base fee, tip, refund of the unspent reserve):
//! those figures come from a live sequencer.
//!
//! Amounts are public in this design: the deshields, the bid and the reshields all show theirs.

mod attacks;
mod bench;
mod checks;
mod direct;
mod driver;
mod prover;
mod stops;

use auction_engine_params::EngineError;
use engine_core::check::fail_text;
use harness::{
    Key,
    world::{RAY, SLACK_MS},
};
use lee::AccountId;
use sdk::{
    BidArgs,
    private::{
        Action, Asset, BidOutcome, Event, Flight, Funding, OneTime, Start, Target, plan_private_bid,
    },
};

use crate::{
    bench::{Bench, T, TARGET},
    checks::{end, flights, links, private_only, receipt, spend_all},
    driver::{BID_RESERVE, Driver, FeeShape, INBOX_FEE, OPEN_RESERVE, Payer, error_code, fresh},
};

/// What the flow deshields to `F`: the bid's stablecoin, and the native money for `F`'s fees.
pub const DESHIELDED: u128 = 200_000;
pub const DESHIELDED_NATIVE: u128 = 10_000;
/// The bid, and what it receives at t = T: floor(100,000 x 0.5 / 0.98).
pub const PAID: u128 = 100_000;
pub const RECEIVED: u128 = 51_020;
/// The proofs of a filled flow, each paying a fee.
pub const PROOFS: u128 = 6;

/// A flow from `P` with the collateral going to `Q`, bidding `(PAID, RECEIVED)` on auction 0.
pub fn start(b: &Bench) -> Start {
    Start {
        from: b.from.clone(),
        target: Target::Private(b.target.clone()),
        one_time: OneTime::generate(),
        bid: BidArgs {
            bidder: AccountId::new([0; 32]),
            collateral_to: AccountId::new([0; 32]),
            collateral_def: b.w.collateral_def,
            position: b.position,
            nonce: 0,
            max_debt_in: PAID,
            min_collateral_out: RECEIVED,
            now_ms: b.w.now_ms,
        },
        funding: Funding {
            stable: DESHIELDED,
            native: DESHIELDED_NATIVE,
        },
        entropy: fresh(),
    }
}

/// The transactions of a filled flow, in order.
pub const FILLED_FLIGHTS: [Flight; 8] = [
    Flight::OpenTarget,
    Flight::Deshield(Asset::Native),
    Flight::OpenHolding,
    Flight::Deshield(Asset::Stable),
    Flight::Bid,
    Flight::Reshield(Asset::Collateral),
    Flight::Reshield(Asset::Stable),
    Flight::Reshield(Asset::Native),
];

const FILLED: BidOutcome = BidOutcome::Filled {
    paid: PAID,
    received: RECEIVED,
};

#[test]
fn a_private_bid_ends_with_the_collateral_held_privately() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    let completed = driver.finish(&mut b);

    assert_eq!(completed.outcome, FILLED);
    assert_eq!(flights(&driver.journal), FILLED_FLIGHTS);
    end(&b, &driver.state, &completed, (PAID, RECEIVED), PROOFS);
    private_only(&b, &driver.journal);
    let state = &driver.state;
    let (f, alias) = (state.one_time.account, state.bid.collateral_to);
    links(&b, &driver.journal, f, alias);
    assert_eq!(b.w.collateral_balance(f), 0);
    spend_all(&mut b);
    harness::invariants::check(&b.w);
}

/// The target can be opened long before the bid: the flow then finds it ready and shows nothing
/// of the collateral before the bid itself.
#[test]
fn a_target_opened_before_is_used_as_it_is() {
    let mut b = Bench::new();
    b.open_private(b.q(), b.w.collateral_def);
    let mut driver = Driver::start(&b, &start(&b));
    let completed = driver.finish(&mut b);
    assert_eq!(completed.outcome, FILLED);
    assert_eq!(flights(&driver.journal), FILLED_FLIGHTS[1..]);
    end(&b, &driver.state, &completed, (PAID, RECEIVED), PROOFS - 1);
}

/// `F` is funded before the auction is known: the flow starts with a bid on an auction that does not
/// exist and is aimed at the real one just before the bid.
#[test]
fn a_flow_funded_ahead_bids_on_the_auction_it_is_aimed_at() {
    let mut b = Bench::new();
    let args = start(&b);
    let ahead = Start {
        bid: BidArgs {
            position: b.p(),
            nonce: 7,
            ..args.bid
        },
        ..args.clone()
    };
    let mut driver = Driver::start(&b, &ahead);
    driver.run_until(&mut b, Flight::Bid);
    driver.state = driver.state.aim(args.bid).expect("before the bid");
    driver.next = Action::Bid(driver.state.bid);
    let completed = driver.finish(&mut b);
    assert_eq!(completed.outcome, FILLED);
    end(&b, &driver.state, &completed, (PAID, RECEIVED), PROOFS);
}

#[test]
fn a_refused_bid_still_returns_the_funds() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    driver.run_until(&mut b, Flight::Bid);
    // A public bidder settles the auction while `F` is being funded.
    b.w.bid(&b.rival, b.position, 0, (TARGET, 0))
        .expect("the rival's bid settles the auction");

    let completed = driver.finish(&mut b);
    let not_auctioning = error_code(&fail_text(EngineError::NotAuctioning));
    assert!(not_auctioning.is_some());
    assert_eq!(
        completed.outcome,
        BidOutcome::Refused {
            code: not_auctioning
        }
    );
    let expected: Vec<Flight> = FILLED_FLIGHTS
        .into_iter()
        .filter(|flight| *flight != Flight::Reshield(Asset::Collateral))
        .collect();
    assert_eq!(flights(&driver.journal), expected);
    // The whole stablecoin comes back.
    end(&b, &driver.state, &completed, (0, 0), PROOFS - 1);
    private_only(&b, &driver.journal);
}

#[test]
fn a_flow_stopped_after_the_bid_resumes() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    driver.run_until(&mut b, Flight::Bid);
    // The bid is sent, and the process stops before it hears back.
    let heard = driver.execute(&mut b);
    assert!(matches!(
        heard,
        Event::BidSettled(BidOutcome::Filled { .. })
    ));
    let saved = driver.saved.clone();
    let mut journal = std::mem::take(&mut driver.journal);
    drop(driver);

    let mut resumed = Driver::resume(&saved);
    assert_eq!(resumed.state.in_flight, Some(Flight::Bid));
    assert_eq!(resumed.next, Action::Confirm(Flight::Bid));
    let completed = resumed.finish(&mut b);

    assert_eq!(completed.outcome, FILLED);
    journal.append(&mut resumed.journal);
    assert_eq!(flights(&journal), FILLED_FLIGHTS, "nothing is sent twice");
    end(&b, &resumed.state, &completed, (PAID, RECEIVED), PROOFS);
    private_only(&b, &journal);
}

#[test]
fn the_bid_carries_a_fresh_time_claim() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    driver.run_until(&mut b, Flight::Bid);
    let Action::Bid(stored) = driver.next.clone() else {
        unreachable!("the driver stopped at the bid")
    };
    assert_eq!(
        stored.now_ms, T,
        "the flow stores the claim it started with"
    );
    let later = T + SLACK_MS + 1_000;
    b.w.set_now_ms(later);
    b.w.set_price(RAY / 2);

    // Sent with the stored claim, the bid would be refused for its clock claim.
    let stale = plan_private_bid(&b.d, &stored).expect("the bid plans");
    let msg: engine_core::msg::EngineMsg =
        borsh::from_slice(&stale.message).expect("an engine message");
    let key: Key = driver.f_key();
    let (_, simulated) = b.w.chain.cycles(stale.root, &stale.actors, &[&key], &msg);
    let refused = simulated.expect_err("a claim older than the slack is refused");
    assert_eq!(error_code(&format!("{refused} {refused:?}")), Some(6078));

    let completed = driver.finish(&mut b);
    let BidOutcome::Filled { paid, received } = completed.outcome else {
        panic!("the bid is accepted: {:?}", completed.outcome);
    };
    assert_eq!(paid, PAID);
    assert!(received >= RECEIVED, "received {received}");
    end(&b, &driver.state, &completed, (paid, received), PROOFS);
    private_only(&b, &driver.journal);
}

/// `F` pays for its own two transactions from the money the first deshield gave it, and `P` pays
/// for every proof inside the proof: no known public account pays for anything.
#[test]
fn the_one_time_account_pays_its_own_fees() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    let completed = driver.finish(&mut b);
    assert_eq!(completed.outcome, FILLED);
    let f = driver.state.one_time.account;
    let (opened, left) = (
        DESHIELDED_NATIVE - OPEN_RESERVE,
        DESHIELDED_NATIVE - OPEN_RESERVE - BID_RESERVE,
    );
    // (flight, F signs, F's native before and after)
    let expected = [
        (FILLED_FLIGHTS[0], false, (0, 0)),
        (FILLED_FLIGHTS[1], false, (0, DESHIELDED_NATIVE)),
        (FILLED_FLIGHTS[2], true, (DESHIELDED_NATIVE, opened)),
        (FILLED_FLIGHTS[3], false, (opened, opened)),
        (FILLED_FLIGHTS[4], true, (opened, left)),
        (FILLED_FLIGHTS[5], false, (left, left)),
        (FILLED_FLIGHTS[6], true, (left, left)),
        (FILLED_FLIGHTS[7], true, (left, 0)),
    ];
    assert_eq!(driver.journal.len(), expected.len());
    for (sent, (flight, signs, f_native)) in driver.journal.iter().zip(expected) {
        assert_eq!(sent.flight, flight);
        let signers = if signs { vec![f] } else { Vec::new() };
        assert_eq!(sent.signers, signers, "{flight:?}: signers");
        assert_eq!(sent.f_native, f_native, "{flight:?}: F's native balance");
        let gained = sent.inbox.1.checked_sub(sent.inbox.0);
        let public = match flight {
            Flight::OpenHolding => Some(OPEN_RESERVE),
            Flight::Bid => Some(BID_RESERVE),
            Flight::OpenTarget | Flight::Deshield(_) | Flight::Reshield(_) => None,
        };
        if let Some(reserve) = public {
            assert_eq!(sent.payer, Payer::Declared(f), "{flight:?}: payer");
            assert_eq!(gained, Some(reserve), "{flight:?}: the fee inbox");
        } else {
            assert_eq!(sent.payer, Payer::InProof, "{flight:?}: payer");
            assert_eq!(gained, Some(INBOX_FEE), "{flight:?}: the fee inbox");
            let in_proof = FeeShape {
                declared: false,
                proven: true,
                inbox_credits: vec![INBOX_FEE],
            };
            assert_eq!(sent.fee_shape, Some(in_proof), "{flight:?}: how it pays");
        }
    }
    assert_eq!(receipt(&completed, Asset::Native).amount, left);
}
