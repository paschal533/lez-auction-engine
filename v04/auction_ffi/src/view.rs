//! `view`: read-only questions about the deployment, the scan and the engine. Amounts are decimal
//! strings and account ids are base58.
//!
//! Every view but `deployment` first checks the config against the deployment file
//! ([`crate::ctx::Ctx::config`]) and answers for one moment, the chain's clock as the engine reads
//! it ([`Market`]). Lists come from the scan cursor under `state_dir`; only `scan` moves it, one
//! page per call, so no call blocks on a full scan. What a scan finds are candidates: one whose
//! account holds nothing of the kind is dropped, one that belongs elsewhere is reported in
//! `skipped`.

use std::collections::BTreeSet;

use auction_core::{
    auction::{Auction, Status, settle_empty},
    math::mul_div_floor,
    price::to_ray,
    schedule::Schedule,
};
use auction_engine_params::EngineError;
use engine_core::{
    feed::feed_policy,
    host::HostKind,
    state::{AuctionPhase, AuctionState},
};
use lee::AccountId;
use mock_host_core::Params;
use risk_core::FeedFault;
use sdk::scan::{Cursor, HostTarget, ScanSettings, ScanTargets, scan_page};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    accounts, auctions,
    ctx::Ctx,
    cursor,
    envelope::parse,
    error::{Error, Result},
    figures::{dec, dec_opt},
    health::{self, Health},
    id::Id,
    market::{Market, read},
    node::Blocks,
    quotes,
    system::{Books, Kind},
};

const BPS: u128 = 10_000;
const MINUTE_MS: u64 = 60_000;
/// The span a discount chart covers; a schedule that ends later extends it.
const CHART_MS: u64 = 7_200_000;
/// Steps of the discount chart.
const CHART_STEPS: u64 = 47;
/// Largest `scan` page: 5 reads of [`ScanSettings`]' 100 blocks, plus the head, anchor and rewind
/// reads, which a healthy node answers well inside one call's budget.
const MAX_SCAN_PAGE_BLOCKS: u64 = 500;

type View = fn(&Ctx, &Value) -> Result<Value>;

/// Every view by name.
const VIEWS: &[(&str, View)] = &[
    ("deployment", deployment),
    ("overview", overview),
    ("scan", scan),
    ("live", live),
    ("settled", settled),
    ("at_risk", at_risk),
    ("auction", auction),
    ("position", position),
    ("accounts", accounts::view),
    ("quote_bid", quotes::bid),
    ("quote_liquidation", quotes::liquidation),
    ("quote_take_surplus", quotes::take_surplus),
    ("quote_take_debt", quotes::take_debt),
    ("quote_settle_debt", quotes::settle_debt),
    ("quote_price", quotes::price),
];

fn find(req: &Value) -> Result<View> {
    let name = req
        .get("view")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::bad("the request names no \"view\""))?;
    VIEWS
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, view)| *view)
        .ok_or_else(|| Error::bad(format!("unknown view {name}")))
}

/// The `view` op: an unknown view is refused before the deployment file is opened.
pub fn handle(req: &Value) -> Result<Value> {
    let view = find(req)?;
    view(&Ctx::open(req)?, req)
}

/// Answers `req["view"]` over an open context.
pub fn dispatch(ctx: &Ctx, req: &Value) -> Result<Value> {
    find(req)?(ctx, req)
}

pub fn market(ctx: &Ctx) -> Result<Market> {
    Market::load(ctx.node.as_ref(), ctx.config()?)
}

fn stored_cursor(ctx: &Ctx, m: &Market) -> Result<Cursor> {
    cursor::load(&cursor::path(&ctx.state_dir, m.d.config.account_id))
}

/// `{network, dev, config, chain_ok}`. `chain_ok` says whether the node's chain is the one the
/// file recorded (false when it records none); `dev` needs a development network's name as well.
/// A node that can't be read is an error, not `false`.
fn deployment(ctx: &Ctx, _req: &Value) -> Result<Value> {
    Ok(json!({
        "network": ctx.deployment.network,
        "dev": ctx.is_dev()?,
        "config": ctx.config_id().map(Id),
        "chain_ok": ctx.on_recorded_chain()? == Some(true),
    }))
}

