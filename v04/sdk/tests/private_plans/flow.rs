//! The private bid's flow: saved and resumed between steps, a refused bid still reshields, the
//! native reshield follows a fresh read, a partly funded flow can be abandoned, a completed flow
//! returns what spending each reshielded holding needs, a failed reshield stops with the one-time
//! account and what it holds, an error leaves the caller the state, and neither a one-time account
//! nor a spend of one private account is ever planned twice at once.

use lee::signature::PublicAccountSecret;
use sdk::{
    SdkError,
    private::{
        Action, Asset, BidOutcome, Completed, Event, Flight, FlowResult, FlowState, Funding, Held,
        OneTime, PrivateHolder, PrivatePlan, Start, Step, Target, advance, plan_deshield,
        plan_reshield,
    },
};
use token_core::TokenMsg;

use super::{
    NATIVE, PAID, RECEIVED, STABLE, deployment, inbox, key_set, read, start, start_args, step,
    token_msg,
};

/// What the one-time account's native balance is down to once it paid its token reshields' fees.
const NATIVE_AFTER_FEES: u128 = 1_900;

fn reload(state: &FlowState) -> FlowState {
    FlowState::decode(&state.encode()).expect("the state decodes")
}

/// Lands both deshields and settles the bid with `outcome`; returns the state reading holdings.
fn to_reshield(state: &FlowState, outcome: BidOutcome) -> FlowState {
    let (state, _) = step(
        &reload(state),
        Event::Landed(Flight::Deshield(Asset::Native)),
    );
    let (state, _) = step(
        &reload(&state),
        Event::Landed(Flight::Deshield(Asset::Stable)),
    );
    let (state, action) = step(&reload(&state), Event::BidSettled(outcome));
    assert_eq!(action, Action::ReadHoldings);
    state
}

/// The plan the flow `state` asks for when it asks to reshield `asset`.
fn reshield_plan(state: &FlowState, asset: Asset) -> PrivatePlan {
    let order = state.reshield(asset).expect("the flow stored the reshield");
    let target = Target::Private(state.target.clone());
    let plans = plan_reshield(
        &deployment(),
        &state.one_time,
        &target,
        std::slice::from_ref(order),
        inbox(),
    )
    .expect("the reshield plans");
    plans.into_iter().next().expect("one plan")
}

