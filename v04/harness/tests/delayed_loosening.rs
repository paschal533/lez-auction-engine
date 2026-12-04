//! Tighten now, loosen after a delay (spec §3.8, ADR-081) at the config's pending slot:
//!
//! - an admin `SetEngineParams` / `SetSlack` that only tightens applies at once (and clears the
//!   slot); one that loosens anything waits `loosen_delay_ms` in `ConfigExt.pending_change`,
//!   due at its clock-checked claim plus the slack and the delay, so the wait is at least the
//!   delay however far the claim lags the clock;
//! - `ApplyPending` (49) is a permissionless root at the named config, refused before the eta
//!   (`ChangeNotDue`) and re-validated against the config as it is then;
//! - `CancelPending` (50) is the admin's, through its proxy (`NoPendingChange` when empty).
//!
//! The world is `World::new_delayed(DELAY)` (protocol token on, legacy engine parameters but the
//! delay) at `T0`; `harness::invariants::check` runs after every send.

use auction_engine_params::{EngineError, args::EngineParamsArgs};
use engine_core::{
    check::fail_text,
    classify::EngineChange,
    msg::EngineMsg,
    pending::{ConfigChange, PendingConfigChange, PendingTarget},
};
use harness::{
    World, expect_revert, invariants,
    pending::T0,
    system::TAKER,
    world::{CLOCK_GRANULARITY_MS, RAY, SALT, SLACK_MS},
};
use lee::error::LeeError;
use lee_core::program::TransactionEvent;
use risk_core::RiskError;

/// The world's `loosen_delay_ms`.
const DELAY: u64 = 86_400_000;
/// How long after its claim a queued change is due: the slack in force plus the delay.
const DUE: u64 = SLACK_MS + DELAY;
/// The taker's stablecoin, minted by the host (as in the debt tests).
const TAKER_STABLE: u128 = 1_000;
/// The unsafe position's collateral and debt (unsafe at the redemption price, 1 RAY).
const COLLATERAL: u128 = 500_000;
const DEBT: u128 = 600_000;

type Sent = Result<Vec<TransactionEvent>, LeeError>;

/// The world's engine parameters, protocol token on.
fn params() -> EngineParamsArgs {
    EngineParamsArgs {
        protocol_token_enabled: true,
        ..World::engine_params()
    }
}

fn delayed() -> World {
    let w = World::new_delayed(DELAY);
    invariants::check(&w);
    w
}

fn checked(w: &World, sent: Sent) -> Sent {
    invariants::check(w);
    sent
}

/// The admin's `SetEngineParams` with `params`, the config's own reference oracle and engine
/// parameters, claiming `now_ms`.
fn set_at(w: &mut World, params: EngineParamsArgs, now_ms: u64) -> Sent {
    let c = w.config_state();
    let msg = w.set_engine_params_msg_at(params, c.ext.engine, c.protocol_token_oracle, now_ms);
    let key = w.admin_key.clone();
    let sent = w.send_engine(w.admin, &[&key], &msg);
    checked(w, sent)
}

/// [`set_at`] claiming the world's time.
fn set(w: &mut World, params: EngineParamsArgs) -> Sent {
    let now_ms = w.now_ms;
    set_at(w, params, now_ms)
}

/// The admin's `SetSlack` with `slack_ms`, claiming the world's time.
fn set_slack(w: &mut World, slack_ms: u64) -> Sent {
    let msg = w.set_slack_msg(slack_ms, CLOCK_GRANULARITY_MS);
    let key = w.admin_key.clone();
    let sent = w.send_engine(w.admin, &[&key], &msg);
    checked(w, sent)
}

fn apply(w: &mut World) -> Sent {
    let sent = w.apply_pending(PendingTarget::Config);
    checked(w, sent)
}

fn cancel(w: &mut World) -> Sent {
    let msg = w.cancel_pending_msg(PendingTarget::Config);
    let key = w.admin_key.clone();
    let sent = w.send_engine(w.admin, &[&key], &msg);
    checked(w, sent)
}

