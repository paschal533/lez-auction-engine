//! Tighten now, loosen after a delay (spec §3.8, ADR-081) at the collateral actor's pending slot:
//!
//! - an admin `SetCollateral` that only tightens applies at once (and clears the slot, unless it
//!   resends the current values); one that loosens anything waits `loosen_delay_ms` in
//!   `CollateralExt.ledger.pending_change`, due at its clock-checked claim plus the slack and
//!   the delay;
//! - `ApplyPending { target: Collateral }` (49) is a permissionless root at the config, which
//!   relays `CollateralPending { Apply }` (51) with its current `global_cap` and then `Observe`;
//!   the collateral actor refuses it before the eta (`ChangeNotDue`) and re-validates it;
//! - `CancelPending { target: Collateral }` (50) is the admin's, relayed as
//!   `CollateralPending { Cancel }`; the collateral actor accepts 51 only from its own config.
//!
//! The world is `World::new_delayed(DELAY)` (protocol token on, legacy engine parameters but the
//! delay) at `T0`; `harness::invariants::check` runs after every send.

use auction_engine_params::{
    EngineError,
    args::{CollateralArgs, EngineParamsArgs},
};
use engine_core::{
    check::fail_text,
    classify::CollateralChange,
    msg::EngineMsg,
    pending::{CollateralPendingOp, PendingCollateralChange, PendingTarget},
};
use harness::{
    World, expect_revert, invariants,
    pending::T0,
    world::{RAY, SALT, SLACK_MS},
};
use lee::error::LeeError;
use lee_core::program::TransactionEvent;
use risk_core::{RiskArgs, RiskError};

/// The world's `loosen_delay_ms`.
const DELAY: u64 = 86_400_000;
/// How long after its claim a queued change is due: the slack in force plus the delay.
const DUE: u64 = SLACK_MS + DELAY;
/// The unsafe position's collateral and debt (unsafe at the redemption price, 1 RAY).
const COLLATERAL: u128 = 500_000;
const DEBT: u128 = 600_000;

type Sent = Result<Vec<TransactionEvent>, LeeError>;

fn delayed() -> World {
    let w = World::new_delayed(DELAY);
    invariants::check(&w);
    w
}

fn checked(w: &World, sent: Sent) -> Sent {
    invariants::check(w);
    sent
}

/// The admin's `SetCollateral` with `args` and the legacy risk parameters, claiming the world's
/// time.
fn set(w: &mut World, args: CollateralArgs) -> Sent {
    let msg = w.set_collateral_msg_with(args, RiskArgs::legacy());
    let key = w.admin_key.clone();
    let sent = w.send_engine(w.admin, &[&key], &msg);
    checked(w, sent)
}

/// The admin's `SetCollateral` with `args` and the legacy risk parameters, claiming `now_ms`.
fn set_at(w: &mut World, args: CollateralArgs, now_ms: u64) -> Sent {
    let msg = EngineMsg::SetCollateral {
        salt: SALT,
        collateral_def: w.collateral_def,
        args,
        now_ms,
        risk: Box::new(RiskArgs::legacy()),
    };
    let key = w.admin_key.clone();
    let sent = w.send_engine(w.admin, &[&key], &msg);
    checked(w, sent)
}

fn apply(w: &mut World) -> Sent {
    let sent = w.apply_pending(PendingTarget::Collateral);
    checked(w, sent)
}

fn cancel(w: &mut World) -> Sent {
    let msg = w.cancel_pending_msg(PendingTarget::Collateral);
    let key = w.admin_key.clone();
    let sent = w.send_engine(w.admin, &[&key], &msg);
    checked(w, sent)
}

/// The slot holding `args` with the legacy risk parameters, due at `eta_ms`.
fn queued(args: CollateralArgs, eta_ms: u64) -> Option<PendingCollateralChange> {
    Some(PendingCollateralChange {
        change: Box::new(CollateralChange {
            args,
            risk: RiskArgs::legacy(),
        }),
        eta_ms,
    })
}

/// The world's collateral arguments with `max_oracle_age_ms` one longer (always delayed).
fn older_age() -> CollateralArgs {
    let args = World::collateral_args();
    CollateralArgs {
        max_oracle_age_ms: args.max_oracle_age_ms.checked_add(1).expect("fits"),
        ..args
    }
}

/// The world's collateral arguments with the keeper tip one lower (a tightening).
fn lower_tip() -> CollateralArgs {
    let args = World::collateral_args();
    CollateralArgs {
        tip: args.tip.checked_sub(1).expect("a tip above 0"),
        ..args
    }
}