/// The rows of a list, the candidates it left out and why.
struct Listed {
    items: Vec<Value>,
    skipped: Vec<Value>,
}

/// One row per id, in order; `row` answers `None` for an id that has none (a position without
/// debt).
fn list(
    ids: impl IntoIterator<Item = AccountId>,
    mut row: impl FnMut(AccountId) -> Result<Option<Value>>,
) -> Result<Listed> {
    let mut listed = Listed {
        items: Vec::new(),
        skipped: Vec::new(),
    };
    for id in ids {
        match row(id) {
            Ok(Some(item)) => listed.items.push(item),
            Ok(None) | Err(Error::Missing { .. } | Error::Decode { .. }) => {}
            Err(err @ (Error::Mismatch { .. } | Error::Engine { .. })) => {
                let reason = err.to_string();
                listed
                    .skipped
                    .push(json!({ "id": Id(id), "reason": reason }));
            }
            Err(other) => return Err(other),
        }
    }
    Ok(listed)
}

fn listed_json(listed: &Listed, c: &Cursor) -> Value {
    json!({
        "items": listed.items,
        "skipped": listed.skipped,
        "scanned_to": c.last_block,
    })
}

/// Every auction the scan found under this config, `live` or settled, in the scan's order.
fn auction_rows(ctx: &Ctx, m: &Market, c: &Cursor, live: bool) -> Result<Listed> {
    let node = ctx.node.as_ref();
    let ids: Vec<AccountId> = c
        .found
        .auctions
        .iter()
        .map(|(position, nonce)| m.d.auction(*position, *nonce).account_id)
        .collect();
    node.prefetch(&ids)?;
    list(ids, |id| {
        let a = auctions::load(node, m, id)?;
        if auctions::is_live(&a) != live {
            return Ok(None);
        }
        auction_json(m, c, id, &a).map(Some)
    })
}

fn live(ctx: &Ctx, _req: &Value) -> Result<Value> {
    let m = market(ctx)?;
    let c = stored_cursor(ctx, &m)?;
    Ok(listed_json(&auction_rows(ctx, &m, &c, true)?, &c))
}

fn settled(ctx: &Ctx, _req: &Value) -> Result<Value> {
    let m = market(ctx)?;
    let c = stored_cursor(ctx, &m)?;
    Ok(listed_json(&auction_rows(ctx, &m, &c, false)?, &c))
}

/// An auction's row. `kind` is `live` or `settled`.
fn auction_json(m: &Market, c: &Cursor, id: AccountId, a: &AuctionState) -> Result<Value> {
    let core = a.to_core()?;
    let bids = c
        .found
        .bids
        .get(&(a.position, a.nonce))
        .map_or(0, BTreeSet::len);
    let mut row = json!({
        "id": Id(id),
        "position": Id(a.position),
        "nonce": a.nonce,
        "owner": Id(a.owner),
        "started_at_ms": a.start_ms,
        "bids": bids,
        "lot": dec(core.collateral_sold.saturating_add(core.collateral_left)),
        "target": dec(core.amount_to_raise),
        "raised": dec(core.raised()),
    });
    let more = if a.phase == AuctionPhase::Settled {
        settled_fields(&core)?
    } else {
        live_fields(m, a, &core)?
    };
    if let (Value::Object(row), Value::Object(more)) = (&mut row, more) {
        row.extend(more);
    }
    Ok(row)
}