fn pending(w: &World) -> Option<PendingConfigChange> {
    w.config_state().ext.pending_change
}

/// The slot holding `params` (with the config's reference oracle and engine parameters) due at
/// `eta_ms`.
fn queued(w: &World, params: EngineParamsArgs, eta_ms: u64) -> Option<PendingConfigChange> {
    let c = w.config_state();
    Some(PendingConfigChange {
        change: ConfigChange::Engine(Box::new(EngineChange {
            params,
            ref_oracle: c.protocol_token_oracle,
            ext: c.ext.engine,
        })),
        eta_ms,
    })
}

fn with_cap(p: &EngineParamsArgs, global_cap: u128) -> EngineParamsArgs {
    EngineParamsArgs {
        global_cap,
        ..p.clone()
    }
}

fn wrong(name: &'static str) -> String {
    fail_text(EngineError::WrongAccount(name))
}

#[test]
fn tightening_applies_at_once() {
    let mut w = delayed();
    let p = params();
    set(&mut w, with_cap(&p, p.global_cap - 1)).expect("a tightening applies");
    let c = w.config_state();
    assert_eq!(c.global_cap, p.global_cap - 1);
    assert_eq!(c.ext.pending_change, None);
}

#[test]
fn loosening_waits_the_delay() {
    let mut w = delayed();
    let p = params();
    let raised = with_cap(&p, p.global_cap + 1);
    set(&mut w, raised.clone()).expect("a loosening queues");
    assert_eq!(w.config_state().global_cap, p.global_cap);
    assert_eq!(pending(&w), queued(&w, raised, T0 + DUE));

    w.set_now_ms(T0 + DUE);
    apply(&mut w).expect("applies once due");
    let c = w.config_state();
    assert_eq!(c.global_cap, p.global_cap + 1);
    assert_eq!(c.ext.pending_change, None);
}

#[test]
fn apply_before_eta_is_refused() {
    let mut w = delayed();
    let p = params();
    let raised = with_cap(&p, p.global_cap + 1);
    set(&mut w, raised.clone()).expect("a loosening queues");
    let slot = pending(&w);

    w.set_now_ms(T0 + DUE - 1);
    expect_revert(apply(&mut w), &fail_text(RiskError::ChangeNotDue));
    assert_eq!(pending(&w), slot);
    assert_eq!(w.config_state().global_cap, p.global_cap);

    w.set_now_ms(T0 + DUE);
    apply(&mut w).expect("applies at the eta");
    assert_eq!(w.config_state().global_cap, p.global_cap + 1);
}

#[test]
fn apply_is_permissionless_after_eta() {
    let mut w = delayed();
    let p = params();
    set(&mut w, with_cap(&p, p.global_cap + 1)).expect("a loosening queues");
    w.set_now_ms(T0 + DUE);
    // `apply_pending_at` sends the root at the config with no signer at all.
    let sent = w.apply_pending_at(PendingTarget::Config, T0 + DUE);
    checked(&w, sent).expect("anyone applies a due change");
    assert_eq!(w.config_state().global_cap, p.global_cap + 1);
    assert_eq!(pending(&w), None);
}

#[test]
fn cancel_is_admin_only() {
    let mut w = delayed();
    let p = params();
    set(&mut w, with_cap(&p, p.global_cap + 1)).expect("a loosening queues");
    let slot = pending(&w);
    assert!(slot.is_some());
    let msg = w.cancel_pending_msg(PendingTarget::Config);

    // The stranger's own proxy forwards to the stranger's (absent) config.
    let (stranger_key, stranger) = w.chain.key("stranger");
    w.chain.fund(stranger, 1);
    let sent = w.send_engine(stranger, &[&stranger_key], &msg);
    expect_revert(checked(&w, sent), &wrong("config"));
    assert_eq!(pending(&w), slot);

    // A root straight at the config.
    let (config, actors) = (w.config, w.proxy_actors(w.admin, &msg));
    let sent = w.chain.send(config, &actors, &[], &msg);
    expect_revert(checked(&w, sent), &fail_text(EngineError::NotAdmin));
    assert_eq!(pending(&w), slot);

    cancel(&mut w).expect("the admin cancels");
    assert_eq!(pending(&w), None);
    expect_revert(cancel(&mut w), &fail_text(RiskError::NoPendingChange));
    assert_eq!(w.config_state().global_cap, p.global_cap);
}