/// Runs a flow from its first action to the end, saved and resumed between every step; the
/// one-time account pays its token reshields' fees from its native balance. Returns the final
/// state, what completed, and every reshield plan sent.
fn run_to_done(
    state: &FlowState,
    first: &Action,
    outcome: BidOutcome,
) -> (FlowState, Completed, Vec<PrivatePlan>) {
    let f = state.one_time.account;
    assert_eq!(*first, Action::Deshield(Asset::Native));
    let (state, action) = step(
        &reload(state),
        Event::Landed(Flight::Deshield(Asset::Native)),
    );
    assert_eq!(action, Action::Deshield(Asset::Stable));
    let (state, action) = step(
        &reload(&state),
        Event::Landed(Flight::Deshield(Asset::Stable)),
    );
    let Action::Bid(args) = action else {
        panic!("{action:?}");
    };
    assert_eq!(args.bidder, f, "the one-time account bids");
    assert_eq!(state.step, Step::Bid);
    let (state, action) = step(&reload(&state), Event::BidSettled(outcome));
    assert_eq!(action, Action::ReadHoldings);
    assert_eq!(
        state.step,
        Step::Reshield,
        "the reshield follows whatever the bid did"
    );
    let held = match outcome {
        BidOutcome::Filled { paid, received } => Held {
            stable: STABLE
                .checked_sub(paid)
                .expect("the bid pays at most the funding"),
            collateral: received,
            native: 2_000,
        },
        BidOutcome::Refused { .. } | BidOutcome::NotMade => Held {
            stable: STABLE,
            collateral: 0,
            native: 2_000,
        },
    };
    let mut sent = Vec::new();
    let (mut state, mut action) = step(&reload(&state), read(held, 1));
    while let Action::Reshield(asset) = action {
        assert_ne!(
            asset,
            Asset::Native,
            "no native reshield from the read before the fees"
        );
        sent.push(reshield_plan(&state, asset));
        (state, action) = step(&reload(&state), Event::Landed(Flight::Reshield(asset)));
    }
    assert_eq!(
        action,
        Action::ReadHoldings,
        "a fresh read after the token reshields"
    );
    let after_fees = Held {
        native: NATIVE_AFTER_FEES,
        ..Held::default()
    };
    let (state, action) = step(&reload(&state), read(after_fees, 2));
    assert_eq!(action, Action::Reshield(Asset::Native));
    let native = reshield_plan(&state, Asset::Native);
    let lee::native_token::Message::Transfer { amount, .. } =
        borsh::from_slice(&native.message).expect("a native message")
    else {
        panic!("not a native transfer");
    };
    assert_eq!(amount, NATIVE_AFTER_FEES, "what the fresh read found");
    sent.push(native);
    let (state, action) = step(
        &reload(&state),
        Event::Landed(Flight::Reshield(Asset::Native)),
    );
    assert_eq!(
        action,
        Action::ReadHoldings,
        "a final read before reporting complete"
    );
    assert_ne!(state.step, Step::Done);
    let (state, action) = step(&reload(&state), read(Held::default(), 3));
    let Action::Finish(FlowResult::Complete(completed)) = action else {
        panic!("{action:?}");
    };
    assert_eq!(completed.outcome, outcome);
    assert_eq!(state.step, Step::Done);
    (state, completed, sent)
}

#[test]
fn the_one_time_key_is_not_printed() {
    let secret = [0x5A; 32];
    let f = OneTime::from_secret(PublicAccountSecret::new(secret));
    let mut args = start_args(37, 0x5A);
    args.from = PrivateHolder {
        keys: key_set(37).1,
        owner_alias: Some([0x0A; 32]),
    };
    let (state, _) = FlowState::start(&deployment(), &args, &[]).expect("the flow starts");
    for printed in [format!("{f:?}"), format!("{f:#?}"), format!("{state:?}")] {
        assert!(!printed.contains(&"5a".repeat(8)), "{printed}");
        assert!(!printed.contains(&"90, ".repeat(8)), "{printed}");
        assert!(
            !printed.contains(&"10, ".repeat(8)),
            "the owner alias: {printed}"
        );
        assert!(
            printed.contains(&f.account.to_string()),
            "names the account: {printed}"
        );
    }
}

#[test]
fn flow_state_round_trips() {
    let (state, _) = start(38, 0x38, &[]).expect("the flow starts");
    let (state, _) = step(&state, Event::Landed(Flight::Deshield(Asset::Native)));
    let encoded = state.encode();
    let decoded = FlowState::decode(&encoded).expect("the state decodes");
    assert_eq!(decoded, state);
    assert_eq!(decoded.one_time.key(), state.one_time.key());
    assert!(FlowState::decode(&[1, 2, 3]).is_err());
    let mut retagged = encoded;
    if let Some(first) = retagged.first_mut() {
        *first ^= 1;
    }
    assert!(
        FlowState::decode(&retagged).is_err(),
        "another tag is refused"
    );
}

#[test]
fn a_filled_bid_completes_after_the_reshield() {
    let (state, first) = start(39, 0x39, &[]).expect("the flow starts");
    let outcome = BidOutcome::Filled {
        paid: PAID,
        received: RECEIVED,
    };
    let (done, completed, _) = run_to_done(&state, &first, outcome);
    assert_eq!(done.outcome, Some(outcome));
    let assets: Vec<Asset> = completed.receipts.iter().map(|r| r.asset).collect();
    assert_eq!(
        assets,
        vec![Asset::Stable, Asset::Collateral, Asset::Native]
    );
}