fn live_fields(m: &Market, a: &AuctionState, core: &Auction) -> Result<Value> {
    let t_eff = auctions::elapsed(m, a);
    let end = schedule_end(&core.schedule);
    let discount = core.schedule.discount_ray(t_eff);
    let in_a_minute = core.schedule.discount_ray(t_eff.saturating_add(MINUTE_MS));
    let pricing = m.bid_pricing();
    Ok(json!({
        "kind": "live",
        "collateral_left": dec(core.collateral_left),
        "reserved": dec(core.reserved_amount),
        "min_bid": dec(m.observed.collateral_params()?.min_bid),
        "discount_ray": dec(discount),
        "rate_per_min_ray": dec(in_a_minute.saturating_sub(discount)),
        "t_eff_ms": t_eff,
        // When the discount stops growing, if nothing pauses it from now on. The engine has no
        // expiry: an unsold auction stays at its largest discount until a bid or `settle_empty`.
        "max_at_ms": m.now_ms.saturating_add(end).saturating_sub(t_eff),
        "held_at_max": t_eff >= end,
        "stale_price": pricing.as_ref().is_ok_and(|p| p.fallback),
        // Why a bid sent now would be refused, if it would be.
        "paused": pricing.err().map(|refusal| refusal.to_string()),
    }))
}

fn settled_fields(core: &Auction) -> Result<Value> {
    // The debt left unpaid, by the engine's own rule: the end of an empty lot on these figures.
    let ending = Auction {
        status: Status::Auctioning,
        collateral_left: 0,
        ..*core
    };
    let (_, end) = settle_empty(&ending).map_err(EngineError::from)?;
    Ok(json!({
        "kind": "settled",
        "sold": dec(core.collateral_sold),
        "debt_repaid": dec(core.debt_raised),
        "penalty": dec(core.penalty_raised),
        "shortfall": dec(end.shortfall),
        "leftover": dec(core.leftover_claimable),
        "claimed": dec(core.leftover_claimed),
    }))
}

fn schedule_end(schedule: &Schedule) -> u64 {
    schedule.points().last().map_or(0, |p| p.elapsed_ms)
}

#[derive(Deserialize)]
struct IdRequest {
    id: Id,
}

/// `{id}` -> the auction's row plus `schedule: [[elapsed_ms, discount_ray], ...]`.
fn auction(ctx: &Ctx, req: &Value) -> Result<Value> {
    let IdRequest { id } = parse(req)?;
    let m = market(ctx)?;
    let c = stored_cursor(ctx, &m)?;
    let a = auctions::load(ctx.node.as_ref(), &m, id.0)?;
    let mut row = auction_json(&m, &c, id.0, &a)?;
    if let Value::Object(fields) = &mut row {
        fields.insert("schedule".into(), chart(&a.to_core()?.schedule));
    }
    Ok(row)
}

/// The discount at evenly spaced times and at every point of the schedule.
fn chart(schedule: &Schedule) -> Value {
    let span = CHART_MS.max(schedule_end(schedule));
    let step = span.div_ceil(CHART_STEPS);
    let mut times: BTreeSet<u64> = (0..=CHART_STEPS)
        .map(|i| step.saturating_mul(i).min(span))
        .collect();
    times.extend(schedule.points().iter().map(|p| p.elapsed_ms));
    times
        .into_iter()
        .map(|t| json!([t, schedule.discount_ray(t).to_string()]))
        .collect()
}

pub fn health_json(h: &Health) -> Value {
    json!({
        "position": Id(h.position),
        "owner": Id(h.owner),
        "collateral": dec(h.collateral),
        "nominal_debt": dec(h.debt),
        "cr_bps": h.cr_bps,
        "min_cr_bps": h.min_cr_bps,
        "liquidatable": h.liquidatable,
    })
}

/// Every position with debt the scan knows, the lowest ratio first: those opened at the host and
/// those a liquidation named.
pub fn position_rows(ctx: &Ctx, m: &Market, c: &Cursor) -> Result<(Vec<Health>, Vec<Value>)> {
    let node = ctx.node.as_ref();
    let ids: BTreeSet<AccountId> = c.found.opened.union(&c.found.positions).copied().collect();
    let ids: Vec<AccountId> = ids.into_iter().collect();
    node.prefetch(&ids)?;
    let mut rows = Vec::new();
    let listed = list(ids, |id| {
        let h = health::health(node, m, id)?;
        if h.debt > 0 {
            rows.push(h);
        }
        Ok(None)
    })?;
    rows.sort_by_key(|h| h.cr_bps);
    Ok((rows, listed.skipped))
}

