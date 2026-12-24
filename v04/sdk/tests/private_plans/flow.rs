//! The private bid's flow: a target that could not hold the collateral is refused before anything
//! moves; saved and resumed between steps, a refused bid still brings everything back, a partly
//! funded flow can be abandoned, a failed reshield stops with the one-time account and what is
//! left, an error leaves the caller the state, and neither a one-time account nor a spend of one
//! private account is ever planned twice at once.

use lee::signature::PublicAccountSecret;
use sdk::{
    BidArgs, SdkError,
    private::{
        Action, Asset, BidOutcome, Completed, Event, Flight, FlowResult, FlowState, Funding, Held,
        OneTime, Start, Step, advance, plan_deshield,
    },
};

use super::{
    NATIVE, PAID, RECEIVED, STABLE, collateral_def, deployment, funded, inbox, read, ready, start,
    start_args, step, target_keys,
};

/// What the one-time account's native balance is down to once it paid for its two transactions.
const NATIVE_LEFT: u128 = 2_000;
const FILLED: BidOutcome = BidOutcome::Filled {
    paid: PAID,
    received: RECEIVED,
};
const NEVER_LANDED: BidOutcome = BidOutcome::Refused { code: None };
/// What a filled bid leaves.
const LEFT: Held = Held {
    stable: STABLE - PAID,
    collateral: RECEIVED,
    native: NATIVE_LEFT,
};
/// What a refused bid leaves.
const UNSPENT: Held = Held {
    stable: STABLE,
    collateral: 0,
    native: NATIVE_LEFT,
};

fn reload(state: &FlowState) -> FlowState {
    FlowState::decode(&state.encode()).expect("the state decodes")
}

/// A funded flow whose bid did `outcome`, asking for a read.
fn to_reshield(tag: u8, byte: u8, outcome: BidOutcome) -> FlowState {
    let (state, action) = step(&funded(tag, byte), Event::BidSettled(outcome));
    assert_eq!(action, Action::ReadHoldings);
    state
}

/// The completed flow `action` finishes with.
fn complete(action: Action) -> Completed {
    let Action::Finish(FlowResult::Complete(completed)) = action else {
        panic!("{action:?}");
    };
    completed
}

/// Runs a flow from its first action to the end, saved and resumed between every step.
fn run_to_done(tag: u8, byte: u8, outcome: BidOutcome, left: Held) -> (FlowState, Completed) {
    let (state, action) = start(tag, byte, &[]).expect("the flow starts");
    assert_eq!(action, Action::ReadTarget);
    let landed = Event::Landed;
    let expected = [
        (Event::TargetHolds(None), Action::OpenTarget),
        (landed(Flight::OpenTarget), Action::Deshield(Asset::Native)),
        (landed(Flight::Deshield(Asset::Native)), Action::OpenHolding),
        (landed(Flight::OpenHolding), Action::Deshield(Asset::Stable)),
    ];
    let mut state = state;
    for (event, next) in expected {
        let (after, action) = step(&reload(&state), event);
        assert_eq!(action, next);
        state = after;
    }
    let (state, action) = step(&reload(&state), landed(Flight::Deshield(Asset::Stable)));
    let Action::Bid(args) = action else {
        panic!("{action:?}");
    };
    assert_eq!(args.bidder, state.one_time.account);
    let alias = target_keys(tag).account().blinded(&state.payout_opening());
    assert_eq!(args.collateral_to, alias);
    assert_eq!(state.step, Step::Bid);
    let (state, action) = step(&reload(&state), Event::BidSettled(outcome));
    assert_eq!(action, Action::ReadHoldings, "whatever the bid did");
    let (mut state, mut action) = step(&reload(&state), read(left, 1));
    while let Action::Reshield(asset) = action {
        (state, action) = step(&reload(&state), Event::Landed(Flight::Reshield(asset)));
    }
    assert_eq!(action, Action::ReadHoldings, "a last read");
    assert_ne!(state.step, Step::Done);
    let (state, action) = step(&reload(&state), read(Held::default(), 2));
    let completed = complete(action);
    assert_eq!(completed.outcome, outcome);
    assert_eq!(state.step, Step::Done);
    (state, completed)
}

