//! `SetPauseLevel` past the proxy (spec §3.2.1, ADR-073):
//!
//! - Config `K`: accepts only the admin's proxy `(admin, E)` for its own salt, checks
//!   `level <= 3` (`InvalidConfig`) and that `collateral_def` is its recorded type
//!   (`WrongAccount("collateral_def")`, Plan 9 ruling R9-9). Raising (or re-sending) the level
//!   applies at once ([`apply_level`]); lowering it waits `loosen_delay_ms` in the config's pending
//!   slot, due at its claim plus the config's slack plus the delay (`pending::queue_at_config`,
//!   spec §3.8). Applying writes `ext.system_level`, then
//!   relays `PauseLevelUpdate` behind a seeded `Probe { Collateral }` and `Observe { now_ms }`
//!   unseeded, so the pause clock records the change (as `SetCollateral` does).
//! - Collateral actor: accepts `PauseLevelUpdate` only from its own config, writes
//!   `ext.pause_level` and sends nothing.

use auction_engine_params::EngineError;
use engine_core::{
    actors::collateral_actor,
    assertions,
    check::fail,
    classify::level_change_loosens,
    ext::{CollateralExt, ConfigExt},
    msg::EngineMsg,
    pending::{ConfigChange, Decision, decide},
    state::{CollateralState, ConfigState},
};
use lee_core::{
    account::AccountId,
    program::{ReceiveInput, Response},
};
use risk_core::pause::Level;

use crate::{
    admin::{engine, expect_admin_proxy, to_collateral},
    pending,
};

/// `level` if it is a pause level (0 to 3), else `InvalidConfig`.
fn checked_level(level: u8) -> u8 {
    Level::from_u8(level)
        .map(Level::as_u8)
        .unwrap_or_else(|| fail(EngineError::InvalidConfig))
}

/// `SetPauseLevel` at the config, forwarded by the admin's proxy.
pub fn on_set_pause_level(input: &ReceiveInput, message: &EngineMsg) -> Response {
    let EngineMsg::SetPauseLevel {
        salt,
        collateral_def,
        level,
        now_ms,
    } = message
    else {
        panic!("engine: BadMessage")
    };
    let admin = expect_admin_proxy(input, *salt);
    let config = ConfigState::decode(input.pre_state.as_ref())
        .unwrap_or_else(|| fail(EngineError::WrongAccount("config")));
    if config.admin != admin {
        fail(EngineError::NotAdmin);
    }
    let level = checked_level(*level);
    if config.collateral_def != Some(*collateral_def) {
        fail(EngineError::WrongAccount("collateral_def"));
    }
    let loosens = level_change_loosens(config.ext.system_level, level);
    let delay_ms = config.ext.engine.loosen_delay_ms;
    match decide(loosens, delay_ms, config.slack_ms, *now_ms) {
        Decision::Apply => apply_level(input, config, *collateral_def, level, *now_ms),
        Decision::Queue { eta_ms } => pending::queue_at_config(
            input,
            config,
            ConfigChange::PauseLevel { level },
            *now_ms,
            eta_ms,
        ),
    }
}

/// Writes `level` as the system level and relays it (`PauseLevelUpdate`, then `Observe { now_ms }`
/// so the pause clock records the change). A level that actually changes empties the config's
/// pending slot (a raise is a real tightening); re-sending the current
/// level keeps it. Reads no clock itself: the `Observe` block checks the claim.
pub fn apply_level(
    input: &ReceiveInput,
    config: ConfigState,
    collateral_def: AccountId,
    level: u8,
    now_ms: u64,
) -> Response {
    let changed = config.ext.system_level != level;
    let next = ConfigState {
        ext: ConfigExt {
            system_level: level,
            pending_change: if changed {
                None
            } else {
                config.ext.pending_change.clone()
            },
            ..config.ext
        },
        ..config
    };
    let k = input.receiver.account_id;
    let collateral = collateral_actor(engine(input), k, collateral_def);
    let update = EngineMsg::PauseLevelUpdate { level };
    to_collateral(
        input,
        Response::set_state(next.encode()),
        collateral_def,
        &update,
    )
    .send_sync(collateral, &EngineMsg::Observe { now_ms })
}

/// `PauseLevelUpdate` at a collateral actor, from exactly its config: writes `ext.pause_level`,
/// sends nothing.
pub fn on_pause_level_update(input: &ReceiveInput, level: u8) -> Response {
    let coll = assertions::pause_level_update(input).unwrap_or_else(|err| fail(err));
    let level = checked_level(level);
    let next = CollateralState {
        ext: CollateralExt {
            pause_level: level,
            ..coll.ext.clone()
        },
        ..coll
    };
    Response::set_state(next.encode())
}
