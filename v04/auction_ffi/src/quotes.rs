//! The quote views (`quote_*`): what an action would do if it were sent now. The engine's own
//! functions price everything; this maps them to JSON.

use engine_core::{feed, state::AccountingState};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    auctions,
    ctx::Ctx,
    cursor, dec as decimal,
    envelope::parse,
    error::Result,
    figures::{dec, default_slippage, max_in, min_out, slippage},
    health::{self, Liquidation},
    id::Id,
    market::Market,
    system::{self, Books, Kind},
    view::{market, position_rows},
};

#[derive(Deserialize)]
struct BidRequest {
    auction: Id,
    #[serde(with = "decimal")]
    coin_in_max: u128,
    #[serde(default = "default_slippage")]
    slippage_bps: u32,
}

/// `{auction, coin_in_max, slippage_bps}` -> the fill, and `min_out`, the bound `prepare` sends.
pub fn bid(ctx: &Ctx, req: &Value) -> Result<Value> {
    let r: BidRequest = parse(req)?;
    let bps = slippage(r.slippage_bps)?;
    let m = market(ctx)?;
    let a = auctions::load(ctx.node.as_ref(), &m, r.auction.0)?;
    let core = a.to_core()?;
    let q = auctions::quote_bid(&m, &a, r.coin_in_max, 0)?;
    let fill = &q.outcome.fill;
    Ok(json!({
        "auction": r.auction,
        "now_ms": m.now_ms,
        "t_eff_ms": auctions::elapsed(&m, &a),
        "discount_ray": dec(fill.discount_ray),
        "redemption_ray": dec(m.host.redemption_ray),
        "price_ray": dec(q.price_ray),
        "stale_price": q.stale_price,
        "remaining_target": dec(core.amount_to_raise.saturating_sub(core.raised())),
        "collateral_left": dec(core.collateral_left),
        "coin_in_max": dec(r.coin_in_max),
        "charged": dec(fill.charged),
        "collateral_out": dec(fill.collateral_out),
        "slippage_bps": bps,
        "min_out": dec(min_out(fill.collateral_out, bps)),
        "debt_part": dec(fill.debt_part),
        "penalty_part": dec(fill.penalty_part),
        "ends_auction": fill.ends_auction,
    }))
}

#[must_use]
pub fn liquidation_json(m: &Market, q: &Liquidation) -> Value {
    let auction = m.d.auction(q.health.position, q.nonce).account_id;
    let start = q.opened.to_core().map(|core| core.schedule.discount_ray(0));
    json!({
        "position": Id(q.health.position),
        "owner": Id(q.health.owner),
        "liquidatable": q.health.liquidatable,
        "nonce": q.nonce,
        "auction": Id(auction),
        "now_ms": m.now_ms,
        "collateral": dec(q.health.collateral),
        "nominal_debt": dec(q.health.debt),
        "redemption_ray": dec(m.host.redemption_ray),
        "price_ray": dec(q.price_ray),
        // One liquidation may take only part of a large position.
        "partial": q.quote.debt_principal < q.health.debt,
        "debt_principal": dec(q.quote.debt_principal),
        "amount_to_raise": dec(q.quote.amount_to_raise),
        "reserve": dec(q.quote.reserve),
        "keeper_reward": dec(q.quote.keeper_reward),
        "lot": dec(q.quote.lot),
        "seized": dec(q.quote.seized),
        "start_discount_ray": start.map_or(Value::Null, dec),
        "type_cap": dec(q.room.type_cap),
        "type_reserved": dec(q.room.type_reserved),
        "global_cap": dec(q.room.global_cap),
        "global_reserved": dec(q.room.global_reserved),
    })
}

#[derive(Deserialize)]
struct PositionRequest {
    position: Id,
}

/// `{position}` -> what `Liquidate` would open; an error when it would be refused.
pub fn liquidation(ctx: &Ctx, req: &Value) -> Result<Value> {
    let PositionRequest { position } = parse(req)?;
    let m = market(ctx)?;
    let q = health::quote_liquidation(ctx.node.as_ref(), &m, position.0)?;
    Ok(liquidation_json(&m, &q))
}