fn assets(completed: &Completed) -> Vec<(Asset, u128)> {
    completed
        .receipts
        .iter()
        .map(|receipt| (receipt.asset, receipt.amount))
        .collect()
}

#[test]
fn the_one_time_key_is_not_printed() {
    let f = OneTime::from_secret(PublicAccountSecret::new([0x5A; 32]));
    let (state, _) = start(37, 0x5A, &[]).expect("the flow starts");
    for printed in [format!("{f:?}"), format!("{f:#?}"), format!("{state:?}")] {
        assert!(!printed.contains(&"5a".repeat(8)), "{printed}");
        assert!(!printed.contains(&"90, ".repeat(8)), "{printed}");
        assert!(printed.contains(&f.account.to_string()), "{printed}");
    }
}

#[test]
fn flow_state_round_trips() {
    let state = funded(38, 0x38);
    let encoded = state.encode();
    let decoded = reload(&state);
    assert_eq!(decoded, state);
    assert_eq!(decoded.one_time.key(), state.one_time.key());
    assert!(FlowState::decode(&[1, 2, 3]).is_err());
    let mut retagged = encoded.clone();
    if let Some(first) = retagged.first_mut() {
        *first ^= 1;
    }
    assert!(FlowState::decode(&retagged).is_err(), "another tag");
    let mut old = encoded;
    if let Some(version) = old.get_mut(7) {
        *version = b'2';
    }
    assert!(FlowState::decode(&old).is_err(), "our own token's flows");
}

#[test]
fn a_filled_bid_brings_back_what_it_left() {
    let (done, completed) = run_to_done(39, 0x39, FILLED, LEFT);
    assert_eq!(done.outcome, Some(FILLED));
    let expected = [
        (Asset::Collateral, RECEIVED),
        (Asset::Stable, STABLE - PAID),
        (Asset::Native, NATIVE_LEFT),
    ];
    assert_eq!(assets(&completed), expected);
    let (p, q) = (done.from.account(), done.target.account());
    let accounts: Vec<_> = completed.receipts.iter().map(|r| r.account).collect();
    assert_eq!(accounts, [q, p, p]);
}

#[test]
fn a_refused_bid_brings_everything_back() {
    let outcome = BidOutcome::Refused { code: Some(6_001) };
    let (_, completed) = run_to_done(40, 0x40, outcome, UNSPENT);
    let expected = [(Asset::Stable, STABLE), (Asset::Native, NATIVE_LEFT)];
    assert_eq!(assets(&completed), expected);
}

/// The engine cannot see what a private account holds, so the flow asks its owner first: a target
/// that already holds the collateral is used, one that holds another token is refused.
#[test]
fn the_target_is_read_before_anything_moves() {
    let state = ready(60, 0x60);
    assert_eq!(state.in_flight, Some(Flight::Deshield(Asset::Native)));
    let (state, action) = start(60, 0x61, &[]).expect("the flow starts");
    assert_eq!(action, Action::ReadTarget);
    let stable = Event::TargetHolds(Some(deployment().stable_def));
    assert_eq!(
        advance(&state, stable, &[]).err(),
        Some(SdkError::TargetHoldsAnotherToken)
    );
    let refused = advance(&state, Event::Landed(Flight::OpenTarget), &[]);
    assert!(matches!(refused, Err(SdkError::UnexpectedEvent(_))));
    // An opening that did not land is not assumed: the target is read again.
    let (state, _) = step(&state, Event::TargetHolds(None));
    let (resumed, action) = step(&reload(&state), Event::Resume);
    assert_eq!(action, Action::Confirm(Flight::OpenTarget));
    let (state, action) = step(&resumed, Event::NotLanded(Flight::OpenTarget));
    assert_eq!(action, Action::ReadTarget);
    let (_, action) = step(&state, Event::TargetHolds(Some(collateral_def())));
    assert_eq!(action, Action::Deshield(Asset::Native));
}