#[test]
fn a_new_change_replaces_the_pending_one() {
    let mut w = delayed();
    let p = params();
    set(&mut w, with_cap(&p, p.global_cap + 1)).expect("queues +1");
    w.set_now_ms(T0 + 5);
    let plus_two = with_cap(&p, p.global_cap + 2);
    set(&mut w, plus_two.clone()).expect("queues +2");
    assert_eq!(pending(&w), queued(&w, plus_two, T0 + 5 + DUE));

    set(&mut w, with_cap(&p, p.global_cap - 1)).expect("a tightening applies");
    assert_eq!(w.config_state().global_cap, p.global_cap - 1);
    assert_eq!(pending(&w), None);
}

#[test]
fn ref_price_step_is_exempt() {
    let mut w = delayed();
    let p = params();
    let price = p.protocol_token_ref_price * 3 / 2;
    let priced = EngineParamsArgs {
        protocol_token_ref_price: price,
        ..p.clone()
    };
    set(&mut w, priced.clone()).expect("a price step alone applies");
    assert_eq!(w.config_state().protocol_token_ref_price, price);
    assert_eq!(pending(&w), None);

    // A mixed change: the price is written now, the cap is queued.
    let mixed = EngineParamsArgs {
        protocol_token_ref_price: price * 3 / 2,
        ..with_cap(&p, p.global_cap + 1)
    };
    set(&mut w, mixed.clone()).expect("a mixed change queues");
    let c = w.config_state();
    assert_eq!(c.protocol_token_ref_price, price * 3 / 2);
    assert_eq!(c.global_cap, p.global_cap);
    assert_eq!(pending(&w), queued(&w, mixed, T0 + DUE));
}

#[test]
fn apply_keeps_the_current_ref_price() {
    let mut w = delayed();
    let p = params();
    let p1 = p.protocol_token_ref_price * 3 / 2;
    let mixed = EngineParamsArgs {
        protocol_token_ref_price: p1,
        ..with_cap(&p, p.global_cap + 1)
    };
    set(&mut w, mixed).expect("a mixed change queues");
    let slot = pending(&w);

    // The price moves again, alone and at once; the queued cap stays queued.
    let p2 = p1 * 3 / 2;
    let priced = EngineParamsArgs {
        protocol_token_ref_price: p2,
        ..p.clone()
    };
    set(&mut w, priced).expect("a price step alone applies");
    assert_eq!(w.config_state().protocol_token_ref_price, p2);
    assert_eq!(pending(&w), slot);

    w.set_now_ms(T0 + DUE);
    apply(&mut w).expect("applies once due");
    let c = w.config_state();
    assert_eq!(c.protocol_token_ref_price, p2);
    assert_eq!(c.global_cap, p.global_cap + 1);
    assert_eq!(c.ext.pending_change, None);
}