#[test]
fn a_refused_bid_still_reshields() {
    let (state, first) = start(40, 0x40, &[]).expect("the flow starts");
    let outcome = BidOutcome::Refused { code: Some(6_001) };
    let (done, completed, _) = run_to_done(&state, &first, outcome);
    assert_eq!(done.outcome, Some(outcome));
    let assets: Vec<Asset> = completed.receipts.iter().map(|r| r.asset).collect();
    assert_eq!(assets, vec![Asset::Stable, Asset::Native]);
}

/// The native reshield is planned from a read made after the token reshields landed, whose fees
/// the one-time account paid from its native balance, never from the read before them.
#[test]
fn the_native_reshield_follows_a_fresh_read() {
    let (state, _) = start(47, 0x47, &[]).expect("the flow starts");
    let state = to_reshield(&state, BidOutcome::Refused { code: None });
    let before = Held {
        stable: STABLE,
        collateral: 0,
        native: 2_000,
    };
    let (state, action) = step(&state, read(before, 1));
    assert_eq!(action, Action::Reshield(Asset::Stable));
    assert_eq!(
        state.reshield(Asset::Native),
        None,
        "not drawn from the read before the fees"
    );
    let (state, action) = step(&state, Event::Landed(Flight::Reshield(Asset::Stable)));
    assert_eq!(action, Action::ReadHoldings);
    let after = Held {
        native: NATIVE_AFTER_FEES,
        ..Held::default()
    };
    let (state, action) = step(&state, read(after, 2));
    assert_eq!(action, Action::Reshield(Asset::Native));
    assert_eq!(
        state.reshield(Asset::Native).map(|order| order.amount),
        Some(NATIVE_AFTER_FEES)
    );
}

/// After the flow is released, the receipts and the key set alone rebuild what spending each
/// reshielded holding needs: its recorded owner (an alias of the key set's account) and its
/// address, exactly as the reshield sent named them.
#[test]
fn a_completed_flow_returns_what_spending_each_holding_needs() {
    let d = deployment();
    let (state, first) = start(48, 0x48, &[]).expect("the flow starts");
    let outcome = BidOutcome::Filled {
        paid: PAID,
        received: RECEIVED,
    };
    let (done, _, sent) = run_to_done(&state, &first, outcome);
    let released = done
        .release(&Held::default())
        .expect("an empty, finished flow releases");
    drop(done);
    let keys = key_set(48).1;
    for r in &released.receipts {
        let holder = PrivateHolder {
            keys: keys.clone(),
            owner_alias: Some(r.owner_alias),
        };
        assert_eq!(holder.owner(), r.owner);
        let plan = sent
            .iter()
            .find(|plan| plan.asset == r.asset)
            .expect("a reshield was sent");
        match r.asset {
            Asset::Stable | Asset::Collateral => {
                assert_eq!(keys.holding(d.token, r.owner, r.definition), r.holding);
                let TokenMsg::TransferHeld {
                    to,
                    to_holding,
                    amount,
                    ..
                } = token_msg(plan)
                else {
                    panic!("not a TransferHeld");
                };
                assert_eq!(
                    (to, to_holding, amount),
                    (r.owner, r.holding.blinded(&r.holding_alias), r.amount)
                );
            }
            Asset::Native => assert_eq!(r.holding, keys.account()),
        }
    }
    // The reshielded stablecoin can fund a later flow: its deshield debits that holding.
    let stable = released
        .receipts
        .iter()
        .find(|r| r.asset == Asset::Stable)
        .expect("the stablecoin left after the bid");
    assert_eq!(Some(stable.amount), STABLE.checked_sub(PAID));
    let mut args = start_args(48, 0x49);
    args.from = PrivateHolder {
        keys,
        owner_alias: Some(stable.owner_alias),
    };
    let (next, _) = FlowState::start(&d, &args, &[]).expect("a later flow starts");
    let plans = plan_deshield(&d, &next, inbox(), inbox()).expect("the deshields plan");
    let TokenMsg::TransferHeld { from_holding, .. } = token_msg(&plans.stable) else {
        panic!("not a TransferHeld");
    };
    assert_eq!(from_holding, stable.holding);
}