#[test]
fn collateral_loosening_waits_the_delay() {
    let mut w = delayed();
    let age = World::collateral_args().max_oracle_age_ms;
    set(&mut w, older_age()).expect("a loosening queues");
    assert_eq!(w.collateral_state().max_oracle_age_ms, age);
    assert_eq!(w.collateral_pending(), queued(older_age(), T0 + DUE));

    w.set_now_ms(T0 + DUE - 1);
    expect_revert(apply(&mut w), &fail_text(RiskError::ChangeNotDue));
    assert_eq!(w.collateral_state().max_oracle_age_ms, age);
    assert_eq!(w.collateral_pending(), queued(older_age(), T0 + DUE));

    w.set_now_ms(T0 + DUE);
    apply(&mut w).expect("applies once due");
    assert_eq!(
        w.collateral_state().max_oracle_age_ms,
        older_age().max_oracle_age_ms
    );
    assert_eq!(w.collateral_pending(), None);
    // Nothing else is left behind: an untouched ledger is `None` again.
    assert_eq!(w.collateral_state().ext.ledger, None);
}

#[test]
fn collateral_tightening_applies_at_once() {
    let mut w = delayed();
    set(&mut w, lower_tip()).expect("a tightening applies");
    assert_eq!(w.collateral_state().tip, lower_tip().tip);
    assert_eq!(w.collateral_pending(), None);

    // A real tightening clears a queued change (whatever it was).
    set(&mut w, older_age()).expect("a loosening queues");
    assert!(w.collateral_pending().is_some());
    let tighter = CollateralArgs {
        // Below the world's 5_000_000.
        type_cap: 4_000_000,
        ..lower_tip()
    };
    set(&mut w, tighter.clone()).expect("a tightening applies");
    let c = w.collateral_state();
    assert_eq!(c.type_cap, tighter.type_cap);
    assert_eq!(
        c.max_oracle_age_ms,
        World::collateral_args().max_oracle_age_ms
    );
    assert_eq!(w.collateral_pending(), None);
}

#[test]
fn unpausing_the_type_is_delayed() {
    let mut w = delayed();
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.set_price(RAY);
    let paused = CollateralArgs {
        admin_paused: true,
        ..World::collateral_args()
    };
    set(&mut w, paused).expect("pausing applies at once");
    assert!(w.collateral_state().admin_paused);
    assert_eq!(w.collateral_pending(), None);

    set(&mut w, World::collateral_args()).expect("unpausing queues");
    assert!(w.collateral_state().admin_paused);
    assert_eq!(
        w.collateral_pending(),
        queued(World::collateral_args(), T0 + DUE)
    );
    let sent = w.liquidate(position, 0);
    expect_revert(checked(&w, sent), &fail_text(EngineError::Paused));

    // Due, with a fresh price, but not applied yet: still paused.
    w.set_now_ms(T0 + DUE);
    w.set_price(RAY);
    let sent = w.liquidate(position, 0);
    expect_revert(checked(&w, sent), &fail_text(EngineError::Paused));

    apply(&mut w).expect("applies once due");
    assert!(!w.collateral_state().admin_paused);
    let sent = w.liquidate(position, 0);
    checked(&w, sent).expect("the type liquidates again");
}

/// Review Focus 2: re-sending the current values loosens nothing, so it applies at once; the
/// whole collateral state round-trips through `SetCollateral` unchanged.
#[test]
fn resending_the_current_collateral_applies_at_once() {
    let mut w = delayed();
    // Observe once at `T0`, so the resend's own observation at `T0` changes nothing.
    let sent = w.observe_feed(T0);
    checked(&w, sent).expect("the feed is observed");
    let before = w.collateral_state();
    set(&mut w, World::collateral_args()).expect("re-sending today's values applies");
    assert_eq!(w.collateral_state(), before);
    assert_eq!(w.collateral_pending(), None);
}

/// Decision 2 (as at the config): a resend of the current values changes no guarded value, so it
/// leaves a queued change in place.
#[test]
fn resending_the_current_collateral_keeps_a_queued_change() {
    let mut w = delayed();
    set(&mut w, older_age()).expect("a loosening queues");
    let slot = w.collateral_pending();
    assert!(slot.is_some());
    set(&mut w, World::collateral_args()).expect("re-sending today's values applies");
    assert_eq!(w.collateral_pending(), slot);
    assert_eq!(
        w.collateral_state().max_oracle_age_ms,
        World::collateral_args().max_oracle_age_ms
    );
}