#[test]
fn apply_respects_the_system_auction_lock() {
    let mut w = delayed();
    w.book_shortfall();
    w.fund_bidder(TAKER, TAKER_STABLE);
    let sent = w.start_debt(0);
    checked(&w, sent).expect("a debt auction starts");

    let off = EngineParamsArgs {
        protocol_token_enabled: false,
        ..params()
    };
    set(&mut w, off).expect("queued: no lock check yet");
    let slot = pending(&w);
    assert!(slot.is_some());

    w.set_now_ms(T0 + DUE);
    expect_revert(apply(&mut w), &fail_text(EngineError::ProtocolTokenLocked));
    assert_eq!(pending(&w), slot);
    assert!(w.config_state().protocol_token.is_some());

    // Past the debt auction's TTL (14_400_000 ms < DELAY): close it, then apply.
    let sent = w.close_debt(0);
    checked(&w, sent).expect("the debt auction closes");
    apply(&mut w).expect("applies once the system is idle");
    assert_eq!(w.config_state().protocol_token, None);
    assert_eq!(pending(&w), None);
}

#[test]
fn legacy_delay_zero_is_instant() {
    let p = params();
    let mut w = World::with_system(p.clone());
    w.set_now_ms(T0);
    invariants::check(&w);
    set(&mut w, with_cap(&p, p.global_cap + 1)).expect("applies at once");
    assert_eq!(w.config_state().global_cap, p.global_cap + 1);
    set_slack(&mut w, SLACK_MS + 1_000).expect("applies at once");
    let c = w.config_state();
    assert_eq!(c.slack_ms, SLACK_MS + 1_000);
    assert_eq!(c.ext.pending_change, None);
    assert_eq!(w.collateral_state().ctx.slack_ms, SLACK_MS + 1_000);
}

#[test]
fn resending_the_current_engine_params_applies_at_once() {
    // The reference oracle disabled (the stored slot `None`, its max age kept as sent) ...
    let mut w = delayed();
    let before = w.config_state();
    set(&mut w, params()).expect("re-sending today's values applies");
    assert_eq!(w.config_state(), before);

    // ... and enabled, with its actor.
    let enabled = EngineParamsArgs {
        ref_oracle_enabled: true,
        ..params()
    };
    let mut w = World::new_delayed_with(DELAY, enabled.clone());
    invariants::check(&w);
    let before = w.config_state();
    assert!(before.protocol_token_oracle.is_some());
    set(&mut w, enabled).expect("re-sending today's values applies");
    assert_eq!(w.config_state(), before);
}

#[test]
fn queued_change_claim_is_checked_against_the_clock() {
    let mut w = delayed();
    let p = params();
    let raised = with_cap(&p, p.global_cap + 1);
    let before = w.config_state();
    expect_revert(
        set_at(&mut w, raised.clone(), T0 + 1),
        &fail_text(RiskError::ClockClaim),
    );
    assert_eq!(w.config_state(), before);

    // A claim a whole slack behind is due no earlier than a change queued at the clock itself.
    set_at(&mut w, raised.clone(), T0 - SLACK_MS).expect("a claim a whole slack behind");
    assert_eq!(pending(&w), queued(&w, raised, T0 + DELAY));
}

