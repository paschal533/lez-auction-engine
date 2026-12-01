//! Observe block at the collateral actor `C = collateral_actor(E, config, def)` (design note §4.1,
//! v0.2.4 `feed.rs` / `observe.rs`), shared by `SetCollateral`, `ObserveFeed`, `Liquidate` and
//! `Bid`:
//!
//! 1. `start` stores a [`PendingObserve`] and sends `ReadState` to the host params actor
//!    (redemption price; its oracle must be ours, ADR-028, and its collateral definition the
//!    type's, ruling R-F2), `ReadState` to the oracle,
//!    `ReadTimestamp { granularity }` to the clock (ADR-083), and `Proceed` to itself; for a
//!    `Bid`, `Proceed` and then `BidCtx` carry the bidder's grants (ADR-084, `grants::lend`).
//! 2. `on_reply` takes each reading only from exactly the actor asked, once; the clock's reply
//!    only from exactly `ctx.clock`, once, and only if the claim holds against it
//!    (`check::clock_reply_holds`, 6078), which sets `clock_ok`.
//! 3. `proceed` (run after every earlier subtree) needs both readings and `clock_ok` (6078
//!    without it: a clock that never answered), runs `feed::observe`,
//!    writes the pause clock, offers a valid reading to the TWAP ring (`feed::record`), clears
//!    the scratch and runs the continuation: nothing more for `SetCollateral` and `ObserveFeed`;
//!    for `Liquidate`, `gate::liquidation_price` (TWAP, deviation breaker), then `LiqCtx` to the
//!    config (row 4); for `Bid`, `gate::bid_pricing` (TWAP anchor, or the D4 fallback on an
//!    invalid feed), then `BidCtx` to the auction (rows 5-6).
//!
//! While an observation is pending the actor accepts nothing but the awaited replies and its
//! own `Proceed` (design note §4.3 c, guard 2).

use auction_engine_params::EngineError;
use borsh::BorshDeserialize;
use engine_core::{
    actors::collateral_actor,
    check::{clock_reply_holds, expect_from, expect_root, fail},
    feed, gate,
    msg::{ClockMsg, EngineMsg},
    state::{BidRequestRec, CollateralState, ObserveThen, OracleReadingRec, PendingObserve},
};
use lee_core::{
    account::{AccountId, Actor},
    program::{ReceiveInput, Response, StateReply, SyncMessage},
};
use mock_host_core::{HostMsg, Params};
use oracle_core::{OracleMsg, OracleState};
use risk_core::RiskError;

use crate::{
    admin::{engine, engine_sender},
    grants,
};

/// A keeper's `Liquidate`, as the proxy forwarded it.
pub struct LiquidateRequest {
    pub config: AccountId,
    pub collateral_def: AccountId,
    pub position: AccountId,
    pub nonce: u64,
    pub now_ms: u64,
}

/// `Liquidate` at the named collateral actor, forwarded by the keeper's proxy `(keeper, E)`: the
/// type must be configured; observe, then hand over to the config.
pub fn on_liquidate(input: &ReceiveInput, r: &LiquidateRequest) -> Response {
    let keeper = engine_sender(input, EngineError::WrongAccount("keeper"));
    if input.receiver != collateral_actor(engine(input), r.config, r.collateral_def) {
        fail(EngineError::WrongAccount("coll_config"));
    }
    let coll = CollateralState::decode(input.pre_state.as_ref())
        .unwrap_or_else(|| fail(EngineError::WrongAccount("coll_config")));
    let then = ObserveThen::Liquidate {
        keeper,
        position: r.position,
        nonce: r.nonce,
    };
    start(input, coll, r.now_ms, then)
}

/// `Observe` at the collateral actor, from exactly its config (after its seeded `Configure`):
/// observe at `now_ms` and only record the pause clock.
pub fn on_observe(input: &ReceiveInput, now_ms: u64) -> Response {
    let coll = CollateralState::decode(input.pre_state.as_ref())
        .unwrap_or_else(|| fail(EngineError::WrongAccount("coll_config")));
    let config = Actor::new(coll.config, engine(input));
    expect_from(input, config, EngineError::NotAdmin);
    start(input, coll, now_ms, ObserveThen::Record)
}