#[test]
fn a_failed_reshield_is_pending_and_names_the_one_time_account() {
    let state = to_reshield(41, 0x41, FILLED);
    let f = state.one_time.account;
    let (state, action) = step(&state, read(LEFT, 1));
    assert_eq!(action, Action::Reshield(Asset::Collateral));
    let landed = Event::Landed(Flight::Reshield(Asset::Collateral));
    let (state, _) = step(&state, landed);
    let failed = Event::NotLanded(Flight::Reshield(Asset::Stable));
    let (state, action) = step(&state, failed);
    let Action::Finish(FlowResult::ReshieldPending(pending)) = action else {
        panic!("{action:?}");
    };
    assert_eq!(*pending, state);
    assert_eq!(pending.one_time.account, f);
    let left = Held {
        collateral: 0,
        ..LEFT
    };
    assert_eq!(pending.held, left, "what is still left");
    let landed: Vec<Asset> = pending.receipts.iter().map(|r| r.asset).collect();
    assert_eq!(landed, vec![Asset::Collateral]);
    // Its key stays until it is empty.
    let kept = SdkError::OneTimeNotEmpty {
        account: f,
        held: left,
    };
    assert_eq!(pending.release(&left).err(), Some(kept));
    // Resuming reads again and brings back what is left. A caller that knows only the publication
    // log still sees the payout it claimed there: the flow does not claim it twice.
    let (state, action) = step(&pending, Event::Resume);
    assert_eq!(action, Action::ReadHoldings);
    let (state, action) = step(&state, read(LEFT, 2));
    assert_eq!(action, Action::Reshield(Asset::Stable));
    assert_eq!(state.held, left);
}

/// The process stops between steps; the saved state names the one-time account, its key and what
/// should be left; resuming finishes the flow; resuming a finished flow does nothing and says so.
#[test]
fn a_finished_flow_resumes_to_done_and_sends_nothing() {
    let resumed = reload(&funded(42, 0x42));
    let key = PublicAccountSecret::new([0x42; 32]);
    assert_eq!(resumed.one_time.key(), &key);
    let expected = Held {
        stable: STABLE,
        collateral: 0,
        native: NATIVE,
    };
    assert_eq!(resumed.held, expected);
    // Resuming does not resend the bid: it asks whether the one in flight landed.
    let (resumed, action) = step(&resumed, Event::Resume);
    assert_eq!(action, Action::Confirm(Flight::Bid));
    let (resumed, _) = step(&resumed, Event::BidSettled(FILLED));
    let (resumed, action) = step(&reload(&resumed), Event::Resume);
    assert_eq!(action, Action::ReadHoldings);
    let won = Held {
        collateral: RECEIVED,
        ..Held::default()
    };
    let (resumed, action) = step(&resumed, read(won, 1));
    assert_eq!(action, Action::Reshield(Asset::Collateral));
    let landed = Event::Landed(Flight::Reshield(Asset::Collateral));
    let (resumed, _) = step(&resumed, landed);
    let (done, action) = step(&resumed, read(Held::default(), 2));
    let completed = complete(action);

    let saved = done.encode();
    let (again, action) = step(&reload(&done), Event::Resume);
    assert_eq!(action, Action::AlreadyDone(completed.clone()));
    assert_eq!(again.encode(), saved, "the state does not move");
    assert_eq!(again.release(&Held::default()), Ok(completed));
}

/// A bidder can fund the one-time account before it knows the auction, and choose it any time
/// before the bid. What the payout is recognised by follows; the payee, the bidder and the
/// collateral do not change.
#[test]
fn the_auction_can_be_chosen_after_the_funding() {
    let (new, _) = start(62, 0x64, &[]).expect("the flow starts");
    let later = BidArgs {
        position: super::id(0x60),
        nonce: 9,
        max_debt_in: PAID / 2,
        min_collateral_out: 1,
        ..super::bid()
    };
    for state in [new, ready(62, 0x64), funded(62, 0x64)] {
        let aimed = state.aim(later).expect("before the bid");
        let kept = BidArgs {
            bidder: state.bid.bidder,
            collateral_to: state.bid.collateral_to,
            ..later
        };
        assert_eq!(aimed.bid, kept);
        let unaimed = FlowState {
            bid: state.bid,
            ..aimed.clone()
        };
        assert_eq!(unaimed, state, "nothing else moves");
        let other = BidArgs {
            collateral_def: deployment().stable_def,
            ..later
        };
        assert_eq!(
            state.aim(other).err(),
            Some(SdkError::TargetHoldsAnotherToken)
        );
    }
    let settled = to_reshield(62, 0x64, FILLED);
    let refused = settled.aim(later);
    assert!(matches!(refused, Err(SdkError::UnexpectedEvent(_))));
}