fn at_risk(ctx: &Ctx, _req: &Value) -> Result<Value> {
    let m = market(ctx)?;
    let c = stored_cursor(ctx, &m)?;
    let (rows, skipped) = position_rows(ctx, &m, &c)?;
    let items = rows.iter().map(health_json).collect();
    Ok(listed_json(&Listed { items, skipped }, &c))
}

/// `{id}` -> the position's health plus its liquidation quote, or `quote: null` and `refused` with
/// the reason the engine or the host would give: a safe position is an answer, not an error.
fn position(ctx: &Ctx, req: &Value) -> Result<Value> {
    let IdRequest { id } = parse(req)?;
    let m = market(ctx)?;
    let node = ctx.node.as_ref();
    let mut row = health_json(&health::health(node, &m, id.0)?);
    let (quote, refused) = match health::quote_liquidation(node, &m, id.0) {
        Ok(q) => (quotes::liquidation_json(&m, &q), None),
        Err(err @ (Error::Host(_) | Error::Engine { .. })) => (Value::Null, Some(err.to_string())),
        Err(err) => return Err(err),
    };
    if let Value::Object(fields) = &mut row {
        fields.insert("quote".into(), quote);
        fields.insert("refused".into(), json!(refused));
    }
    Ok(row)
}

/// `{block, accounting, host, oracle, counts, scanned_to}`. The counts are the rows of the
/// `live`, `at_risk` and `settled` lists; `at_risk` is null on a host whose positions this client
/// can't judge.
fn overview(ctx: &Ctx, _req: &Value) -> Result<Value> {
    let node = ctx.node.as_ref();
    let m = market(ctx)?;
    let c = stored_cursor(ctx, &m)?;
    let positions = match position_rows(ctx, &m, &c) {
        Ok((rows, _)) => Some(rows.len()),
        Err(Error::Refused(_)) => None,
        Err(err) => return Err(err),
    };
    Ok(json!({
        "block": node.head()?,
        "now_ms": m.now_ms,
        "accounting": accounting_json(ctx, &m)?,
        "host": host_json(ctx, &m)?,
        "oracle": oracle_json(&m)?,
        "counts": {
            "live": auction_rows(ctx, &m, &c, true)?.items.len(),
            "at_risk": positions,
            "settled": auction_rows(ctx, &m, &c, false)?.items.len(),
        },
        "scanned_to": c.last_block,
    }))
}

fn accounting_json(ctx: &Ctx, m: &Market) -> Result<Value> {
    let node = ctx.node.as_ref();
    let books = Books::load(node, m)?;
    Ok(json!({
        "buffer": dec(books.buffer),
        "unbacked_debt": dec(books.acc.unbacked_debt),
        "debt_on_auction": dec(books.acc.debt_on_auction),
        "freeze_threshold": dec(m.config.bad_debt_freeze_threshold),
        "surplus_live": books.acc.surplus_live,
        "surplus_nonce": books.acc.surplus_nonce,
        "debt_live": books.acc.debt_live,
        "debt_nonce": books.acc.debt_nonce,
        "surplus_lot_left": dec_opt(books.lot_left(node, m, Kind::Surplus)?),
        "debt_lot_left": dec_opt(books.lot_left(node, m, Kind::Debt)?),
        "earliest_debt_start_ms": books.earliest_debt_start(),
    }))
}

