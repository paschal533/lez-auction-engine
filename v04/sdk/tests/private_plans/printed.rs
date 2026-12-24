//! Nothing that links the one-time account to the bidder is printed: no `Debug` output and no
//! error text carries the one-time key, the seed, a read's randomness, a drawn alias, or either of
//! the bidder's private accounts.

use lee::{AccountId, SenderPresentation};
use sdk::private::{
    Asset, BidOutcome, Event, Flight, FlowState, Held, advance, payout, plan_deshield,
    plan_open_target, plan_reshield,
};

use super::{RECEIVED, STABLE, deployment, funded, inbox, ready, start, start_args, step};

/// Whether `printed` shows `bytes` (its first eight, as `Debug` prints a byte array or as hex).
fn shows(printed: &str, bytes: &[u8; 32]) -> bool {
    let head: Vec<u8> = bytes.iter().take(8).copied().collect();
    let decimal = head
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    let hex: String = head.iter().map(|byte| format!("{byte:02x}")).collect();
    printed.contains(&decimal) || printed.contains(&hex)
}

fn assert_silent(printed: &[String], secrets: &[(&str, [u8; 32])], accounts: &[AccountId]) {
    for text in printed {
        for (what, bytes) in secrets {
            assert!(!shows(text, bytes), "{what} is printed: {text}");
        }
        for account in accounts {
            assert!(!text.contains(&account.to_string()), "an account: {text}");
        }
    }
}

const HELD: Held = Held {
    stable: STABLE,
    collateral: RECEIVED,
    native: 2_000,
};

#[test]
fn no_debug_or_error_text_prints_a_factor_or_the_bidder() {
    let entropy = [0x3C; 32];
    let args = start_args(52, 0x5A);
    let state = funded(52, 0x5A);
    let accounts = [state.from.account(), state.target.account()];
    let f = state.one_time.account;
    let filled = BidOutcome::Filled {
        paid: 1,
        received: RECEIVED,
    };
    let (state, _) = step(&state, Event::BidSettled(filled));
    let event = Event::Holdings {
        held: HELD,
        entropy,
    };
    let (state, action) = step(&state, event);
    let order = state.reshield(Asset::Stable).expect("drawn");
    let (alias, sender) = (order.alias, order.sender);
    let flight = Flight::Reshield(Asset::Collateral);
    let (pending, finish) = step(&state, Event::NotLanded(flight));
    let (landed, _) = step(&state, Event::Landed(flight));
    let error = advance(&state, event, &[]).expect_err("a read with a reshield in flight");
    let refused = {
        let (state, _) = start(52, 0x5B, &[]).expect("the flow starts");
        let held = Event::TargetHolds(Some(deployment().stable_def));
        advance(&state, held, &[]).expect_err("another token")
    };

    let printed = [
        format!("{args:?}"),
        format!("{state:?}"),
        format!("{pending:#?}"),
        format!("{event:?}"),
        format!("{action:?}"),
        format!("{finish:?}"),
        format!("{:?}", landed.receipts),
        format!("{:?}", state.round),
        error.to_string(),
        format!("{error:?}"),
        refused.to_string(),
        format!("{refused:?}"),
    ];
    let secrets = [
        ("the one-time key", [0x5A; 32]),
        ("the seed", args.entropy),
        ("the read's randomness", entropy),
        ("a drawn alias", alias),
        ("a presentation", sender),
        ("the payout alias's factor", state.payout_opening()),
    ];
    assert_silent(&printed, &secrets, &accounts);
    assert!(format!("{state:?}").contains(&f.to_string()), "names F");
}

/// The plans carry what unlinks the one-time account (presentations, openings, aliases, bindings)
/// and the bidder's private accounts; their `Debug` prints none of it.
#[test]
fn no_plan_debug_prints_a_factor_or_the_bidder() {
    let d = deployment();
    let (new, _) = start(59, 0x59, &[]).expect("the flow starts");
    let deshields =
        plan_deshield(&d, &ready(59, 0x59), inbox(), inbox()).expect("the deshields plan");
    let mut plans = vec![
        plan_open_target(&d, &new, inbox()).expect("plans"),
        deshields.native.clone(),
        deshields.stable.clone(),
    ];
    let (state, _) = step(
        &funded(59, 0x59),
        Event::BidSettled(BidOutcome::Refused { code: None }),
    );
    let (state, _) = step(&state, super::read(HELD, 0x4D));
    for asset in Asset::RESHIELD_ORDER {
        plans.push(plan_reshield(&d, &state, asset, inbox()).expect("plans"));
    }
    let mut secrets = vec![("the payout alias's factor", state.payout_opening())];
    for plan in &plans {
        for (_, how) in &plan.presented {
            if let SenderPresentation::Blinded(factor) = how {
                secrets.push(("a presentation", *factor));
            }
        }
        for part in &plan.private {
            secrets.extend(part.openings.iter().map(|opening| ("an opening", *opening)));
        }
    }
    assert!(secrets.len() > 6, "the plans carry factors");

    let mut printed = vec![format!("{deshields:?}"), format!("{deshields:#?}")];
    for plan in &plans {
        printed.push(format!("{plan:?}"));
        printed.push(format!("{:?}", plan.entry));
        printed.push(format!("{:?}", plan.private));
        printed.push(format!("{:?}", plan.bound));
        printed.push(format!("{:?}", plan.fee));
    }
    printed.push(format!("{:?}", state.from));
    printed.push(format!("{:?}", start_args(59, 0x59).target));
    let accounts = [state.from.account(), state.target.account()];
    assert_silent(&printed, &secrets, &accounts);
    // The check itself sees what it looks for.
    let sdk::private::Entry::Claim(body) = &plans.get(3).expect("the claim").entry else {
        panic!("the collateral is claimed");
    };
    assert_eq!(payout(&d, &state, body), Some(RECEIVED));
    let opening = FlowState::payout_opening(&state);
    assert!(shows(&format!("{opening:?}"), &opening));
}