#[test]
fn a_failed_reshield_is_pending_and_names_the_one_time_account() {
    let (state, _) = start(41, 0x41, &[]).expect("the flow starts");
    let f = state.one_time.account;
    let state = to_reshield(
        &state,
        BidOutcome::Filled {
            paid: PAID,
            received: RECEIVED,
        },
    );
    let held = Held {
        stable: STABLE
            .checked_sub(PAID)
            .expect("the bid pays at most the funding"),
        collateral: RECEIVED,
        native: 2_000,
    };
    let (state, action) = step(&state, read(held, 1));
    assert_eq!(action, Action::Reshield(Asset::Stable));
    let (state, _) = step(&state, Event::Landed(Flight::Reshield(Asset::Stable)));
    let (state, action) = step(
        &state,
        Event::NotLanded(Flight::Reshield(Asset::Collateral)),
    );
    let Action::Finish(FlowResult::ReshieldPending(pending)) = action else {
        panic!("{action:?}");
    };
    assert_eq!(*pending, state);
    assert_eq!(pending.one_time.account, f);
    let left = Held { stable: 0, ..held };
    assert_eq!(pending.held, left, "what the one-time account still holds");
    assert_eq!(pending.step, Step::Reshield);
    let landed: Vec<Asset> = pending.receipts.iter().map(|r| r.asset).collect();
    assert_eq!(landed, vec![Asset::Stable], "the receipt of what did land");
    // Its key stays until it is empty.
    assert_eq!(
        pending.release(&left).err(),
        Some(SdkError::OneTimeNotEmpty {
            account: f,
            held: left
        })
    );
    // Resuming reads the one-time account again and reshields what is left.
    let (state, action) = step(&pending, Event::Resume);
    assert_eq!(action, Action::ReadHoldings);
    let (_, action) = step(&state, read(left, 2));
    assert_eq!(action, Action::Reshield(Asset::Collateral));
}

/// The process stops between steps; the saved state names the one-time account, its key and what
/// it should hold; resuming finishes the flow; resuming a finished flow does nothing and says so.
#[test]
fn a_finished_flow_resumes_to_done_and_sends_nothing() {
    let (state, _) = start(42, 0x42, &[]).expect("the flow starts");
    let (state, _) = step(&state, Event::Landed(Flight::Deshield(Asset::Native)));
    let (state, _) = step(&state, Event::Landed(Flight::Deshield(Asset::Stable)));
    let resumed = reload(&state);
    assert_eq!(
        resumed.one_time.key(),
        &PublicAccountSecret::new([0x42; 32])
    );
    assert_eq!(
        resumed.held,
        Held {
            stable: STABLE,
            collateral: 0,
            native: NATIVE
        }
    );
    // Resuming does not resend the bid: it asks whether the one in flight landed.
    let (resumed, action) = step(&resumed, Event::Resume);
    assert_eq!(action, Action::Confirm(Flight::Bid));
    let outcome = BidOutcome::Filled {
        paid: STABLE,
        received: RECEIVED,
    };
    let (resumed, _) = step(&resumed, Event::BidSettled(outcome));
    let (resumed, action) = step(&reload(&resumed), Event::Resume);
    assert_eq!(action, Action::ReadHoldings);
    let won = Held {
        stable: 0,
        collateral: RECEIVED,
        native: 0,
    };
    let (resumed, action) = step(&resumed, read(won, 1));
    assert_eq!(action, Action::Reshield(Asset::Collateral));
    let (resumed, _) = step(&resumed, Event::Landed(Flight::Reshield(Asset::Collateral)));
    let (done, action) = step(&resumed, read(Held::default(), 2));
    let Action::Finish(FlowResult::Complete(completed)) = action else {
        panic!("{action:?}");
    };

    let saved = done.encode();
    let (again, action) = step(&reload(&done), Event::Resume);
    assert_eq!(
        action,
        Action::AlreadyDone(completed.clone()),
        "nothing is sent"
    );
    assert_eq!(again.encode(), saved, "the state does not move");
    assert_eq!(again.release(&Held::default()), Ok(completed));
}

