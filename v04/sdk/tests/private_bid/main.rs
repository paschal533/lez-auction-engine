//! The private bid end to end, on the in-process harness against a really liquidated position:
//! a holder shields its stablecoin and native money into its key set's private account, then the
//! SDK's state machine runs the flow (native deshield, stablecoin deshield, the public bid from a
//! one-time account `F`, reshields of everything `F` holds) and the driver does exactly what it
//! asks, proving each privacy-preserving transaction from the SDK's plans.
//!
//! Run with `RISC0_DEV_MODE=1`: the privacy circuit and the guests execute and settlement really
//! runs, but every proof is a dev-mode receipt.
//!
//! Fees: each proof without a public signer pays `INBOX_FEE` into the fee inbox inside its proof
//! (the two deshields from the bidder's private native balance; the native reshield from the
//! bidder's private account that receives it). `F` pays for what it signs from the native money
//! the first deshield gave it: its bid is charged `BID_RESERVE` (`Chain::send_charged`: the
//! reserve, then the metered action) and each token reshield `RESHIELD_RESERVE`
//! (`Chain::apply_private_charged`: the reserve, then settlement). The harness runs neither the
//! sequencer's fee classifier nor its third phase (base fee, tip, refund of the unspent reserve):
//! those figures come from a live sequencer.
//!
//! Amounts are public in this design: the deshields, the bid and the reshields all show theirs.

mod bench;
mod checks;
mod driver;
mod prover;

use auction_engine_params::EngineError;
use engine_core::check::fail_text;
use harness::{
    Key,
    world::{RAY, SLACK_MS},
};
use lee::AccountId;
use sdk::{
    BidArgs, plan_bid,
    private::{
        Action, Asset, BidOutcome, Event, Flight, Funding, OneTime, PrivateHolder, Start, Target,
    },
};

use crate::{
    bench::{Bench, T, TARGET},
    checks::{end, flights, private_only, receipt, spend_receipts},
    driver::{
        BID_RESERVE, Driver, FeeShape, INBOX_FEE, Payer, RESHIELD_RESERVE, error_code, fresh,
    },
};

/// What the flow deshields to `F`: the bid's stablecoin, and the native money for `F`'s fees.
pub const DESHIELDED: u128 = 200_000;
pub const DESHIELDED_NATIVE: u128 = 10_000;
/// The bid, and what it receives at t = T: floor(100,000 x 0.5 / 0.98).
const PAID: u128 = 100_000;
const RECEIVED: u128 = 51_020;

/// A flow from the bench's holder to its own key set, bidding `(PAID, RECEIVED)` on auction 0.
fn start(b: &Bench) -> Start {
    Start {
        from: PrivateHolder {
            keys: b.public.clone(),
            owner_alias: None,
        },
        target: Target::Private(b.public.clone()),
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

const fn is_bid(action: &Action) -> bool {
    matches!(action, Action::Bid(_))
}

/// The transactions of a filled flow, in order.
const FILLED_FLIGHTS: [Flight; 6] = [
    Flight::Deshield(Asset::Native),
    Flight::Deshield(Asset::Stable),
    Flight::Bid,
    Flight::Reshield(Asset::Stable),
    Flight::Reshield(Asset::Collateral),
    Flight::Reshield(Asset::Native),
];

#[test]
#[ignore = "Plan 16 step 7: private bid on upstream's token"]
fn a_private_bid_ends_with_the_collateral_held_privately() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    let completed = driver.finish(&mut b);

    assert_eq!(
        completed.outcome,
        BidOutcome::Filled {
            paid: PAID,
            received: RECEIVED
        }
    );
    assert_eq!(flights(&driver.journal), FILLED_FLIGHTS);
    end(&b, &driver.state, &completed, PAID, RECEIVED);
    assert_eq!(receipt(&completed, Asset::Collateral).amount, RECEIVED);
    private_only(&b, &driver.journal, &completed);
    spend_receipts(&mut b, &completed);
    harness::invariants::check(&b.w);
}

#[test]
#[ignore = "Plan 16 step 7: private bid on upstream's token"]
fn a_refused_bid_still_returns_the_funds() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    driver.run_until(&mut b, is_bid);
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
    assert_eq!(
        flights(&driver.journal),
        [
            Flight::Deshield(Asset::Native),
            Flight::Deshield(Asset::Stable),
            Flight::Bid,
            Flight::Reshield(Asset::Stable),
            Flight::Reshield(Asset::Native),
        ]
    );
    // The whole stablecoin comes back: the private side holds what was shielded.
    end(&b, &driver.state, &completed, 0, 0);
    assert_eq!(receipt(&completed, Asset::Stable).amount, DESHIELDED);
    private_only(&b, &driver.journal, &completed);
}

