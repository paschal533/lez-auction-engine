//! Every message the engine sends its host and its oracles, and every reply of theirs it
//! decodes: the one place that knows their encodings, as `token` is for the token program.
//! The config's [`HostKind`], named at `Init`, selects the encoding of everything about the
//! host and its price oracle: the mock host and our oracle, or upstream's stablecoin
//! (`engine_core::upstream`) and the standard price read.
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
    host::{HostKind, HostSeen, HostView, NO_ACCUMULATOR_RAY},
    state::OracleReadingRec,
    upstream, upstream_math,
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

/// `message` to `to` as it is: upstream's messages are fixed bytes, not values this crate
/// encodes.
fn raw(to: Actor, message: Vec<u8>) -> SyncMessage {
    SyncMessage {
        to,
        message,
        pda_seeds: Default::default(),
        grants: Default::default(),
    }
}

/// A read of the host's state at `host`; the reply is read by [`view`].
pub fn read_state(kind: HostKind, host: Actor) -> SyncMessage {
    match kind {
        HostKind::Mock => SyncMessage::new(host, &HostMsg::ReadState),
        HostKind::UpstreamStablecoin => raw(host, upstream::READ_STATE.to_vec()),
    }
}

/// A read of the price at `oracle`; the reply is read by [`reading`].
pub fn read_price(kind: HostKind, oracle: Actor) -> SyncMessage {
    match kind {
        HostKind::Mock => SyncMessage::new(oracle, &OracleMsg::ReadState),
        HostKind::UpstreamStablecoin => raw(oracle, upstream::READ_PRICE.to_vec()),
    }
}

/// A read of the reference oracle `oracle`; the reply is read by [`reference`].
pub fn read_reference(oracle: Actor) -> SyncMessage {
    SyncMessage::new(oracle, &OracleMsg::ReadState)
}

/// The seizure `s`, which the host accepts only from its bound engine actor. The mock host
/// takes it at `host`, in debt units. Upstream's stablecoin takes it at the position's own
/// actor `(position, host's program)`, in normalized debt: the limits are converted with the
/// accumulator bounds `seen` in this observation, each to the side that keeps the engine's own
/// limit whatever the accumulator is within them (decision D3): the most debt with the upper
/// bound, the least remainder with the lower.
pub fn seize(kind: HostKind, host: Actor, s: &Seizure, seen: Option<&HostSeen>) -> SyncMessage {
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
        HostKind::UpstreamStablecoin => {
            let seen = seen.unwrap_or_else(|| fail(EngineError::HostMismatch));
            let max_debt = upstream_math::max_normalized(s.max_debt, seen.accumulator_hi_ray)
                .unwrap_or_else(|e| fail(e));
            let min_remainder =
                upstream_math::min_remainder_normalized(s.min_remainder, seen.accumulator_lo_ray)
                    .unwrap_or_else(|e| fail(e));
            let position = Actor::new(s.position, host.program_account_id);
            let request =
                upstream::liquidate_position(s.custody, s.reply_to, max_debt, min_remainder);
            raw(position, request)
        }
    }
}

/// The freeze of new debt at `host`, which accepts it only from its bound engine actor.
pub fn freeze(kind: HostKind, host: Actor) -> SyncMessage {
    match kind {
        HostKind::Mock => SyncMessage::new(host, &HostMsg::EngineFreezeNewDebt),
        HostKind::UpstreamStablecoin => raw(host, upstream::FREEZE.to_vec()),
    }
}

/// The clock claim a host state is read for: `now_ms`, which the clock holds within
/// `slack_ms`. [`Claim::NONE`] where no time is claimed (`Init`, which takes only the host's
/// identifiers).
#[derive(Clone, Copy)]
pub struct Claim {
    pub now_ms: u64,
    pub slack_ms: u64,
}

impl Claim {
    pub const NONE: Self = Self {
        now_ms: 0,
        slack_ms: 0,
    };
}

/// The host's state from its reply to [`read_state`], as of `claim`; anything else is
/// `HostMismatch`.
pub fn view(kind: HostKind, input: &ReceiveInput, claim: Claim) -> HostView {
    match kind {
        HostKind::Mock => mock_view(input),
        HostKind::UpstreamStablecoin => upstream_view(input, claim),
    }
}

/// The stablecoin's engine state in a `StateReply`, its two lazily compounded values taken to
/// the claim (`upstream::host_view`). A position's state, or anything else, is not a host.
fn upstream_view(input: &ReceiveInput, claim: Claim) -> HostView {
    let err = EngineError::HostMismatch;
    let reply = StateReply::try_from_slice(&input.message).unwrap_or_else(|_| fail(err));
    let head = upstream::EngineHead::decode(reply.state.as_ref()).unwrap_or_else(|| fail(err));
    upstream::host_view(&head, claim.now_ms, claim.slack_ms).unwrap_or_else(|e| fail(e))
}

/// What an observation keeps of `view` for the price reply and the seizure, on a kind that
/// needs it.
pub fn seen(kind: HostKind, view: &HostView) -> Option<Box<HostSeen>> {
    match kind {
        HostKind::Mock => None,
        HostKind::UpstreamStablecoin => Some(Box::new(HostSeen {
            stable_def: view.stable_def,
            accumulator_lo_ray: view.accumulator_lo_ray,
            accumulator_hi_ray: view.accumulator_hi_ray,
        })),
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

/// The price reading in the oracle's reply to [`read_price`], for the collateral type
/// `collateral_def`; anything else is `OracleMismatch`. On upstream's kind the reply names its
/// pair, which must be the stablecoin `seen` in the host's reply of the same observation and the
/// collateral, in either order; the host is asked first, so a price that arrives before the
/// host's state is not an awaited reply (`HostMismatch`).
pub fn reading(
    kind: HostKind,
    input: &ReceiveInput,
    seen: Option<&HostSeen>,
    collateral_def: AccountId,
) -> OracleReadingRec {
    let err = EngineError::OracleMismatch;
    match kind {
        HostKind::Mock => reference(input).unwrap_or_else(|| fail(err)),
        HostKind::UpstreamStablecoin => {
            let seen = seen.unwrap_or_else(|| fail(EngineError::HostMismatch));
            let price = upstream::OraclePrice::decode(&input.message).unwrap_or_else(|| fail(err));
            upstream::reading(&price, seen.stable_def, collateral_def).unwrap_or_else(|e| fail(e))
        }
    }
}

/// Whether `input` is a reply to [`read_price`] that holds a price.
pub fn is_price(kind: HostKind, input: &ReceiveInput) -> bool {
    match kind {
        HostKind::Mock => reference(input).is_some(),
        HostKind::UpstreamStablecoin => upstream::OraclePrice::decode(&input.message).is_some(),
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
