//! The pending slots (spec §3.8, ADR-081): queueing at the config, `ApplyPending` (49),
//! `CancelPending` (50) and the collateral actor's `CollateralPending` (51).
//!
//! - Queue ([`queue_at_config`], from `SetEngineParams` / `SetSlack` past the admin check): `K`
//!   writes the change into `ext.pending_change` with its eta (the claim plus the config's slack
//!   plus the delay, `engine_core::pending::decide`), claims the time it was queued at
//!   (`system::claim_clock`, so the clock's reply checks the claim, 6078) and ends with
//!   `Proceed` to itself (`system::end_at_config`).
//! - `ApplyPending` ([`on_apply_pending`]): a root at the named config `K`, permissionless and
//!   unsigned (`expect_root`; `system::config_at`: the receiver must be that config). The slot
//!   must hold a change (`NoPendingChange`) that is due at the claim (`ChangeNotDue`); `K`
//!   re-validates it against its current state (the reference price as it is now), writes it
//!   with the slot emptied, claims the clock, sends the change's follow-ups (an engine change's
//!   `AssertCapAtMost` / `AssertSystemIdle`, a slack change's `SlackUpdate`, each accepted only
//!   from `K`) and ends at its `Proceed`. A lowered pause level instead ends as `SetPauseLevel`
//!   does (`pause::apply_level`: `PauseLevelUpdate`, then `Observe { now_ms }` whose clock read
//!   checks the claim); `K` reads no clock on that path.
//! - `CancelPending` ([`on_cancel_pending`]): forwarded by the admin's proxy (`forward_admin`, a
//!   seeded `Probe { Config }` first); `K` accepts it only from `(admin, E)` for its own salt and
//!   empties the slot (`NoPendingChange` when it is empty). Sends nothing.
//! - The collateral target: `K` (with a recorded type, else `NoPendingChange`) relays
//!   `CollateralPending` (51) behind a seeded `Probe { Collateral }` to its collateral actor,
//!   which accepts it only from `K` ([`on_collateral_pending`]). An apply carries `K`'s current
//!   `global_cap` and is followed by `Observe { now_ms }`, whose clock read checks the claim (6078);
//!   `K` itself reads no clock and writes nothing.

use auction_engine_params::{EngineError, args::EngineParamsArgs};
use engine_core::{
    actors::collateral_actor,
    assertions,
    check::{clock_in_range, expect_root, fail},
    classify::{CollateralChange, EngineChange},
    ext::{ConfigExt, validate_risk},
    msg::EngineMsg,
    pending::{CollateralPendingOp, ConfigChange, PendingConfigChange, PendingTarget, due},
    state::{CollateralState, ConfigState},
};
use lee_core::{
    account::AccountId,
    program::{ReceiveInput, Response},
};
use risk_core::RiskError;

use crate::{admin, pause, system};

/// Writes `change`, due at `eta_ms`, into the slot of `config` (the config as the caller leaves
/// it otherwise), replacing whatever it held; claims `now_ms` against the clock and ends at the
/// config's `Proceed`.
pub fn queue_at_config(
    input: &ReceiveInput,
    config: ConfigState,
    change: ConfigChange,
    now_ms: u64,
    eta_ms: u64,
) -> Response {
    let written = with_pending(config, Some(PendingConfigChange { change, eta_ms }));
    let (c, response) = system::claim_clock(written, now_ms);
    system::end_at_config(input, response, &c)
}

/// Root `ApplyPending` at the named config.
pub fn on_apply_pending(
    input: &ReceiveInput,
    config: AccountId,
    target: PendingTarget,
    now_ms: u64,
) -> Response {
    expect_root(input);
    let c = system::config_at(input, config);
    match target {
        PendingTarget::Config => apply_config_slot(input, c, now_ms),
        PendingTarget::Collateral => {
            let def = c
                .collateral_def
                .unwrap_or_else(|| fail(RiskError::NoPendingChange));
            let op = CollateralPendingOp::Apply {
                now_ms,
                global_cap: c.global_cap,
            };
            let collateral = collateral_actor(admin::engine(input), input.receiver.account_id, def);
            admin::to_collateral(
                input,
                Response::keep_state(),
                def,
                &EngineMsg::CollateralPending { op },
            )
            .send_sync(collateral, &EngineMsg::Observe { now_ms })
        }
    }
}