#[test]
#[ignore = "Plan 16 step 7: private bid on upstream's token"]
fn a_flow_stopped_after_the_bid_resumes() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    driver.run_until(&mut b, is_bid);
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

    assert_eq!(
        completed.outcome,
        BidOutcome::Filled {
            paid: PAID,
            received: RECEIVED
        }
    );
    journal.append(&mut resumed.journal);
    assert_eq!(flights(&journal), FILLED_FLIGHTS, "nothing is sent twice");
    end(&b, &resumed.state, &completed, PAID, RECEIVED);
    private_only(&b, &journal, &completed);
}

#[test]
#[ignore = "Plan 16 step 7: private bid on upstream's token"]
fn the_bid_carries_a_fresh_time_claim() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    driver.run_until(&mut b, is_bid);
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
    let stale = plan_bid(&b.d, &stored).expect("the bid plans");
    let msg: engine_core::msg::EngineMsg =
        borsh::from_slice(&stale.message).expect("an engine message");
    let key = Key::from_secret(driver.state.one_time.key().clone());
    let (_, simulated) = b.w.chain.cycles(stale.root, &stale.actors, &[&key], &msg);
    let refused = simulated.expect_err("a claim older than the slack is refused");
    assert_eq!(error_code(&format!("{refused} {refused:?}")), Some(6078));

    let completed = driver.finish(&mut b);
    let BidOutcome::Filled { paid, received } = completed.outcome else {
        panic!("the bid is accepted: {:?}", completed.outcome);
    };
    assert_eq!(paid, PAID);
    assert!(received >= RECEIVED, "received {received}");
    end(&b, &driver.state, &completed, paid, received);
    private_only(&b, &driver.journal, &completed);
}

#[test]
#[ignore = "Plan 16 step 7: private bid on upstream's token"]
fn the_one_time_account_pays_its_own_fees() {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    let completed = driver.finish(&mut b);
    assert!(matches!(completed.outcome, BidOutcome::Filled { .. }));
    let f = driver.state.one_time.account;
    let native_left = DESHIELDED_NATIVE - BID_RESERVE - 2 * RESHIELD_RESERVE;

    let in_proof = FeeShape {
        declared: false,
        proven: true,
        inbox_credits: vec![INBOX_FEE],
    };
    let declared = FeeShape {
        declared: true,
        proven: false,
        inbox_credits: Vec::new(),
    };
    // (flight, signers, payer, F's native before and after, what the inbox gains, fee shape)
    let expected = [
        (
            Flight::Deshield(Asset::Native),
            Vec::new(),
            Payer::InProof,
            (0, DESHIELDED_NATIVE),
            INBOX_FEE,
            Some(in_proof.clone()),
        ),
        (
            Flight::Deshield(Asset::Stable),
            Vec::new(),
            Payer::InProof,
            (DESHIELDED_NATIVE, DESHIELDED_NATIVE),
            INBOX_FEE,
            Some(in_proof.clone()),
        ),
        (
            Flight::Bid,
            vec![f],
            Payer::Declared(f),
            (DESHIELDED_NATIVE, DESHIELDED_NATIVE - BID_RESERVE),
            BID_RESERVE,
            None,
        ),
        (
            Flight::Reshield(Asset::Stable),
            vec![f],
            Payer::Declared(f),
            (
                DESHIELDED_NATIVE - BID_RESERVE,
                DESHIELDED_NATIVE - BID_RESERVE - RESHIELD_RESERVE,
            ),
            RESHIELD_RESERVE,
            Some(declared.clone()),
        ),
        (
            Flight::Reshield(Asset::Collateral),
            vec![f],
            Payer::Declared(f),
            (
                DESHIELDED_NATIVE - BID_RESERVE - RESHIELD_RESERVE,
                native_left,
            ),
            RESHIELD_RESERVE,
            Some(declared),
        ),
        (
            Flight::Reshield(Asset::Native),
            vec![f],
            Payer::InProof,
            (native_left, 0),
            INBOX_FEE,
            Some(in_proof),
        ),
    ];
    assert_eq!(driver.journal.len(), expected.len());
    for (sent, (flight, signers, payer, f_native, gained, shape)) in
        driver.journal.iter().zip(expected)
    {
        assert_eq!(sent.flight, flight);
        assert_eq!(sent.signers, signers, "{flight:?}: signers");
        assert_eq!(sent.payer, payer, "{flight:?}: payer");
        assert_eq!(sent.f_native, f_native, "{flight:?}: F's native balance");
        assert_eq!(
            sent.inbox.1.checked_sub(sent.inbox.0),
            Some(gained),
            "{flight:?}: the fee inbox"
        );
        assert_eq!(sent.fee_shape, shape, "{flight:?}: how its fee is paid");
    }
    assert_eq!(receipt(&completed, Asset::Native).amount, native_left);
    assert_eq!(b.held(f).native, 0, "F moved all its native money");
}