/// A flow whose stablecoin deshield never lands can be abandoned: what reached the one-time
/// account is reshielded, and the result says the bid was not made.
#[test]
fn a_partly_funded_flow_can_be_abandoned() {
    let (state, _) = start(49, 0x4A, &[]).expect("the flow starts");
    let (state, action) = step(&state, Event::Landed(Flight::Deshield(Asset::Native)));
    assert_eq!(action, Action::Deshield(Asset::Stable));
    assert_eq!(
        state.held.native, NATIVE,
        "the native deshield reached the one-time account"
    );
    let (state, action) = step(&state, Event::NotLanded(Flight::Deshield(Asset::Stable)));
    assert_eq!(action, Action::Deshield(Asset::Stable));
    let (state, action) = step(&state, Event::Abandon);
    assert_eq!(action, Action::ReadHoldings);
    assert_eq!(
        (state.step, state.outcome),
        (Step::Reshield, Some(BidOutcome::NotMade))
    );
    let funded = Held {
        native: NATIVE,
        ..Held::default()
    };
    let (state, action) = step(&state, read(funded, 1));
    assert_eq!(action, Action::Reshield(Asset::Native));
    let (state, _) = step(&state, Event::Landed(Flight::Reshield(Asset::Native)));
    let (_, action) = step(&state, read(Held::default(), 2));
    let Action::Finish(FlowResult::Complete(completed)) = action else {
        panic!("{action:?}");
    };
    assert_eq!(completed.outcome, BidOutcome::NotMade);
    assert_eq!(completed.receipts.len(), 1);

    // Abandoned before anything landed: nothing to return.
    let (state, _) = start(49, 0x4B, &[]).expect("the flow starts");
    let (state, _) = step(&state, Event::Abandon);
    let (_, action) = step(&state, read(Held::default(), 1));
    assert_eq!(
        action,
        Action::Finish(FlowResult::Complete(Completed {
            outcome: BidOutcome::NotMade,
            receipts: Vec::new(),
        }))
    );
}

/// The stablecoin deshield cannot be reported landed while the native one is unsettled.
#[test]
fn a_second_private_spend_waits_for_the_first() {
    let (state, first) = start(43, 0x43, &[]).expect("the flow starts");
    assert_eq!(first, Action::Deshield(Asset::Native));
    assert_eq!(
        advance(&state, Event::Landed(Flight::Deshield(Asset::Stable)), &[]).err(),
        Some(SdkError::PrivateSpendPending)
    );
    let (state, action) = step(&state, Event::Resume);
    assert_eq!(action, Action::Confirm(Flight::Deshield(Asset::Native)));
    let (_, action) = step(&state, Event::NotLanded(Flight::Deshield(Asset::Native)));
    assert_eq!(
        action,
        Action::Deshield(Asset::Native),
        "an unsettled spend is sent again"
    );
}