/// The host as the engine reads it. `frozen`, `admin` and `engine_bound` are the test host's own;
/// they are null on a host this client does not read them from.
fn host_json(ctx: &Ctx, m: &Market) -> Result<Value> {
    let own = match m.d.host_kind {
        HostKind::Mock => Some(read(
            ctx.node.as_ref(),
            m.d.host,
            "host parameters",
            Params::decode,
        )?),
        HostKind::UpstreamStablecoin => None,
    };
    Ok(json!({
        "frozen": own.as_ref().map(|p| p.is_frozen),
        "admin": own.as_ref().map(|p| Id(p.admin.account_id)),
        // Whether the host lets this engine liquidate at all.
        "engine_bound": own.as_ref().map(|p| p.engine_actor == Some(m.d.config)),
        "market_oracle": Id(m.host.oracle.account_id),
        "min_cr_ray": dec(m.host.min_cr_ray),
        "redemption_ray": dec(m.host.redemption_ray),
    }))
}

/// The market price as the engine's own feed check judges it.
fn oracle_json(m: &Market) -> Result<Value> {
    let policy = feed_policy(&m.observed)?;
    let bound =
        |bps: u32| mul_div_floor(m.host.redemption_ray, u128::from(bps), BPS).unwrap_or(u128::MAX);
    Ok(json!({
        "price_ray": dec(to_ray(m.reading.price_raw, policy.scale).unwrap_or(u128::MAX)),
        "age_ms": m.now_ms.saturating_sub(m.reading.timestamp_ms),
        "max_age_ms": policy.max_age_ms,
        // Not too old; a fresh price can still be refused for another reason.
        "fresh": !matches!(m.obs.feed, Err(FeedFault::Stale)),
        "range_lo_ray": dec(bound(policy.sanity_lo_bps)),
        "range_hi_ray": dec(bound(policy.sanity_hi_bps)),
        // Why a liquidation sent now would be refused before any position is looked at, if it
        // would be.
        "liquidations_paused": m.liquidation_price().err().map(|refusal| refusal.to_string()),
    }))
}

#[derive(Deserialize)]
struct ScanRequest {
    max_blocks: Option<u64>,
}

/// `{max_blocks}` -> `{scanned_to, head, done, restarted, note}`: at most `max_blocks` new blocks,
/// the cursor saved under `state_dir`. Call again until `done`.
fn scan(ctx: &Ctx, req: &Value) -> Result<Value> {
    let max_blocks = match parse::<ScanRequest>(req)?.max_blocks {
        Some(n) if (1..=MAX_SCAN_PAGE_BLOCKS).contains(&n) => n,
        _ => {
            return Err(Error::bad(format!(
                "scan needs \"max_blocks\" from 1 to {MAX_SCAN_PAGE_BLOCKS}"
            )));
        }
    };
    let d = ctx.config()?;
    let path = cursor::path(&ctx.state_dir, d.config.account_id);
    let targets = ScanTargets {
        engine: d.engine,
        config: d.config.account_id,
        host: Some(HostTarget {
            kind: d.host_kind,
            actor: d.host,
        }),
    };
    let stored = cursor::load(&path)?;
    let blocks = Blocks(ctx.node.as_ref());
    let settings = ScanSettings::default();
    let page = finished(scan_page(&blocks, &stored, &targets, &settings, max_blocks))??;
    cursor::save(&path, &page.scanned.cursor)?;
    let restarted = page.scanned.restarted;
    Ok(json!({
        "scanned_to": page.scanned.cursor.last_block,
        "head": page.head,
        "done": page.done,
        "restarted": restarted,
        "note": restarted.then_some("the node runs another chain now, so the scan started over"),
    }))
}

/// The answer of a scan over [`Blocks`], whose reads block instead of waiting: one poll finishes
/// it.
fn finished<T>(scan: impl Future<Output = T>) -> Result<T> {
    let mut scan = std::pin::pin!(scan);
    let mut now = std::task::Context::from_waker(std::task::Waker::noop());
    match scan.as_mut().poll(&mut now) {
        std::task::Poll::Ready(answer) => Ok(answer),
        std::task::Poll::Pending => Err(Error::Scan("the scan did not finish".into())),
    }
}