/// A delay no longer than the slack is still a wait of the whole delay: a change queued with a
/// claim a whole slack behind the clock is not due in the block that queued it, on any of the
/// config's three queue paths.
#[test]
fn a_delay_within_the_slack_still_waits_the_whole_delay() {
    const SHORT: u64 = SLACK_MS;
    let lagging = T0 - SLACK_MS;

    // SetEngineParams.
    let mut w = World::new_delayed(SHORT);
    let p = params();
    let raised = with_cap(&p, p.global_cap + 1);
    set_at(&mut w, raised.clone(), lagging).expect("a loosening queues");
    assert_eq!(pending(&w), queued(&w, raised, T0 + SHORT));
    expect_revert(apply(&mut w), &fail_text(RiskError::ChangeNotDue));
    w.set_now_ms(T0 + SHORT - 1);
    expect_revert(apply(&mut w), &fail_text(RiskError::ChangeNotDue));
    w.set_now_ms(T0 + SHORT);
    apply(&mut w).expect("applies a whole delay after the queueing block");
    assert_eq!(w.config_state().global_cap, p.global_cap + 1);

    // SetSlack.
    let mut w = World::new_delayed(SHORT);
    let wider = EngineMsg::SetSlack {
        salt: SALT,
        slack_ms: SLACK_MS + 1_000,
        clock_granularity_ms: CLOCK_GRANULARITY_MS,
        now_ms: lagging,
    };
    let admin_key = w.admin_key.clone();
    let sent = w.send_engine(w.admin, &[&admin_key], &wider);
    checked(&w, sent).expect("a wider slack queues");
    assert_eq!(pending(&w).map(|slot| slot.eta_ms), Some(T0 + SHORT));
    expect_revert(apply(&mut w), &fail_text(RiskError::ChangeNotDue));
    assert_eq!(w.config_state().slack_ms, SLACK_MS);

    // SetPauseLevel, lowered.
    let mut w = World::new_delayed(SHORT);
    set_level(&mut w, 2).expect("raising is instant");
    let lower = EngineMsg::SetPauseLevel {
        salt: SALT,
        collateral_def: w.collateral_def,
        level: 0,
        now_ms: lagging,
    };
    let admin_key = w.admin_key.clone();
    let sent = w.send_engine(w.admin, &[&admin_key], &lower);
    checked(&w, sent).expect("lowering queues");
    assert_eq!(pending(&w), level_slot(0, T0 + SHORT));
    expect_revert(apply(&mut w), &fail_text(RiskError::ChangeNotDue));
    assert_eq!(levels(&w), (2, 2));
}

#[test]
fn queued_change_claim_beyond_the_slack_is_refused() {
    let mut w = delayed();
    let p = params();
    let raised = with_cap(&p, p.global_cap + 1);
    let before = w.config_state();
    // One millisecond more than a whole slack behind the clock: the direction that would shorten
    // the delay, since an old claim gives an early due time.
    expect_revert(
        set_at(&mut w, raised, T0 - SLACK_MS - 1),
        &fail_text(RiskError::ClockClaim),
    );
    assert_eq!(w.config_state(), before);
    assert_eq!(pending(&w), None);
}

#[test]
fn a_narrower_slack_clears_a_queued_engine_change() {
    let mut w = delayed();
    queue_engine_loosening(&mut w);

    let narrower = SLACK_MS - 1_000;
    set_slack(&mut w, narrower).expect("a narrower slack applies at once");
    assert_eq!(w.config_state().slack_ms, narrower);
    assert_eq!(w.collateral_state().ctx.slack_ms, narrower);
    assert_eq!(pending(&w), None, "a real tightening clears the slot");

    // Nothing is left to apply.
    w.set_now_ms(T0 + DUE);
    expect_revert(apply(&mut w), &fail_text(RiskError::NoPendingChange));
}

#[test]
fn slack_raise_is_delayed() {
    let mut w = delayed();
    let wider = SLACK_MS + 1_000;
    set_slack(&mut w, wider).expect("a wider slack queues");
    assert_eq!(
        pending(&w),
        Some(PendingConfigChange {
            change: ConfigChange::Slack {
                slack_ms: wider,
                clock_granularity_ms: CLOCK_GRANULARITY_MS,
            },
            eta_ms: T0 + DUE,
        })
    );
    assert_eq!(w.config_state().slack_ms, SLACK_MS);

    w.set_now_ms(T0 + DUE);
    apply(&mut w).expect("applies once due");
    assert_eq!(w.config_state().slack_ms, wider);
    assert_eq!(w.collateral_state().ctx.slack_ms, wider);
    assert_eq!(pending(&w), None);

    set_slack(&mut w, SLACK_MS).expect("a narrower slack applies at once");
    assert_eq!(w.config_state().slack_ms, SLACK_MS);
    assert_eq!(w.collateral_state().ctx.slack_ms, SLACK_MS);
    assert_eq!(pending(&w), None);
}