/// While one flow's spend of a private account is unsettled, another flow cannot emit a spend of
/// that account at any point it emits one: starting, the next deshield, a resend, a resume, the
/// native reshield. The refused flow keeps its state and goes on once the spend settles.
#[test]
fn a_second_flow_waits_for_an_unsettled_spend_at_every_emission() {
    let p = key_set(50).1.account();
    let blocked = Some(SdkError::PrivateSpendPending);
    // Flow A, from and to key set 50, with its native reshield in flight.
    let (a, _) = start(50, 0x50, &[]).expect("flow A starts");
    let a = to_reshield(&a, BidOutcome::Refused { code: None });
    let a_reading = a.clone();
    let (a, action) = step(
        &a,
        read(
            Held {
                native: 100,
                ..Held::default()
            },
            1,
        ),
    );
    assert_eq!(action, Action::Reshield(Asset::Native));
    assert_eq!(a.pending_spend(), Some(p));
    let others = std::slice::from_ref(&a);

    assert_eq!(start(50, 0x51, others).err(), blocked, "starting");
    // Flow B, from the same key set, with its native deshield in flight.
    let (b, _) = start(50, 0x52, &[]).expect("flow B starts alone");
    let next = Event::Landed(Flight::Deshield(Asset::Native));
    assert_eq!(
        advance(&b, next, others).err(),
        blocked,
        "the next deshield"
    );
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
    let b_reading = to_reshield(&b, BidOutcome::Refused { code: None });
    let native_only = read(
        Held {
            native: 100,
            ..Held::default()
        },
        2,
    );
    assert_eq!(
        advance(&b_reading, native_only, others).err(),
        blocked,
        "the native reshield"
    );
    // And the other way: A cannot emit its native reshield while B's deshield is in flight.
    assert_eq!(
        advance(&a_reading, native_only, std::slice::from_ref(&b)).err(),
        blocked
    );

    // B was refused with its state intact; once A's spend settles, B goes on.
    let (a, _) = step(&a, Event::Landed(Flight::Reshield(Asset::Native)));
    let (_, action) = advance(&b, next, std::slice::from_ref(&a)).expect("B goes on");
    assert_eq!(action, Action::Deshield(Asset::Stable));
}

/// An error from `advance` leaves the caller holding the state, unchanged and usable.
#[test]
fn an_error_leaves_the_caller_holding_the_state() {
    let (state, _) = start(51, 0x53, &[]).expect("the flow starts");
    let saved = state.encode();
    let refused = advance(&state, Event::BidSettled(BidOutcome::NotMade), &[]);
    assert!(matches!(refused, Err(SdkError::UnexpectedEvent(_))));
    assert_eq!(state.encode(), saved);
    let (_, action) = step(&state, Event::Landed(Flight::Deshield(Asset::Native)));
    assert_eq!(action, Action::Deshield(Asset::Stable));
}