/// Root `ObserveFeed` at the named collateral actor, permissionless (row 3; v0.2.4
/// `observe_feed`): observe at the clock claim `now_ms` and only record the pause clock, so a
/// stale feed is recorded rather than refused. No probe: an unconfigured type is an absent
/// actor, which LEZ refuses to admit before the engine runs.
pub fn on_observe_feed(
    input: &ReceiveInput,
    config: AccountId,
    collateral_def: AccountId,
    now_ms: u64,
) -> Response {
    expect_root(input);
    if input.receiver != collateral_actor(engine(input), config, collateral_def) {
        fail(EngineError::WrongAccount("coll_config"));
    }
    let coll = CollateralState::decode(input.pre_state.as_ref())
        .unwrap_or_else(|| fail(EngineError::WrongAccount("coll_config")));
    start(input, coll, now_ms, ObserveThen::Record)
}

/// Writes `coll` with a fresh pending observation at the clock claim `now_ms` and sends the two
/// reads, the clock read and the `Proceed` sentinel, in that order.
pub fn start(
    input: &ReceiveInput,
    coll: CollateralState,
    now_ms: u64,
    then: ObserveThen,
) -> Response {
    if coll.pending.is_some() {
        fail(EngineError::WrongAccount("pending"));
    }
    let ctx = coll.ctx;
    // ADR-084: a bid's `Proceed` carries the bidder's grants on to `BidCtx` (the collateral actor
    // does not know `T`; the auction narrows to `(bidder, T)`). The reads carry none.
    let lent = match &then {
        ObserveThen::Bid(request) => grants::lend(input, request.bidder),
        ObserveThen::Record | ObserveThen::Liquidate { .. } => Vec::new(),
    };
    let pending = PendingObserve {
        now_ms,
        redemption_ray: None,
        reading: None,
        then,
        min_cr_ray: None,
        clock_ok: false,
    };
    let next = CollateralState {
        pending: Some(pending),
        ..coll
    };
    let read = ClockMsg::ReadTimestamp {
        granularity: ctx.clock_granularity_ms,
    };
    Response::set_state(next.encode())
        .send_sync(ctx.host, &HostMsg::ReadState)
        .send_sync(ctx.oracle, &OracleMsg::ReadState)
        .send_sync(ctx.clock, &read)
        .send(SyncMessage::new(input.receiver, &EngineMsg::Proceed).with_grants(lent))
}

/// A reading for a pending observation, from exactly the host, the oracle or the clock, each
/// once. Anything else (a second reply included) is left to the message dispatch, which refuses
/// it.
pub fn on_reply(input: &ReceiveInput) -> Option<Response> {
    let coll = CollateralState::decode(input.pre_state.as_ref())?;
    let mut pending = coll.pending.clone()?;
    let from = input.from?;
    if from == coll.ctx.host && pending.redemption_ray.is_none() {
        let params = reply_state(input, Params::decode, EngineError::HostMismatch);
        // Ruling R-F2: the type must be the collateral the host holds, or the engine would price
        // and auction the host's collateral under another type's parameters.
        if params.collateral_def != coll.collateral_definition_id {
            fail(EngineError::HostMismatch);
        }
        // ADR-028: the price comes from the oracle the host's health gate uses.
        if params.oracle != coll.ctx.oracle {
            fail(EngineError::OracleMismatch);
        }
        pending.redemption_ray = Some(params.redemption_price_ray);
        pending.min_cr_ray = Some(params.min_cr_ray);
    } else if from == coll.ctx.oracle && pending.reading.is_none() {
        let oracle = reply_state(input, OracleState::decode, EngineError::OracleMismatch);
        pending.reading = Some(OracleReadingRec {
            price_raw: oracle.price_ray,
            confidence_raw: oracle.confidence,
            timestamp_ms: oracle.timestamp_ms,
        });
    } else if from == coll.ctx.clock && !pending.clock_ok {
        let ctx = coll.ctx;
        clock_reply_holds(
            &input.message,
            pending.now_ms,
            ctx.slack_ms,
            ctx.clock_granularity_ms,
        )
        .unwrap_or_else(|err| fail(err));
        pending.clock_ok = true;
    } else {
        return None;
    }
    let next = CollateralState {
        pending: Some(pending),
        ..coll
    };
    Some(Response::set_state(next.encode()))
}