#[test]
fn apply_pending_needs_the_named_config() {
    let mut w = delayed();
    let p = params();
    let msg = w.apply_pending_msg(PendingTarget::Config, T0);
    let actors = w.apply_pending_actors();

    // Rooted at the collateral actor instead of the config it names.
    let collateral = w.collateral;
    let sent = w.chain.send(collateral, &actors, &[], &msg);
    expect_revert(checked(&w, sent), &wrong("config"));

    // Rooted at the config, naming a fresh account as the config.
    let (_, fresh) = w.chain.key("fresh");
    let named_fresh = EngineMsg::ApplyPending {
        config: fresh,
        target: PendingTarget::Config,
        now_ms: T0,
    };
    let config = w.config;
    let sent = w.chain.send(config, &actors, &[], &named_fresh);
    expect_revert(checked(&w, sent), &wrong("config"));

    // The named config with an empty slot.
    expect_revert(apply(&mut w), &fail_text(RiskError::NoPendingChange));
    assert_eq!(w.config_state().global_cap, p.global_cap);
}

/// The admin's `SetPauseLevel` to `level`, claiming the world's time.
fn set_level(w: &mut World, level: u8) -> Sent {
    let sent = w.set_pause_level(level);
    checked(w, sent)
}

/// The slot holding a lowered pause level, due at `eta_ms`.
fn level_slot(level: u8, eta_ms: u64) -> Option<PendingConfigChange> {
    Some(PendingConfigChange {
        change: ConfigChange::PauseLevel { level },
        eta_ms,
    })
}

/// Both stored levels (the config's and the type's), which must agree.
fn levels(w: &World) -> (u8, u8) {
    (
        w.config_state().ext.system_level,
        w.collateral_state().ext.pause_level,
    )
}

/// Queues an engine loosening (`global_cap + 1`) at the world's time and returns the slot.
fn queue_engine_loosening(w: &mut World) -> Option<PendingConfigChange> {
    let p = params();
    let raised = p.global_cap.checked_add(1).expect("fits");
    set(w, with_cap(&p, raised)).expect("a loosening queues");
    let slot = pending(w);
    assert!(slot.is_some());
    slot
}

#[test]
fn lowering_the_pause_level_is_delayed() {
    let mut w = delayed();
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.set_price(RAY);
    set_level(&mut w, 2).expect("raising is instant");
    assert_eq!(levels(&w), (2, 2));

    set_level(&mut w, 0).expect("lowering queues");
    assert_eq!(levels(&w), (2, 2));
    assert_eq!(pending(&w), level_slot(0, T0 + DUE));
    let sent = w.liquidate(position, 0);
    expect_revert(checked(&w, sent), &fail_text(RiskError::LiquidationsPaused));

    w.set_now_ms(T0 + DUE - 1);
    expect_revert(apply(&mut w), &fail_text(RiskError::ChangeNotDue));
    assert_eq!(levels(&w), (2, 2));
    assert_eq!(pending(&w), level_slot(0, T0 + DUE));

    w.set_now_ms(T0 + DUE);
    w.set_price(RAY);
    apply(&mut w).expect("applies once due");
    assert_eq!(levels(&w), (0, 0));
    assert_eq!(pending(&w), None);
    let sent = w.liquidate(position, 0);
    checked(&w, sent).expect("the type liquidates again");
}

/// The Observe at the apply records the pause clock (here: closes a level-3 pause).
#[test]
fn applying_a_lowered_level_records_the_pause_clock() {
    let mut w = delayed();
    w.set_price(RAY / 2);
    set_level(&mut w, 3).expect("raising is instant");
    assert_eq!(w.collateral_state().paused_since_ms, Some(T0));
    set_level(&mut w, 0).expect("lowering queues");
    assert_eq!(w.collateral_state().paused_since_ms, Some(T0));

    w.set_now_ms(T0 + DUE);
    w.set_price(RAY / 2);
    apply(&mut w).expect("applies once due");
    assert_eq!(levels(&w), (0, 0));
    assert_eq!(w.collateral_state().paused_since_ms, None);
}