/// A bid reported as never landed whose payout is there landed after all: the outcome says so.
#[test]
fn a_late_bid_corrects_the_outcome() {
    let state = to_reshield(61, 0x62, NEVER_LANDED);
    let (state, action) = step(&state, read(LEFT, 1));
    assert_eq!(action, Action::Reshield(Asset::Collateral));
    assert_eq!(state.outcome, Some(FILLED));
    // The engine's own refusal is not corrected by a payout that cannot be its bid's.
    let refused = BidOutcome::Refused { code: Some(6_001) };
    let (state, _) = step(&to_reshield(61, 0x63, refused), read(LEFT, 1));
    assert_eq!(state.outcome, Some(refused));
}

/// A flow whose funding never completes can be abandoned at any point before the bid: what
/// reached the one-time account comes back, and the result says the bid was not made.
#[test]
fn a_partly_funded_flow_can_be_abandoned() {
    let state = ready(49, 0x4A);
    let (state, action) = step(&state, Event::Landed(Flight::Deshield(Asset::Native)));
    assert_eq!(action, Action::OpenHolding);
    let (unopened, _) = step(&state, Event::Abandon);
    let (state, _) = step(&state, Event::Landed(Flight::OpenHolding));
    let missed = Event::NotLanded(Flight::Deshield(Asset::Stable));
    let (state, action) = step(&state, missed);
    assert_eq!(action, Action::Deshield(Asset::Stable), "sent again");
    let (state, action) = step(&state, Event::Abandon);
    assert_eq!(action, Action::ReadHoldings);
    for state in [unopened, state] {
        assert_eq!(
            (state.step, state.outcome),
            (Step::Reshield, Some(BidOutcome::NotMade))
        );
        let left = Held {
            native: NATIVE,
            ..Held::default()
        };
        let (state, action) = step(&state, read(left, 1));
        assert_eq!(action, Action::Reshield(Asset::Native));
        let landed = Event::Landed(Flight::Reshield(Asset::Native));
        let (state, _) = step(&state, landed);
        let completed = complete(step(&state, read(Held::default(), 2)).1);
        assert_eq!(completed.outcome, BidOutcome::NotMade);
        assert_eq!(assets(&completed), [(Asset::Native, NATIVE)]);
    }
    // Abandoned before anything landed: nothing to return.
    let (state, _) = step(&ready(49, 0x4B), Event::Abandon);
    let completed = complete(step(&state, read(Held::default(), 1)).1);
    assert!(completed.receipts.is_empty());
}

/// The stablecoin deshield cannot be reported landed while the native one is unsettled, and `F`
/// is not paid the stablecoin before it is a holding.
#[test]
fn a_second_private_spend_waits_for_the_first() {
    let state = ready(43, 0x43);
    let early = Event::Landed(Flight::Deshield(Asset::Stable));
    assert_eq!(
        advance(&state, early, &[]).err(),
        Some(SdkError::PrivateSpendPending)
    );
    let (state, action) = step(&state, Event::Resume);
    assert_eq!(action, Action::Confirm(Flight::Deshield(Asset::Native)));
    let missed = Event::NotLanded(Flight::Deshield(Asset::Native));
    let (state, action) = step(&state, missed);
    assert_eq!(action, Action::Deshield(Asset::Native), "sent again");
    let (state, action) = step(&state, Event::Landed(Flight::Deshield(Asset::Native)));
    assert_eq!(action, Action::OpenHolding);
    let (state, action) = step(&state, Event::Resume);
    assert_eq!(action, Action::Confirm(Flight::OpenHolding));
    let (_, action) = step(&state, Event::NotLanded(Flight::OpenHolding));
    assert_eq!(action, Action::OpenHolding, "sent again");
}