/// The config's own slot: due at `now_ms`, re-validated and written, then its follow-ups.
fn apply_config_slot(input: &ReceiveInput, c: ConfigState, now_ms: u64) -> Response {
    let pending = c
        .ext
        .pending_change
        .clone()
        .unwrap_or_else(|| fail(RiskError::NoPendingChange));
    due(pending.eta_ms, now_ms).unwrap_or_else(|err| fail(err));
    match pending.change {
        ConfigChange::Engine(change) => apply_engine(input, &c, *change, now_ms),
        ConfigChange::Slack {
            slack_ms,
            clock_granularity_ms,
        } => {
            clock_in_range(slack_ms, clock_granularity_ms).unwrap_or_else(|err| fail(err));
            let next = ConfigState {
                slack_ms,
                clock_granularity_ms,
                ..with_pending(c, None)
            };
            let (written, response) = system::claim_clock(next, now_ms);
            let response = admin::slack_followups(input, response, &written);
            system::end_at_config(input, response, &written)
        }
        // The lowered level ends with the same `PauseLevelUpdate` and `Observe { now_ms }` as
        // `SetPauseLevel`; the Observe block checks the claim, so `K` reads no clock here.
        ConfigChange::PauseLevel { level } => {
            let def = c
                .collateral_def
                .unwrap_or_else(|| fail(EngineError::WrongAccount("collateral_def")));
            pause::apply_level(input, with_pending(c, None), def, level, now_ms)
        }
    }
}

/// A queued `SetEngineParams`, re-validated against the config `c` as it is now, with `c`'s
/// current reference price (exempt from the delay).
fn apply_engine(
    input: &ReceiveInput,
    c: &ConfigState,
    change: EngineChange,
    now_ms: u64,
) -> Response {
    let EngineChange {
        params,
        ref_oracle,
        ext,
    } = change;
    let params = EngineParamsArgs {
        protocol_token_ref_price: c.protocol_token_ref_price,
        ..params
    };
    let next = with_pending(
        admin::updated_config(input, c, &params, ref_oracle, &ext),
        None,
    );
    let (written, response) = system::claim_clock(next, now_ms);
    let response = admin::engine_followups(input, response, c, &written);
    system::end_at_config(input, response, &written)
}

/// `CancelPending` at the config, forwarded by the admin's proxy.
pub fn on_cancel_pending(input: &ReceiveInput, salt: u64, target: PendingTarget) -> Response {
    let config = admin::admin_config(input, salt);
    match target {
        PendingTarget::Config => {
            if config.ext.pending_change.is_none() {
                fail(RiskError::NoPendingChange);
            }
            Response::set_state(with_pending(config, None).encode())
        }
        PendingTarget::Collateral => {
            let def = config
                .collateral_def
                .unwrap_or_else(|| fail(RiskError::NoPendingChange));
            let cancel = EngineMsg::CollateralPending {
                op: CollateralPendingOp::Cancel,
            };
            admin::to_collateral(input, Response::keep_state(), def, &cancel)
        }
    }
}

/// `CollateralPending` at a collateral actor, from exactly its config
/// (`assertions::collateral_pending`), with no observation pending (`WrongAccount("pending")`)
/// and a queued change (`NoPendingChange`):
///
/// - `Apply`: due at the claim `now_ms` (`ChangeNotDue`; the config's `Observe` that follows
///   checks the claim), re-validated against the config's current `global_cap` and the risk
///   bounds, then written by [`admin::configured`] with the slot emptied;
/// - `Cancel`: the slot emptied.
///
/// Sends nothing.
pub fn on_collateral_pending(input: &ReceiveInput, op: CollateralPendingOp) -> Response {
    let coll = assertions::collateral_pending(input).unwrap_or_else(|err| fail(err));
    if coll.pending.is_some() {
        fail(EngineError::WrongAccount("pending"));
    }
    let pending = coll
        .ext
        .pending_change()
        .cloned()
        .unwrap_or_else(|| fail(RiskError::NoPendingChange));
    let next = match op {
        CollateralPendingOp::Apply { now_ms, global_cap } => {
            due(pending.eta_ms, now_ms).unwrap_or_else(|err| fail(err));
            let CollateralChange { args, risk } = *pending.change;
            args.validate(global_cap).unwrap_or_else(|err| fail(err));
            validate_risk(&risk, &args).unwrap_or_else(|err| fail(err));
            let ctx = coll.ctx;
            admin::configured(coll, &args, &risk, ctx)
        }
        CollateralPendingOp::Cancel => coll,
    };
    let ext = next.ext.with_pending_change(None);
    Response::set_state(CollateralState { ext, ..next }.encode())
}

/// `config` with its slot set to `pending_change`.
pub(crate) fn with_pending(
    config: ConfigState,
    pending_change: Option<PendingConfigChange>,
) -> ConfigState {
    ConfigState {
        ext: ConfigExt {
            pending_change,
            ..config.ext
        },
        ..config
    }
}