/// Review Focus 5: the apply re-validates the queued type cap against the config's global cap as
/// it is at the apply.
#[test]
fn apply_revalidates_against_the_current_global_cap() {
    let mut w = delayed();
    let raised = CollateralArgs {
        type_cap: 9_000_000,
        ..World::collateral_args()
    };
    set(&mut w, raised.clone()).expect("a raised type cap queues");
    let slot = w.collateral_pending();
    assert_eq!(slot, queued(raised, T0 + DUE));

    let c = w.config_state();
    let lowered = EngineParamsArgs {
        protocol_token_enabled: true,
        global_cap: 8_000_000,
        ..World::engine_params()
    };
    let msg = w.set_engine_params_msg_at(lowered, c.ext.engine, c.protocol_token_oracle, T0);
    let key = w.admin_key.clone();
    let sent = w.send_engine(w.admin, &[&key], &msg);
    checked(&w, sent).expect("a lower global cap applies at once");
    assert_eq!(w.config_state().global_cap, 8_000_000);

    w.set_now_ms(T0 + DUE);
    expect_revert(apply(&mut w), &fail_text(EngineError::TypeCapAboveGlobal));
    assert_eq!(w.collateral_pending(), slot);
    assert_eq!(
        w.collateral_state().type_cap,
        World::collateral_args().type_cap
    );
}

/// Review Focus 4: `CollateralPending` is accepted only from the type's own config; a root sent
/// straight to the collateral actor is refused, whatever its op.
#[test]
fn collateral_pending_only_from_its_config() {
    let mut w = delayed();
    set(&mut w, older_age()).expect("a loosening queues");
    let slot = w.collateral_pending();
    w.set_now_ms(T0 + DUE);
    let apply_op = CollateralPendingOp::Apply {
        now_ms: T0 + DUE,
        global_cap: u128::MAX,
    };
    for op in [apply_op, CollateralPendingOp::Cancel] {
        let msg = EngineMsg::CollateralPending { op };
        let collateral = w.collateral;
        let sent = w.chain.send(collateral, &[collateral], &[], &msg);
        expect_revert(checked(&w, sent), &fail_text(EngineError::NotAdmin));
        assert_eq!(w.collateral_pending(), slot, "{op:?}");
    }
}

#[test]
fn cancel_collateral_pending() {
    let mut w = delayed();
    set(&mut w, older_age()).expect("a loosening queues");
    assert!(w.collateral_pending().is_some());
    cancel(&mut w).expect("the admin cancels");
    assert_eq!(w.collateral_pending(), None);
    assert_eq!(w.collateral_state().ext.ledger, None);
    expect_revert(cancel(&mut w), &fail_text(RiskError::NoPendingChange));

    w.set_now_ms(T0 + DUE);
    expect_revert(apply(&mut w), &fail_text(RiskError::NoPendingChange));
    assert_eq!(
        w.collateral_state().max_oracle_age_ms,
        World::collateral_args().max_oracle_age_ms
    );
}

#[test]
fn collateral_apply_claim_ahead_of_the_clock_is_refused() {
    let mut w = delayed();
    set(&mut w, older_age()).expect("a loosening queues");
    let slot = w.collateral_pending();
    let before = w.collateral_state();

    w.set_now_ms(T0 + DUE - 1);
    let sent = w.apply_pending_at(PendingTarget::Collateral, T0 + DUE);
    expect_revert(checked(&w, sent), &fail_text(RiskError::ClockClaim));
    assert_eq!(w.collateral_pending(), slot);
    assert_eq!(w.collateral_state(), before);
}

#[test]
fn a_second_collateral_loosening_replaces_the_first() {
    let mut w = delayed();
    set(&mut w, older_age()).expect("the first loosening queues");
    assert_eq!(w.collateral_pending(), queued(older_age(), T0 + DUE));

    w.set_now_ms(T0 + 5);
    let older_still = CollateralArgs {
        max_oracle_age_ms: older_age().max_oracle_age_ms.checked_add(1).expect("fits"),
        ..World::collateral_args()
    };
    set(&mut w, older_still.clone()).expect("the second loosening queues");
    assert_eq!(w.collateral_pending(), queued(older_still, T0 + 5 + DUE));
}

#[test]
fn cancel_collateral_pending_is_admin_only() {
    let mut w = delayed();
    set(&mut w, older_age()).expect("a loosening queues");
    let slot = w.collateral_pending();
    assert!(slot.is_some());
    let msg = w.cancel_pending_msg(PendingTarget::Collateral);

    // The stranger's own proxy forwards to the stranger's (absent) config.
    let (stranger_key, stranger) = w.chain.key("stranger");
    w.chain.fund(stranger, 1);
    let sent = w.send_engine(stranger, &[&stranger_key], &msg);
    expect_revert(
        checked(&w, sent),
        &fail_text(EngineError::WrongAccount("config")),
    );
    assert_eq!(w.collateral_pending(), slot);

    // A root straight at the config.
    let (config, actors) = (w.config, w.proxy_actors(w.admin, &msg));
    let sent = w.chain.send(config, &actors, &[], &msg);
    expect_revert(checked(&w, sent), &fail_text(EngineError::NotAdmin));
    assert_eq!(w.collateral_pending(), slot);
}