/// While one flow's spend of a private account is unsettled, another flow cannot emit a spend of
/// that account at any point it emits one: opening the target, a deshield, a resend, a resume,
/// any reshield. The refused flow keeps its state and goes on once the spend settles.
#[test]
fn a_second_flow_waits_for_an_unsettled_spend_at_every_emission() {
    let blocked = Some(SdkError::PrivateSpendPending);
    // Flow A, with its claim in flight: it spends both of the bidder's accounts.
    let a_reading = to_reshield(50, 0x50, FILLED);
    let (a, action) = step(&a_reading, read(LEFT, 1));
    assert_eq!(action, Action::Reshield(Asset::Collateral));
    let both = vec![a.from.account(), a.target.account()];
    assert_eq!(a.pending_spends(), both);
    let others = std::slice::from_ref(&a);

    // Flow B, from the same key sets.
    let (b_new, _) = start(50, 0x51, others).expect("a flow starts with a read");
    for held in [None, Some(collateral_def())] {
        let refused = advance(&b_new, Event::TargetHolds(held), others);
        assert_eq!(refused.err(), blocked, "{held:?}");
    }
    let (b, _) = step(&b_new, Event::TargetHolds(Some(collateral_def())));
    let resend = Event::NotLanded(Flight::Deshield(Asset::Native));
    assert_eq!(advance(&b, resend, others).err(), blocked, "a resend");
    let idle = FlowState {
        in_flight: None,
        ..b.clone()
    };
    assert_eq!(
        advance(&idle, Event::Resume, others).err(),
        blocked,
        "a resume"
    );
    // `F`'s own transactions spend nothing private.
    let landed = Event::Landed(Flight::Deshield(Asset::Native));
    let (opening, action) = advance(&b, landed, others).expect("F opens its holding");
    assert_eq!(action, Action::OpenHolding);
    assert!(opening.pending_spends().is_empty());
    let opened = Event::Landed(Flight::OpenHolding);
    assert_eq!(
        advance(&opening, opened, others).err(),
        blocked,
        "the next deshield"
    );
    let b_reading = to_reshield(50, 0x52, NEVER_LANDED);
    assert_eq!(
        advance(&b_reading, read(UNSPENT, 2), others).err(),
        blocked,
        "a reshield"
    );
    // And the other way: A cannot claim while B's deshield is in flight.
    assert_eq!(
        advance(&a_reading, read(LEFT, 1), std::slice::from_ref(&b)).err(),
        blocked
    );

    // B was refused with its state intact; once A's spends settle, B goes on.
    let mut a = a;
    for asset in Asset::RESHIELD_ORDER {
        (a, _) = step(&a, Event::Landed(Flight::Reshield(asset)));
    }
    let (_, action) = advance(&opening, opened, std::slice::from_ref(&a)).expect("B goes on");
    assert_eq!(action, Action::Deshield(Asset::Stable));
}

/// An error from `advance` leaves the caller holding the state, unchanged and usable.
#[test]
fn an_error_leaves_the_caller_holding_the_state() {
    let state = ready(51, 0x53);
    let saved = state.encode();
    let refused = advance(&state, Event::BidSettled(BidOutcome::NotMade), &[]);
    assert!(matches!(refused, Err(SdkError::UnexpectedEvent(_))));
    assert_eq!(state.encode(), saved);
    let (_, action) = step(&state, Event::Landed(Flight::Deshield(Asset::Native)));
    assert_eq!(action, Action::OpenHolding);
}

#[test]
fn a_one_time_account_is_never_planned_twice() {
    let d = deployment();
    let (done, _) = run_to_done(44, 0x45, NEVER_LANDED, UNSPENT);
    let reused = Some(SdkError::OneTimeReused(done.one_time.account));
    assert_eq!(plan_deshield(&d, &done, inbox(), inbox()).err(), reused);
    let landed = Event::Landed(Flight::Deshield(Asset::Native));
    assert_eq!(advance(&done, landed, &[]).err(), reused);
    // A new flow with the same one-time account is refused, whatever its source.
    assert_eq!(start(45, 0x45, std::slice::from_ref(&done)).err(), reused);
}

