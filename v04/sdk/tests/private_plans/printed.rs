//! Nothing that links the one-time account to the bidder is printed: no `Debug` output and no
//! error text carries the one-time key, the deshield seed, a read's randomness, a drawn alias, the
//! source holding's alias, or the bidder's private account.

use lee::SenderPresentation;
use sdk::private::{
    Asset, BidOutcome, Event, Flight, FlowState, Held, PrivateHolder, Target, advance,
    plan_deshield, plan_reshield,
};

use super::{STABLE, deployment, inbox, key_set, one_time, start, start_args, step};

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

#[test]
fn no_debug_or_error_text_prints_a_factor_or_the_bidder() {
    let key = [0x5A; 32];
    let source_alias = [0x0A; 32];
    let entropy = [0x3C; 32];
    let mut args = start_args(52, 0x5A);
    args.from = PrivateHolder {
        keys: key_set(52).1,
        owner_alias: Some(source_alias),
    };
    let seed = args.entropy;
    let p = key_set(52).1.account();
    let start_printed = format!("{args:?}");
    let (state, _) = FlowState::start(&deployment(), &args, &[]).expect("the flow starts");
    let f = state.one_time.account;
    let (state, _) = step(&state, Event::Landed(Flight::Deshield(Asset::Native)));
    let (state, _) = step(&state, Event::Landed(Flight::Deshield(Asset::Stable)));
    let (state, _) = step(
        &state,
        Event::BidSettled(BidOutcome::Refused { code: None }),
    );
    let held = Held {
        stable: STABLE,
        collateral: 0,
        native: 2_000,
    };
    let event = Event::Holdings { held, entropy };
    let (state, action) = step(&state, event);
    let alias = state
        .reshield(Asset::Stable)
        .expect("a stablecoin reshield")
        .owner_alias;
    let (pending, finish) = step(&state, Event::NotLanded(Flight::Reshield(Asset::Stable)));
    let error = advance(&state, event, &[]).expect_err("a read with a reshield in flight");

    let printed = [
        start_printed,
        format!("{state:?}"),
        format!("{pending:#?}"),
        format!("{event:?}"),
        format!("{action:?}"),
        format!("{finish:?}"),
        error.to_string(),
        format!("{error:?}"),
    ];
    for text in &printed {
        for (what, bytes) in [
            ("the one-time key", &key),
            ("the deshield seed", &seed),
            ("the read's randomness", &entropy),
            ("a drawn owner alias", &alias),
            ("the source holding's alias", &source_alias),
        ] {
            assert!(!shows(text, bytes), "{what} is printed: {text}");
        }
        assert!(
            !text.contains(&p.to_string()),
            "the bidder's account: {text}"
        );
    }
    assert!(format!("{state:?}").contains(&f.to_string()), "names F");
}

/// The plans carry what unlinks the one-time account (presentations, openings, aliases) and the
/// bidder's private account; their `Debug` prints none of it.
#[test]
fn no_plan_debug_prints_a_factor_or_the_bidder() {
    let d = deployment();
    let (state, _) = start(59, 0x59, &[]).expect("the flow starts");
    let p = state.from.keys.account();
    let deshields = plan_deshield(&d, &state, inbox(), inbox()).expect("the deshields plan");
    let mut factors: Vec<[u8; 32]> = Vec::new();
    for plan in [&deshields.native, &deshields.stable] {
        for (_, how) in &plan.presented {
            if let SenderPresentation::Blinded(factor) = how {
                factors.push(*factor);
            }
        }
    }
    assert!(!factors.is_empty(), "the deshields present blinded senders");

    let held = Held {
        stable: 5,
        collateral: 0,
        native: 7,
    };
    let reshields =
        sdk::private::draw_reshields(&held, d.stable_def, super::collateral_def(), &[0x4D; 32]);
    for order in &reshields {
        factors.extend([order.owner_alias, order.holding_alias, order.sender]);
    }
    let target = Target::Private(key_set(59).1);
    let plans = plan_reshield(&d, &one_time(0x59), &target, &reshields, inbox())
        .expect("the reshields plan");

    let mut printed = vec![format!("{deshields:?}"), format!("{deshields:#?}")];
    for plan in plans.iter().chain([&deshields.native, &deshields.stable]) {
        printed.push(format!("{plan:?}"));
        printed.push(format!("{:?}", plan.private));
        printed.push(format!("{:?}", plan.fee));
    }
    printed.push(format!("{target:?}"));
    printed.push(format!("{:?}", state.from));
    for text in &printed {
        for factor in &factors {
            assert!(!shows(text, factor), "a factor is printed: {text}");
        }
        assert!(
            !text.contains(&p.to_string()),
            "the bidder's account: {text}"
        );
    }
}