#[derive(Deserialize)]
struct TakeRequest {
    #[serde(with = "decimal")]
    amount: u128,
    #[serde(default = "default_slippage")]
    slippage_bps: u32,
}

pub fn take_surplus(ctx: &Ctx, req: &Value) -> Result<Value> {
    take(ctx, req, Kind::Surplus)
}

pub fn take_debt(ctx: &Ctx, req: &Value) -> Result<Value> {
    take(ctx, req, Kind::Debt)
}

/// The bound a take of `kind` sends for `tokens` quoted: the most paid in, or the least minted.
#[must_use]
pub fn take_limit(kind: Kind, tokens: u128, slippage_bps: u32) -> u128 {
    match kind {
        Kind::Surplus => max_in(tokens, slippage_bps),
        Kind::Debt => min_out(tokens, slippage_bps),
    }
}

/// `{amount, slippage_bps}` -> the take of the latest auction of `kind`.
fn take(ctx: &Ctx, req: &Value, kind: Kind) -> Result<Value> {
    let r: TakeRequest = parse(req)?;
    let bps = slippage(r.slippage_bps)?;
    let node = ctx.node.as_ref();
    let m = market(ctx)?;
    let q = system::quote_take(node, &m, &Books::load(node, &m)?, kind, r.amount)?;
    Ok(json!({
        "nonce": q.nonce,
        "now_ms": m.now_ms,
        "filled": dec(q.filled),
        "tokens": dec(q.tokens),
        "lot_left_after": dec(q.lot_left_after),
        "slippage_bps": bps,
        "limit": dec(take_limit(kind, q.tokens, bps)),
    }))
}

#[derive(Deserialize)]
struct SettleDebtRequest {
    #[serde(default, with = "decimal::opt")]
    amount: Option<u128>,
}

/// `{amount?}` -> what `settle_debt` would burn from the buffer now.
pub fn settle_debt(ctx: &Ctx, req: &Value) -> Result<Value> {
    let SettleDebtRequest { amount } = parse(req)?;
    let node = ctx.node.as_ref();
    let Books { acc, buffer, .. } = Books::load(node, &market(ctx)?)?;
    let (next, burned) = acc.core().settle_debt(amount.unwrap_or(u128::MAX), buffer);
    let next = AccountingState::with_core(&acc, &next);
    Ok(json!({
        "amount": dec(burned),
        "buffer_before": dec(buffer),
        "buffer_after": dec(buffer.saturating_sub(burned)),
        "unbacked_before": dec(acc.unbacked_debt),
        "unbacked_after": dec(next.unbacked_debt),
        "debt_on_auction": dec(acc.debt_on_auction),
    }))
}

#[derive(Deserialize)]
struct PriceRequest {
    #[serde(with = "decimal")]
    price: u128,
}

/// `{price}` -> whether the engine would accept `price` (RAY) if the oracle published it now, why
/// not, and each scanned position's ratio now and at that price.
pub fn price(ctx: &Ctx, req: &Value) -> Result<Value> {
    let PriceRequest { price } = parse(req)?;
    let m = market(ctx)?;
    let stored = cursor::load(&cursor::path(&ctx.state_dir, m.d.config.account_id))?;
    let (now, _) = position_rows(ctx, &m, &stored)?;
    let moved = m.at_price(price)?;
    let positions: Vec<Value> = now
        .iter()
        .map(|h| {
            let after = health::at_price(h, &moved);
            json!({
                "position": Id(h.position),
                "cr_bps_now": h.cr_bps,
                "cr_bps_after": after.cr_bps,
                "liquidatable_after": after.liquidatable,
            })
        })
        .collect();
    let refused = moved
        .obs
        .feed
        .err()
        .map(|fault| feed::feed_refusal(fault).to_string());
    Ok(json!({
        "price": dec(price),
        "valid": refused.is_none(),
        "reason": refused,
        "positions": positions,
    }))
}