#[test]
fn a_flow_never_plans_a_zero_deshield() {
    for funding in [
        Funding {
            stable: 0,
            native: NATIVE,
        },
        Funding {
            stable: STABLE,
            native: 0,
        },
    ] {
        let args = Start {
            funding,
            ..start_args(46, 0x46)
        };
        let refused = FlowState::start(&deployment(), &args, &[]);
        assert!(
            matches!(refused, Err(SdkError::ZeroAmount(_))),
            "{funding:?}"
        );
    }
}

/// Random bytes used before are refused where a flow stores what they draw: a start whose seed is
/// another flow's, and a read whose aliases this flow or another already stored. Another flow's
/// seed would also draw the alias that flow's collateral is paid to.
#[test]
fn reused_randomness_is_refused() {
    let (a, _) = start(53, 0x54, &[]).expect("flow A starts");
    let mut args = start_args(54, 0x55);
    args.entropy = a.seed;
    assert_eq!(
        FlowState::start(&deployment(), &args, std::slice::from_ref(&a)).err(),
        Some(SdkError::EntropyReused("a new flow"))
    );
    // The refused `Start` is still the caller's: with fresh bytes it starts.
    args.entropy = [0x77; 32];
    FlowState::start(&deployment(), &args, std::slice::from_ref(&a)).expect("fresh bytes start");

    let reused = Some(SdkError::EntropyReused("a read of the one-time account"));
    let a = to_reshield(53, 0x54, NEVER_LANDED);
    let (mut a, _) = step(&a, read(UNSPENT, 9));
    for asset in [Asset::Stable, Asset::Native] {
        (a, _) = step(&a, Event::Landed(Flight::Reshield(asset)));
    }
    // More money arrives: the same bytes would send it to an alias a receipt already names.
    assert_eq!(advance(&a, read(UNSPENT, 9), &[]).err(), reused);
    // Another flow reading with bytes whose aliases A stored is refused too.
    let b = to_reshield(55, 0x56, NEVER_LANDED);
    let refused = advance(&b, read(UNSPENT, 9), std::slice::from_ref(&a));
    assert_eq!(refused.err(), reused);
    let (_, action) = step(&a, read(UNSPENT, 10));
    assert_eq!(action, Action::Reshield(Asset::Stable));
}

/// A reshield reported not landed that lands after all keeps its receipt: the next read finds the
/// asset gone and records it under the alias it was sent with.
#[test]
fn a_reshield_that_lands_after_all_keeps_its_receipt() {
    let state = to_reshield(56, 0x57, NEVER_LANDED);
    let (state, _) = step(&state, read(UNSPENT, 1));
    let sent = state.reshield(Asset::Stable).expect("drawn").clone();
    let missed = Event::NotLanded(Flight::Reshield(Asset::Stable));
    let (pending, _) = step(&state, missed);
    let (pending, action) = step(&pending, Event::Resume);
    assert_eq!(action, Action::ReadHoldings);
    // It landed after all: no stablecoin on the one-time account any more.
    let landed_late = Held {
        stable: 0,
        ..UNSPENT
    };
    let (state, action) = step(&pending, read(landed_late, 2));
    assert_eq!(action, Action::Reshield(Asset::Native));
    let [late] = state.receipts.as_slice() else {
        panic!("one receipt: {:?}", state.receipts);
    };
    assert_eq!(
        (late.asset, late.alias, late.amount),
        (Asset::Stable, sent.alias, sent.amount)
    );
    // Still there: drawn again with a fresh alias, and no receipt.
    let (state, _) = step(&pending, read(UNSPENT, 3));
    assert!(state.receipts.is_empty());
    let redrawn = state.reshield(Asset::Stable).expect("drawn again");
    assert_ne!(redrawn.alias, sent.alias);
}

#[test]
fn a_plan_on_another_deployment_is_refused() {
    let state = ready(58, 0x58);
    let mut other = deployment();
    other.token = lee::AccountId::new([0x71; 32]);
    let refused = Some(SdkError::DeploymentMismatch);
    assert_eq!(
        plan_deshield(&other, &state, inbox(), inbox()).err(),
        refused
    );
    let opened = sdk::private::plan_open_target(&other, &state, inbox());
    assert_eq!(opened.err(), refused);
    let opened = sdk::private::plan_open_holding(&other, &state);
    assert_eq!(opened.err(), refused);
}
