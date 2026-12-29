//! A position's health and what a liquidation sent now would do, as the host and the engine
//! decide it: the host's own test and seizure split (`mock_host_core`), then the engine's cap
//! check and quote in the order its config and auction run them
//! (`programs/methods/guest/src/bin/engine/{liquidate,auction}.rs`).

use auction_core::{liquidation::LiquidationQuote, math::mul_div_floor, units::RAY};
use auction_engine_params::EngineError;
use engine_core::{
    actors::record_actor,
    host::HostKind,
    liquidation::{AuctionIdentity, SeizeReport, awaiting_seize, quote_seized},
    state::{AuctionState, LiquidationRecordState, QuoteCtx},
};
use lee::{AccountId, Actor};
use mock_host_core::{Position, is_unsafe, position_id, seize_parts, vault_id};
use risk_core::{ChunkLimit, NoRoom, Room, chunk_limit};

use crate::{
    error::{Error, Result},
    market::{Market, read},
    node::Node,
};

const BPS: u128 = 10_000;

/// One position as its host judges it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Health {
    pub position: AccountId,
    pub owner: AccountId,
    pub collateral: u128,
    /// The debt, fees included.
    pub debt: u128,
    /// Collateral over the debt's value at the host's price, rounded down; `None` without debt.
    /// For showing and sorting only: whether it can be liquidated is `liquidatable`.
    pub cr_bps: Option<u64>,
    /// The host's minimum ratio, rounded up.
    pub min_cr_bps: u64,
    /// The host's own test: it would let the engine seize this position now.
    pub liquidatable: bool,
}

/// `position` at the config's host now.
pub fn health(node: &dyn Node, m: &Market, position: AccountId) -> Result<Health> {
    let host = m.d.host;
    match m.d.host_kind {
        HostKind::Mock => {
            let at = Actor::new(position, host.program_account_id);
            let p = read(node, at, "host position", Position::decode)?;
            let expected = position_id(host.program_account_id, p.owner);
            if p.params != host || expected != position {
                return Err(Error::Mismatch {
                    what: "host position",
                    expected: format!("a position of the host {}", host.account_id),
                    found: format!("one of {}", p.params.account_id),
                });
            }
            let position = Health {
                position,
                owner: p.owner,
                collateral: p.collateral,
                debt: p.normalized_debt,
                cr_bps: None,
                min_cr_bps: to_bps_ceil(m.host.min_cr_ray),
                liquidatable: false,
            };
            Ok(at_price(&position, m))
        }
        HostKind::UpstreamStablecoin => Err(Error::Refused(
            "this client can't judge a position of the Logos stablecoin yet; its engine config is \
             read, and its auctions can be bid on"
                .into(),
        )),
    }
}

/// `h` judged at the market `m`. The test host prices by the oracle's number itself, with no check
/// of its age.
#[must_use]
pub fn at_price(h: &Health, m: &Market) -> Health {
    let price = m.reading.price_raw;
    Health {
        cr_bps: cr_bps(h.collateral, h.debt, price),
        liquidatable: is_unsafe(h.collateral, h.debt, price, m.host.min_cr_ray),
        ..*h
    }
}

/// `collateral / (debt × price)` in bps, rounded down.
fn cr_bps(collateral: u128, debt: u128, price_ray: u128) -> Option<u64> {
    if debt == 0 {
        return None;
    }
    let most = Some(u64::MAX);
    let Ok(worth) = mul_div_floor(collateral, RAY, price_ray) else {
        return most;
    };
    mul_div_floor(worth, BPS, debt).map_or(most, |bps| Some(u64::try_from(bps).unwrap_or(u64::MAX)))
}

fn to_bps_ceil(ratio_ray: u128) -> u64 {
    auction_core::math::mul_div_ceil(ratio_ray, BPS, RAY)
        .ok()
        .and_then(|bps| u64::try_from(bps).ok())
        .unwrap_or(u64::MAX)
}

/// What `Liquidate` sent now would open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Liquidation {
    pub health: Health,
    /// The nonce it must carry: how often this position was liquidated before.
    pub nonce: u64,
    pub price_ray: u128,
    pub quote: LiquidationQuote,
    /// The auction as the engine would write it.
    pub opened: AuctionState,
    pub room: Room,
}

/// Quotes a liquidation of `position` now, or says why the engine or the host would refuse it.
/// The checks come in the order the transaction meets them.
pub fn quote_liquidation(node: &dyn Node, m: &Market, position: AccountId) -> Result<Liquidation> {
    let health = health(node, m, position)?;
    let price_ray = m.liquidation_price()?;
    let room = Room {
        type_cap: m.observed.type_cap,
        type_reserved: m.observed.type_reserved,
        global_cap: m.config.global_cap,
        global_reserved: m.config.global_reserved,
    };
    let max_debt = match chunk_limit(
        &room,
        m.observed.penalty_bps,
        m.observed.ext.risk.max_liquidation_debt,
        m.observed.debt_floor,
    ) {
        Ok(ChunkLimit::Unlimited) => u128::MAX,
        Ok(ChunkLimit::Debt(chunk)) => chunk,
        Err(NoRoom) => return Err(EngineError::CapacityExhausted.into()),
    };
    if !health.liquidatable {
        let why = if health.debt == 0 {
            "the position has no debt"
        } else {
            "the position is above the minimum ratio, so it can't be liquidated"
        };
        return Err(Error::Host(why.into()));
    }
    let part = seize_parts(
        health.collateral,
        health.debt,
        max_debt,
        m.observed.debt_floor,
    );
    let nonce = next_nonce(node, m, position)?;
    let ctx = QuoteCtx {
        price_ray,
        global_cap: m.config.global_cap,
        global_reserved: m.config.global_reserved,
        collateral: m.observed.for_quote(),
        min_cr_ray: m.host.min_cr_ray,
    };
    let identity = AuctionIdentity {
        config: m.d.config.account_id,
        position,
        nonce,
        host: m.d.host,
        // Named by the plan; no figure depends on it.
        keeper: AccountId::new([0; 32]),
        start_ms: m.now_ms,
        token: m.d.token,
        stable_def: m.d.stable_def,
    };
    let report = SeizeReport {
        owner: health.owner,
        collateral: part.collateral,
        nominal_debt: part.debt,
    };
    let (opened, quote) = quote_seized(&awaiting_seize(&identity, ctx.clone()), &ctx, &report)?;
    Ok(Liquidation {
        health,
        nonce,
        price_ray,
        quote,
        opened,
        room,
    })
}

/// The actors the host itself touches when it seizes `h`: the position and its vault.
#[must_use]
pub fn host_actors(m: &Market, h: &Health) -> Vec<Actor> {
    match m.d.host_kind {
        HostKind::Mock => {
            let program = m.d.host.program_account_id;
            vec![
                Actor::new(h.position, program),
                m.d.holding(vault_id(program, h.owner)),
            ]
        }
        HostKind::UpstreamStablecoin => sdk::upstream_host_actors(&m.d, h.owner).to_vec(),
    }
}

/// How often `position` was liquidated under this config: the nonce its next auction takes.
pub fn next_nonce(node: &dyn Node, m: &Market, position: AccountId) -> Result<u64> {
    let at = record_actor(m.d.engine, m.d.config.account_id, position);
    if node.state(at)?.is_none() {
        return Ok(0);
    }
    let record = read(
        node,
        at,
        "liquidation record",
        LiquidationRecordState::decode,
    )?;
    Ok(record.count)
}
