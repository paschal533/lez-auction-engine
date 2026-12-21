//! Every message the engine sends its host and its oracles, and every reply of theirs it
//! decodes: the one place that knows their encodings, as `token` is for the token program.
//! The config's [`HostKind`], named at `Init`, selects the encoding of everything about the
//! host and its price oracle. Only [`HostKind::Mock`] is implemented: every function refuses
//! [`HostKind::UpstreamStablecoin`] with `HostMismatch`, and `Init` reads the oracle and the
//! host through here, so no config of that kind can be created.
//!
//! - The host: its state read ([`read_state`], answered with a `StateReply` that [`view`]
//!   decodes), the seizure request ([`seize`]) and the freeze of new debt ([`freeze`]). The
//!   host's report of a seizure is the engine's own `EngineMsg::Seized` (ruling R-P1) and is
//!   decoded with the engine's messages.
//! - The price oracle: its read ([`read_price`]) and the reading in its reply ([`reading`],
//!   [`is_price`]).
//! - The reference oracle of the protocol token's price, our own oracle whatever the host's
//!   kind: [`read_reference`] and [`reference`].

use auction_engine_params::EngineError;
use borsh::BorshDeserialize;
use engine_core::{
    check::fail,
    host::{HostKind, HostView, NO_ACCUMULATOR_RAY},
    state::OracleReadingRec,
};
use lee_core::{
    account::{AccountId, Actor},
    program::{ReceiveInput, StateReply, SyncMessage},
};
use mock_host_core::{HostMsg, Params};
use oracle_core::{OracleMsg, OracleState};

/// What one seizure asks of the host: the position, the collateral holding the seized part is
/// paid to, the actor the report goes to, the most debt to take and the least debt a position
/// may keep.
pub struct Seizure {
    pub position: AccountId,
    pub custody: AccountId,
    pub reply_to: Actor,
    pub max_debt: u128,
    pub min_remainder: u128,
}

/// The refusal of a host kind this engine does not speak yet.
fn unsupported() -> ! {
    fail(EngineError::HostMismatch)
}

/// A read of the host's state at `host`; the reply is read by [`view`].
pub fn read_state(kind: HostKind, host: Actor) -> SyncMessage {
    match kind {
        HostKind::Mock => SyncMessage::new(host, &HostMsg::ReadState),
        HostKind::UpstreamStablecoin => unsupported(),
    }
}

/// A read of the price at `oracle`; the reply is read by [`reading`].
pub fn read_price(kind: HostKind, oracle: Actor) -> SyncMessage {
    match kind {
        HostKind::Mock => SyncMessage::new(oracle, &OracleMsg::ReadState),
        HostKind::UpstreamStablecoin => unsupported(),
    }
}

/// A read of the reference oracle `oracle`; the reply is read by [`reference`].
pub fn read_reference(oracle: Actor) -> SyncMessage {
    SyncMessage::new(oracle, &OracleMsg::ReadState)
}

/// The seizure `s`, addressed to the host `host`, which accepts it only from its bound engine
/// actor.
pub fn seize(kind: HostKind, host: Actor, s: &Seizure) -> SyncMessage {
    match kind {
        HostKind::Mock => {
            let msg = HostMsg::LiquidatePosition {
                position: s.position,
                custody: s.custody,
                reply_to: s.reply_to,
                max_debt: s.max_debt,
                min_remainder: s.min_remainder,
            };
            SyncMessage::new(host, &msg)
        }
        HostKind::UpstreamStablecoin => unsupported(),
    }
}

/// The freeze of new debt at `host`, which accepts it only from its bound engine actor.
pub fn freeze(kind: HostKind, host: Actor) -> SyncMessage {
    match kind {
        HostKind::Mock => SyncMessage::new(host, &HostMsg::EngineFreezeNewDebt),
        HostKind::UpstreamStablecoin => unsupported(),
    }
}

/// The host's state from its reply to [`read_state`]; anything else is `HostMismatch`.
pub fn view(kind: HostKind, input: &ReceiveInput) -> HostView {
    match kind {
        HostKind::Mock => mock_view(input),
        HostKind::UpstreamStablecoin => unsupported(),
    }
}

/// The mock host's `Params` in a `StateReply`.
fn mock_view(input: &ReceiveInput) -> HostView {
    let err = EngineError::HostMismatch;
    let reply = StateReply::try_from_slice(&input.message).unwrap_or_else(|_| fail(err));
    let params = Params::decode(reply.state.as_ref()).unwrap_or_else(|| fail(err));
    HostView {
        stable_def: params.stable_def,
        token: params.token,
        collateral_def: params.collateral_def,
        oracle: params.oracle,
        redemption_ray: params.redemption_price_ray,
        min_cr_ray: params.min_cr_ray,
        accumulator_lo_ray: NO_ACCUMULATOR_RAY,
        accumulator_hi_ray: NO_ACCUMULATOR_RAY,
    }
}

/// The price reading in the oracle's reply to [`read_price`]; anything else is `OracleMismatch`.
pub fn reading(kind: HostKind, input: &ReceiveInput) -> OracleReadingRec {
    match kind {
        HostKind::Mock => reference(input).unwrap_or_else(|| fail(EngineError::OracleMismatch)),
        HostKind::UpstreamStablecoin => unsupported(),
    }
}

/// Whether `input` is a reply to [`read_price`] that holds a price.
pub fn is_price(kind: HostKind, input: &ReceiveInput) -> bool {
    match kind {
        HostKind::Mock => reference(input).is_some(),
        HostKind::UpstreamStablecoin => unsupported(),
    }
}

/// The reading in the reference oracle's reply to [`read_reference`], if it holds one.
pub fn reference(input: &ReceiveInput) -> Option<OracleReadingRec> {
    let reply = StateReply::try_from_slice(&input.message).ok()?;
    let oracle = OracleState::decode(reply.state.as_ref())?;
    Some(OracleReadingRec {
        price_raw: oracle.price_ray,
        confidence_raw: oracle.confidence,
        timestamp_ms: oracle.timestamp_ms,
    })
}