#[test]
fn a_one_time_account_is_never_planned_twice() {
    let d = deployment();
    let (state, first) = start(44, 0x45, &[]).expect("the flow starts");
    let f = state.one_time.account;
    let (done, _, _) = run_to_done(&state, &first, BidOutcome::Refused { code: None });
    assert_eq!(
        plan_deshield(&d, &done, inbox(), inbox()).err(),
        Some(SdkError::OneTimeReused(f))
    );
    assert_eq!(
        advance(&done, Event::Landed(Flight::Deshield(Asset::Native)), &[]).err(),
        Some(SdkError::OneTimeReused(f))
    );
    // A new flow with the same one-time account is refused, whatever its source.
    assert_eq!(
        start(45, 0x45, std::slice::from_ref(&done)).err(),
        Some(SdkError::OneTimeReused(f))
    );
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
/// another flow's, and a read whose aliases this flow or another already stored.
#[test]
fn reused_randomness_is_refused() {
    let (a, _) = start(53, 0x54, &[]).expect("flow A starts");
    let mut args = start_args(54, 0x55);
    args.entropy = a.deshield_seed;
    assert_eq!(
        FlowState::start(&deployment(), &args, std::slice::from_ref(&a)).err(),
        Some(SdkError::EntropyReused("a new flow"))
    );
    // The refused `Start` is still the caller's: with fresh bytes it starts.
    args.entropy = [0x77; 32];
    FlowState::start(&deployment(), &args, std::slice::from_ref(&a)).expect("fresh bytes start");

    let a = to_reshield(&a, BidOutcome::Refused { code: None });
    let held = Held {
        stable: STABLE,
        collateral: 0,
        native: 2_000,
    };
    let (a, _) = step(&a, read(held, 9));
    let (a, _) = step(&a, Event::Landed(Flight::Reshield(Asset::Stable)));
    let native = Held {
        native: NATIVE_AFTER_FEES,
        ..Held::default()
    };
    // Same bytes as the last read: the stablecoin's receipt names that read's aliases. The
    // native alias would differ, so a read of the stablecoin again is what repeats.
    let again = advance(&a, read(held, 9), &[]).err();
    assert_eq!(
        again,
        Some(SdkError::EntropyReused("a read of the one-time account"))
    );
    // Another flow reading with bytes whose aliases A stored is refused too.
    let (b, _) = start(55, 0x56, &[]).expect("flow B starts");
    let b = to_reshield(&b, BidOutcome::Refused { code: None });
    let refused = advance(&b, read(held, 9), std::slice::from_ref(&a)).err();
    assert_eq!(
        refused,
        Some(SdkError::EntropyReused("a read of the one-time account"))
    );
    let (_, action) = step(&a, read(native, 10));
    assert_eq!(action, Action::Reshield(Asset::Native));
}

/// A reshield reported not landed that lands after all keeps its receipt: the next read finds
/// the asset gone from the one-time account and records it under the aliases it was sent with.
#[test]
fn a_reshield_that_lands_after_all_keeps_its_receipt() {
    let (state, _) = start(56, 0x57, &[]).expect("the flow starts");
    let state = to_reshield(
        &state,
        BidOutcome::Filled {
            paid: PAID,
            received: RECEIVED,
        },
    );
    let held = Held {
        stable: STABLE
            .checked_sub(PAID)
            .expect("the bid pays at most the funding"),
        collateral: RECEIVED,
        native: 2_000,
    };
    let (state, _) = step(&state, read(held, 1));
    let sent = state
        .reshield(Asset::Stable)
        .expect("a stablecoin reshield")
        .clone();
    let (pending, _) = step(&state, Event::NotLanded(Flight::Reshield(Asset::Stable)));
    let (pending, action) = step(&pending, Event::Resume);
    assert_eq!(action, Action::ReadHoldings);
    // It landed after all: no stablecoin on the one-time account any more.
    let landed_late = Held { stable: 0, ..held };
    let (state, action) = step(&pending, read(landed_late, 2));
    assert_eq!(action, Action::Reshield(Asset::Collateral));
    let [late] = state.receipts.as_slice() else {
        panic!("one receipt: {:?}", state.receipts);
    };
    assert_eq!(late.asset, Asset::Stable);
    assert_eq!(
        (late.owner_alias, late.amount),
        (sent.owner_alias, sent.amount)
    );
    // Still there: drawn again with fresh aliases, and no receipt.
    let (state, _) = step(&pending, read(held, 3));
    assert!(state.receipts.is_empty());
    let redrawn = state.reshield(Asset::Stable).expect("drawn again");
    assert_ne!(redrawn.owner_alias, sent.owner_alias);
}

#[test]
fn a_spend_conflict_does_not_name_the_private_account() {
    let p = key_set(57).1.account();
    let error = SdkError::PrivateSpendPending;
    for text in [error.to_string(), format!("{error:?}")] {
        assert!(!text.contains(&p.to_string()), "{text}");
    }
}

#[test]
fn a_deshield_on_another_deployment_is_refused() {
    let (state, _) = start(58, 0x58, &[]).expect("the flow starts");
    let mut other = deployment();
    other.token = lee::AccountId::new([0x71; 32]);
    assert_eq!(
        plan_deshield(&other, &state, inbox(), inbox()).err(),
        Some(SdkError::DeploymentMismatch)
    );
}