#[test]
fn queued_collateral_claim_is_checked_against_the_clock() {
    let mut w = delayed();
    let before = w.collateral_state();

    // One millisecond ahead of the clock.
    expect_revert(
        set_at(&mut w, older_age(), T0 + 1),
        &fail_text(RiskError::ClockClaim),
    );
    // One millisecond more than a whole slack behind: the direction that would shorten the delay.
    expect_revert(
        set_at(&mut w, older_age(), T0 - SLACK_MS - 1),
        &fail_text(RiskError::ClockClaim),
    );
    assert_eq!(w.collateral_state(), before);
    assert_eq!(w.collateral_pending(), None);

    // Exactly a whole slack behind still queues, due no earlier than a change queued at the
    // clock itself.
    set_at(&mut w, older_age(), T0 - SLACK_MS).expect("a claim a whole slack behind");
    assert_eq!(w.collateral_pending(), queued(older_age(), T0 + DELAY));
}

/// A delay no longer than the slack is still a wait of the whole delay: a `SetCollateral` queued
/// with a claim a whole slack behind the clock is not due in the block that queued it.
#[test]
fn a_collateral_delay_within_the_slack_still_waits_the_whole_delay() {
    const SHORT: u64 = SLACK_MS;
    let mut w = World::new_delayed(SHORT);
    invariants::check(&w);
    let age = World::collateral_args().max_oracle_age_ms;
    set_at(&mut w, older_age(), T0 - SLACK_MS).expect("a loosening queues");
    assert_eq!(w.collateral_pending(), queued(older_age(), T0 + SHORT));

    expect_revert(apply(&mut w), &fail_text(RiskError::ChangeNotDue));
    w.set_now_ms(T0 + SHORT - 1);
    expect_revert(apply(&mut w), &fail_text(RiskError::ChangeNotDue));
    assert_eq!(w.collateral_state().max_oracle_age_ms, age);

    w.set_now_ms(T0 + SHORT);
    apply(&mut w).expect("applies a whole delay after the queueing block");
    assert_eq!(
        w.collateral_state().max_oracle_age_ms,
        older_age().max_oracle_age_ms
    );
}

#[test]
fn a_shortfall_booked_while_a_change_is_queued_leaves_the_slot_alone() {
    let mut w = delayed();
    set(&mut w, older_age()).expect("a loosening queues");
    let slot = w.collateral_pending();
    assert_eq!(slot, queued(older_age(), T0 + DUE));
    assert_eq!(w.collateral_state().ext.deficit_booked(), 0);

    // A real `Release` books a shortfall at the collateral actor while the slot is full.
    let booked = w.book_shortfall();
    invariants::check(&w);
    assert!(booked > 0, "a shortfall is booked");
    assert_eq!(w.collateral_state().ext.deficit_booked(), booked);
    assert!(w.collateral_state().ext.ledger.is_some());
    assert_eq!(w.collateral_pending(), slot, "same change, same due time");

    // The change still applies once due, and the deficit survives it.
    w.set_now_ms(T0 + DUE);
    w.set_price(RAY);
    apply(&mut w).expect("applies once due");
    assert_eq!(
        w.collateral_state().max_oracle_age_ms,
        older_age().max_oracle_age_ms
    );
    assert_eq!(w.collateral_pending(), None);
    assert_eq!(w.collateral_state().ext.deficit_booked(), booked);
}

#[test]
fn a_mixed_collateral_change_queues_whole() {
    let mut w = delayed();
    let before = w.collateral_state();
    let mixed = CollateralArgs {
        // A tightening (a lower tip) next to a loosening (a longer oracle age).
        tip: lower_tip().tip,
        max_oracle_age_ms: older_age().max_oracle_age_ms,
        ..World::collateral_args()
    };
    set(&mut w, mixed.clone()).expect("a mixed change queues");

    // Nothing live moved: the tightening half is not applied early either.
    let c = w.collateral_state();
    assert_eq!(c.tip, before.tip);
    assert_eq!(c.max_oracle_age_ms, before.max_oracle_age_ms);
    assert_eq!(w.collateral_pending(), queued(mixed.clone(), T0 + DUE));

    w.set_now_ms(T0 + DUE);
    apply(&mut w).expect("applies once due");
    let c = w.collateral_state();
    assert_eq!(c.tip, mixed.tip);
    assert_eq!(c.max_oracle_age_ms, mixed.max_oracle_age_ms);
    assert_eq!(w.collateral_pending(), None);
}