#[test]
fn raising_the_pause_level_clears_a_pending_lower() {
    let mut w = delayed();
    set_level(&mut w, 2).expect("raising is instant");
    set_level(&mut w, 0).expect("lowering queues");
    assert_eq!(pending(&w), level_slot(0, T0 + DUE));
    set_level(&mut w, 3).expect("raising is instant");
    assert_eq!(levels(&w), (3, 3));
    assert_eq!(pending(&w), None);
}

/// A raised level is a real tightening, so it clears a queued change of any kind.
#[test]
fn raising_the_pause_level_clears_a_queued_engine_loosening() {
    let mut w = delayed();
    queue_engine_loosening(&mut w);
    set_level(&mut w, 1).expect("raising is instant");
    assert_eq!(levels(&w), (1, 1));
    assert_eq!(pending(&w), None);
}

/// Re-sending the current level changes nothing, so a queued change stays.
#[test]
fn resending_the_current_pause_level_keeps_a_queued_change() {
    let mut w = delayed();
    set_level(&mut w, 2).expect("raising is instant");
    let slot = queue_engine_loosening(&mut w);
    set_level(&mut w, 2).expect("the same level applies");
    assert_eq!(levels(&w), (2, 2));
    assert_eq!(pending(&w), slot);

    let mut w = delayed();
    let slot = queue_engine_loosening(&mut w);
    set_level(&mut w, 0).expect("the same level applies");
    assert_eq!(pending(&w), slot);
}

#[test]
fn a_queued_pause_level_replaces_a_queued_engine_loosening() {
    let mut w = delayed();
    set_level(&mut w, 2).expect("raising is instant");
    queue_engine_loosening(&mut w);
    set_level(&mut w, 1).expect("lowering queues");
    assert_eq!(pending(&w), level_slot(1, T0 + DUE));
    assert_eq!(levels(&w), (2, 2));
}

#[test]
fn a_queued_pause_level_claim_is_checked_against_the_clock() {
    let mut w = delayed();
    set_level(&mut w, 2).expect("raising is instant");
    let before = w.config_state();
    let msg = EngineMsg::SetPauseLevel {
        salt: SALT,
        collateral_def: w.collateral_def,
        level: 0,
        now_ms: T0 + 1,
    };
    let key = w.admin_key.clone();
    let sent = w.send_engine(w.admin, &[&key], &msg);
    expect_revert(checked(&w, sent), &fail_text(RiskError::ClockClaim));
    assert_eq!(w.config_state(), before);
}

#[test]
fn apply_pending_claim_ahead_of_the_clock_is_refused() {
    let mut w = delayed();
    queue_engine_loosening(&mut w);
    let slot = pending(&w);
    let before = w.config_state();

    w.set_now_ms(T0 + DUE - 1);
    let sent = w.apply_pending_at(PendingTarget::Config, T0 + DUE);
    expect_revert(checked(&w, sent), &fail_text(RiskError::ClockClaim));
    assert_eq!(pending(&w), slot);
    assert_eq!(w.config_state(), before);
}

#[test]
fn apply_pending_level_claim_ahead_of_the_clock_is_refused() {
    let mut w = delayed();
    set_level(&mut w, 2).expect("raising is instant");
    set_level(&mut w, 0).expect("lowering queues");
    let before = w.config_state();
    let collateral = w.collateral_state();

    w.set_now_ms(T0 + DUE - 1);
    let sent = w.apply_pending_at(PendingTarget::Config, T0 + DUE);
    expect_revert(checked(&w, sent), &fail_text(RiskError::ClockClaim));
    assert_eq!(pending(&w), level_slot(0, T0 + DUE));
    assert_eq!(w.config_state(), before);
    assert_eq!(w.collateral_state(), collateral);
    assert_eq!(levels(&w), (2, 2));
}