/// The `StateReply`'s state decoded with `decode`, or `err`.
fn reply_state<T>(input: &ReceiveInput, decode: fn(&[u8]) -> Option<T>, err: EngineError) -> T {
    let reply = StateReply::try_from_slice(&input.message).unwrap_or_else(|_| fail(err));
    decode(reply.state.as_ref()).unwrap_or_else(|| fail(err))
}

/// The sentinel at the collateral actor (the caller checked it came from the actor itself), with
/// `coll` the receiver's state the caller already decoded (`read::proceed`).
pub fn proceed(input: &ReceiveInput, coll: CollateralState) -> Response {
    let pending = coll
        .pending
        .clone()
        .unwrap_or_else(|| fail(EngineError::WrongAccount("proceed")));
    let r_ray = pending
        .redemption_ray
        .unwrap_or_else(|| fail(EngineError::HostMismatch));
    // The host's reply sets both fields together; a missing ratio is the same refusal. Every
    // `ObserveThen` branch needs it (bids and records too), so it is read here for all of them.
    let min_cr_ray = pending
        .min_cr_ray
        .unwrap_or_else(|| fail(EngineError::HostMismatch));
    let reading = pending
        .reading
        .unwrap_or_else(|| fail(EngineError::OracleMismatch))
        .to_core();
    // Ruling R13-4: no observation completes on a claim the clock did not answer.
    if !pending.clock_ok {
        fail(RiskError::ClockClaim);
    }
    let now_ms = pending.now_ms;
    let obs = feed::observe(&coll, &reading, r_ray, now_ms, coll.ctx.slack_ms)
        .unwrap_or_else(|err| fail(err));
    let cleared = CollateralState {
        pending: None,
        ..coll.with_pause_clock(obs.clock)
    };
    let seen = Seen {
        observed: feed::record(&cleared, &reading, &obs, now_ms),
        obs,
        r_ray,
        min_cr_ray,
        now_ms,
    };
    let response = Response::set_state(seen.observed.encode());
    match pending.then {
        ObserveThen::Record => response,
        ObserveThen::Bid(request) => bid_then(input, response, &seen, &request),
        ObserveThen::Liquidate {
            keeper,
            position,
            nonce,
        } => liquidate_then(input, response, &seen, (keeper, position, nonce)),
    }
}

/// What `proceed` observed: the state it writes (pause clock and ring updated, scratch cleared),
/// the observation, the redemption price, the host's minimum ratio and the clock claim.
struct Seen {
    observed: CollateralState,
    obs: feed::Observed,
    r_ray: u128,
    min_cr_ray: u128,
    now_ms: u64,
}

/// `Bid`'s continuation: the bid price (`gate::bid_pricing`: live, or the D4 fallback on an
/// invalid feed), then `BidCtx` to the auction with the whole pricing, carrying the bidder's
/// grants this `Proceed` holds (ADR-084).
fn bid_then(
    input: &ReceiveInput,
    response: Response,
    seen: &Seen,
    request: &BidRequestRec,
) -> Response {
    let pricing = gate::bid_pricing(&seen.observed, &seen.obs, seen.r_ray, seen.now_ms)
        .unwrap_or_else(|err| fail(err));
    let (probe, auction, ctx) =
        crate::bid::bid_ctx(input, &seen.observed, (&pricing, seen.now_ms), request);
    let lent = grants::lend(input, request.bidder);
    response
        .send(probe)
        .send(SyncMessage::new(auction, &ctx).with_grants(lent))
}

/// `Liquidate`'s continuation: the TWAP-backed liquidation price (`gate::liquidation_price`),
/// then `LiqCtx` to the config with the observed state, ring stripped (`for_quote`).
fn liquidate_then(
    input: &ReceiveInput,
    response: Response,
    seen: &Seen,
    (keeper, position, nonce): (AccountId, AccountId, u64),
) -> Response {
    let price_ray = gate::liquidation_price(&seen.observed, &seen.obs, seen.r_ray, seen.now_ms)
        .unwrap_or_else(|err| fail(err));
    let config = Actor::new(seen.observed.config, engine(input));
    let ctx = EngineMsg::LiqCtx {
        position,
        nonce,
        keeper,
        now_ms: seen.now_ms,
        price_ray,
        collateral: Box::new(seen.observed.for_quote()),
        min_cr_ray: seen.min_cr_ray,
    };
    response.send_sync(config, &ctx)
}
