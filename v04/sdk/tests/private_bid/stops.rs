//! A process that stops at every step of the flow, before the transaction is sent and after it
//! landed unheard: the saved state resumes, nothing is sent twice, and the end is the same.

use sdk::private::{Action, Asset, BidOutcome, Event, Flight};

use crate::{
    FILLED_FLIGHTS, PAID, PROOFS, RECEIVED,
    bench::Bench,
    checks::{end, flights, private_only},
    driver::Driver,
    start,
};

/// Runs a flow that stops at `flight`: with `sent` after the transaction landed and before the
/// flow heard of it, else after the state was saved and before anything was sent.
fn stopped_at(flight: Flight, sent: bool) {
    let mut b = Bench::new();
    let mut driver = Driver::start(&b, &start(&b));
    driver.run_until(&mut b, flight);
    let saved = if sent {
        let _unheard: Event = driver.execute(&mut b);
        driver.saved.clone()
    } else {
        driver.state.encode()
    };
    let mut journal = std::mem::take(&mut driver.journal);
    drop(driver);

    let mut resumed = Driver::resume(&saved);
    assert_eq!(
        resumed.next,
        Action::Confirm(flight),
        "it asks before sending"
    );
    // A reshield that turns out not to have landed ends the run; a second resume goes on.
    if !sent && matches!(flight, Flight::Reshield(_)) {
        resumed.step(&mut b);
        assert!(matches!(resumed.next, Action::Finish(_)));
        let saved = resumed.state.encode();
        resumed = Driver::resume(&saved);
    }
    let completed = resumed.finish(&mut b);
    journal.append(&mut resumed.journal);
    if !sent && flight == Flight::Bid {
        // A bid is never sent again: the auction moves, and the flow does not guess.
        assert_eq!(completed.outcome, BidOutcome::Refused { code: None });
        assert!(!flights(&journal).contains(&Flight::Bid));
        assert_eq!(
            b.private_token(b.p(), b.d.stable_def),
            crate::bench::SHIELDED
        );
        return;
    }
    assert_eq!(
        completed.outcome,
        BidOutcome::Filled {
            paid: PAID,
            received: RECEIVED
        }
    );
    assert_eq!(
        flights(&journal),
        FILLED_FLIGHTS,
        "{flight:?}, sent: {sent}"
    );
    end(&b, &resumed.state, &completed, (PAID, RECEIVED), PROOFS);
    private_only(&b, &journal);
}

#[test]
fn a_stop_around_opening_the_target() {
    stopped_at(Flight::OpenTarget, false);
    stopped_at(Flight::OpenTarget, true);
}

#[test]
fn a_stop_around_the_native_deshield() {
    stopped_at(Flight::Deshield(Asset::Native), false);
    stopped_at(Flight::Deshield(Asset::Native), true);
}

#[test]
fn a_stop_around_opening_the_holding() {
    stopped_at(Flight::OpenHolding, false);
    stopped_at(Flight::OpenHolding, true);
}

#[test]
fn a_stop_around_the_stablecoin_deshield() {
    stopped_at(Flight::Deshield(Asset::Stable), false);
    stopped_at(Flight::Deshield(Asset::Stable), true);
}

#[test]
fn a_stop_before_the_bid_returns_the_funds() {
    stopped_at(Flight::Bid, false);
}

#[test]
fn a_stop_around_the_claim() {
    stopped_at(Flight::Reshield(Asset::Collateral), false);
    stopped_at(Flight::Reshield(Asset::Collateral), true);
}

#[test]
fn a_stop_around_the_stablecoin_reshield() {
    stopped_at(Flight::Reshield(Asset::Stable), false);
    stopped_at(Flight::Reshield(Asset::Stable), true);
}

#[test]
fn a_stop_around_the_native_reshield() {
    stopped_at(Flight::Reshield(Asset::Native), false);
    stopped_at(Flight::Reshield(Asset::Native), true);
}
