//! `prepare`: turns an action into the transactions the caller signs and sends, with the figures
//! to show before it does. This crate never signs. Each engine plan is the SDK's own; what the
//! engine or the host would refuse is refused here first, with their reason.
//!
//! Account arguments are wallet labels or base58 ids. On upstream's token an account holds one
//! token and its own account is the holding, so whoever is paid must already hold that token:
//! where the paid account is new, a step that opens the holding (signed by that account) comes
//! first.

use borsh::BorshSerialize;
use engine_core::classify::EngineChange;
use lee::{AccountId, Actor, Authority};
use oracle_core::{OracleMsg, OracleState};
use sdk::{
    BidArgs, LiquidateArgs, Plan, SetEngineParamsArgs, TakeArgs, plan_bid, plan_check_solvency,
    plan_claim_leftover, plan_close_debt, plan_close_surplus, plan_liquidate, plan_observe_feed,
    plan_set_engine_params, plan_settle_debt, plan_settle_empty, plan_start_debt,
    plan_start_surplus, plan_take_debt, plan_take_surplus,
};
use serde::Deserialize;
use serde_json::{Value, json};
use upstream_token_core::{Message as TokenMsg, TokenState};

use crate::{
    auctions,
    ctx::Ctx,
    dec as decimal,
    envelope::parse,
    error::{Error, Result},
    figures::{default_slippage, min_out, slippage},
    health,
    id::Id,
    market::{Market, read},
    node::{Node, Source},
    quotes::take_limit,
    system::{self, Books, Kind},
    view::market,
};

/// Read command that shows the outcome of a transaction whose result is unknown
/// (`auction-cli <check>`).
const CHECK_AUCTIONS: &str = "list-auctions";
const CHECK_CONFIG: &str = "config";
const CHECK_BALANCE: &str = "accounts";

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Action {
    Liquidate {
        position: String,
        /// Signs, and its own account is paid the keeper reward in the collateral.
        keeper: String,
    },
    Bid {
        auction: String,
        #[serde(with = "decimal")]
        coin_in_max: u128,
        /// Signs and pays the stablecoin.
        bidder_stable: String,
        bidder_collateral: String,
        #[serde(default = "default_slippage")]
        slippage_bps: u32,
        #[serde(default, with = "decimal::opt")]
        min_out: Option<u128>,
    },
    ClaimLeftover {
        owner: String,
        owner_holding: String,
        auction: String,
    },
    SettleEmpty {
        caller: String,
        auction: String,
    },
    ObserveFeed {
        caller: String,
    },
    SettleDebt {
        caller: String,
        #[serde(default, with = "decimal::opt")]
        amount: Option<u128>,
    },
    CheckSolvency {
        caller: String,
    },
    StartSurplus {
        caller: String,
    },
    TakeSurplus(Take),
    CloseSurplus {
        caller: String,
    },
    StartDebt {
        caller: String,
    },
    TakeDebt(Take),
    CloseDebt {
        caller: String,
    },
    /// Development networks only, like the two after it.
    TokenTransfer {
        from: String,
        to: String,
        #[serde(with = "decimal")]
        amount: u128,
    },
    OraclePublish {
        #[serde(with = "decimal")]
        price: u128,
        caller: String,
    },
    /// The demo's way to a freeze: the config's own settings without its protocol token.
    DisableProtocolToken {
        admin: String,
    },
}

#[derive(Deserialize)]
struct Take {
    payer: String,
    receiver: String,
    #[serde(with = "decimal")]
    amount: u128,
    #[serde(default = "default_slippage")]
    slippage_bps: u32,
}

/// One transaction to sign and send.
struct Step {
    plan: Plan,
    /// What it does, in the engine's own word for it.
    what: &'static str,
    check: &'static str,
}

/// What an action will do, before the payer is known.
struct Prepared {
    /// Who acts, and so pays the fee unless the context names someone else.
    acting: AccountId,
    steps: Vec<Step>,
    facts: Vec<(&'static str, String)>,
    /// The accounts to read back once the last step is in a block.
    touched: Vec<Value>,
}

impl Prepared {
    fn one(acting: AccountId, plan: Plan, what: &'static str, check: &'static str) -> Self {
        Self {
            acting,
            steps: vec![Step { plan, what, check }],
            facts: Vec::new(),
            touched: Vec::new(),
        }
    }

    /// Puts the step that opens a holding, if one is needed, before the others.
    fn after(mut self, opening: Option<Step>) -> Self {
        self.steps.splice(0..0, opening);
        self
    }

    fn facts(self, facts: Vec<(&'static str, String)>) -> Self {
        Self { facts, ..self }
    }

    fn touched(self, touched: Vec<Value>) -> Self {
        Self { touched, ..self }
    }
}

fn holding(label: &str, id: AccountId, definition: AccountId) -> Value {
    json!({ "kind": "holding", "label": label, "id": Id(id), "definition": Id(definition) })
}

fn auction_touched(id: AccountId) -> Value {
    json!({ "kind": "auction", "id": Id(id) })
}

fn accounting_touched() -> Value {
    json!({ "kind": "accounting" })
}

/// The `prepare` op: `{"steps": [...], "facts": [{key, value}], "touched": [...]}`.
pub fn handle(ctx: &Ctx, req: &Value) -> Result<Value> {
    let action: Action = parse(req)?;
    let p = prepared(ctx, action)?;
    let payer = match &ctx.payer {
        Some(named) => ctx.account(named)?,
        None => p.acting,
    };
    let steps: Result<Vec<Value>> = p.steps.iter().map(|s| step_json(s, payer)).collect();
    let facts: Vec<Value> = p
        .facts
        .iter()
        .map(|(key, value)| json!({ "key": key, "value": value }))
        .collect();
    Ok(json!({ "steps": steps?, "facts": facts, "touched": p.touched }))
}

/// A step as the caller sends it through `lez_core`: ids in hex, the message as hex bytes, and in
/// base58 the accounts that sign, the payer first (the names of the in-flight locks).
fn step_json(step: &Step, payer: AccountId) -> Result<Value> {
    let plan = &step.plan;
    if !plan.evidence.is_empty() {
        return Err(Error::Refused(
            "this transaction names an account the chain has never seen, and the wallet can't \
             prove one yet"
                .into(),
        ));
    }
    let root = plan
        .actors
        .iter()
        .position(|actor| *actor == plan.root)
        .ok_or_else(|| Error::Refused("the plan does not name its own root".into()))?;
    let accounts: Vec<Value> = plan
        .actors()
        .iter()
        .map(|(actor, authority)| {
            json!({
                "id": hex::encode(actor.account_id.value()),
                "program": hex::encode(actor.program_account_id.value()),
                "signer": *authority == Authority::Signer,
            })
        })
        .collect();
    let others = plan.signers.iter().filter(|signer| **signer != payer);
    let signers: Vec<Id> = std::iter::once(&payer)
        .chain(others)
        .map(|id| Id(*id))
        .collect();
    Ok(json!({
        "root": root,
        "accounts": accounts,
        "message": hex::encode(&plan.message),
        "payer": hex::encode(payer.value()),
        "signers": signers,
        "what": step.what,
        "check": step.check,
    }))
}

fn prepared(ctx: &Ctx, action: Action) -> Result<Prepared> {
    match action {
        Action::Liquidate { position, keeper } => liquidate(ctx, &position, &keeper),
        Action::Bid {
            auction,
            coin_in_max,
            bidder_stable,
            bidder_collateral,
            slippage_bps,
            min_out,
        } => {
            let r = BidRequest {
                auction: ctx.account(&auction)?,
                coin_in_max,
                stable: ctx.account(&bidder_stable)?,
                collateral: ctx.account(&bidder_collateral)?,
                slippage_bps: slippage(slippage_bps)?,
                min_out,
            };
            bid(ctx, &r)
        }
        Action::ClaimLeftover {
            owner,
            owner_holding,
            auction,
        } => claim(ctx, &owner, &owner_holding, &auction),
        Action::SettleEmpty { caller, auction } => settle_empty(ctx, &caller, &auction),
        Action::ObserveFeed { caller } => {
            let m = market(ctx)?;
            let plan = plan_observe_feed(&m.d, m.collateral_def(), m.now_ms)?;
            let acting = ctx.account(&caller)?;
            Ok(Prepared::one(acting, plan, "observe_feed", CHECK_CONFIG))
        }
        Action::SettleDebt { caller, amount } => {
            let amount = amount.unwrap_or(u128::MAX);
            system_action(ctx, &caller, "settle_debt", |source, m| {
                plan_settle_debt(source, &m.d, amount)
            })
        }
        Action::CheckSolvency { caller } => {
            system_action(ctx, &caller, "check_solvency", |source, m| {
                plan_check_solvency(source, &m.d, m.now_ms)
            })
        }
        Action::StartSurplus { caller } => start(ctx, &caller, Kind::Surplus),
        Action::StartDebt { caller } => start(ctx, &caller, Kind::Debt),
        Action::TakeSurplus(t) => take(ctx, &t, Kind::Surplus),
        Action::TakeDebt(t) => take(ctx, &t, Kind::Debt),
        Action::CloseSurplus { caller } => close(ctx, &caller, Kind::Surplus),
        Action::CloseDebt { caller } => close(ctx, &caller, Kind::Debt),
        Action::TokenTransfer { from, to, amount } => transfer(ctx, &from, &to, amount),
        Action::OraclePublish { price, caller } => publish(ctx, price, &caller),
        Action::DisableProtocolToken { admin } => disable_protocol_token(ctx, &admin),
    }
}

fn plan_of(
    root: Actor,
    actors: Vec<Actor>,
    signer_marks: Vec<Actor>,
    message: &impl BorshSerialize,
) -> Result<Plan> {
    Ok(Plan {
        root,
        actors,
        signers: signer_marks.iter().map(|actor| actor.account_id).collect(),
        signer_marks,
        evidence: Vec::new(),
        message: borsh::to_vec(message)
            .map_err(|err| Error::Refused(format!("the message does not encode: {err}")))?,
    })
}

/// The step that makes `account` a holding of `definition`, `None` if it already is one.
fn opening(
    node: &dyn Node,
    m: &Market,
    account: AccountId,
    definition: AccountId,
) -> Result<Option<Step>> {
    let at = m.d.holding(account);
    if let Some(bytes) = node.state(at)? {
        return match borsh::from_slice::<TokenState>(&bytes) {
            Ok(TokenState::Holding(held)) if held.definition_id == definition => Ok(None),
            _ => Err(Error::Refused(format!(
                "{account} holds another token, and an account holds one; name an account of its \
                 own for {definition}"
            ))),
        };
    }
    let actors = vec![at, m.d.holding(definition)];
    let message = TokenMsg::InitializeHolding { definition };
    Ok(Some(Step {
        plan: plan_of(at, actors, vec![at], &message)?,
        what: "open_holding",
        check: CHECK_BALANCE,
    }))
}

fn liquidate(ctx: &Ctx, position: &str, keeper: &str) -> Result<Prepared> {
    let (position, keeper) = (ctx.account(position)?, ctx.account(keeper)?);
    let node = ctx.node.as_ref();
    let m = market(ctx)?;
    let q = health::quote_liquidation(node, &m, position)?;
    let args = LiquidateArgs {
        keeper,
        collateral_def: m.collateral_def(),
        position,
        nonce: q.nonce,
        now_ms: m.now_ms,
    };
    let plan = plan_liquidate(&m.d, &args, &health::host_actors(&m, &q.health))?;
    let auction = m.d.auction(position, q.nonce).account_id;
    Ok(Prepared::one(keeper, plan, "liquidate", CHECK_AUCTIONS)
        .after(opening(node, &m, keeper, m.collateral_def())?)
        .facts(vec![
            ("nonce", q.nonce.to_string()),
            ("auction", auction.to_string()),
            ("debt taken", q.quote.debt_principal.to_string()),
            ("keeper reward", q.quote.keeper_reward.to_string()),
        ])
        .touched(vec![
            auction_touched(auction),
            holding("keeper", keeper, m.collateral_def()),
        ]))
}

struct BidRequest {
    auction: AccountId,
    coin_in_max: u128,
    stable: AccountId,
    collateral: AccountId,
    slippage_bps: u32,
    min_out: Option<u128>,
}

fn bid(ctx: &Ctx, r: &BidRequest) -> Result<Prepared> {
    let node = ctx.node.as_ref();
    let m = market(ctx)?;
    let a = auctions::load(node, &m, r.auction)?;
    let quoted = auctions::quote_bid(&m, &a, r.coin_in_max, 0)?;
    let out = quoted.outcome.fill.collateral_out;
    let least = r.min_out.unwrap_or_else(|| min_out(out, r.slippage_bps));
    // The engine's own check of the bound, run now: one above the quote would revert.
    auctions::quote_bid(&m, &a, r.coin_in_max, least)?;
    let args = BidArgs {
        bidder: r.stable,
        collateral_to: r.collateral,
        collateral_def: m.collateral_def(),
        position: a.position,
        nonce: a.nonce,
        max_debt_in: r.coin_in_max,
        min_collateral_out: least,
        now_ms: m.now_ms,
    };
    Ok(
        Prepared::one(r.stable, plan_bid(&m.d, &args)?, "bid", CHECK_AUCTIONS)
            .after(opening(node, &m, r.collateral, m.collateral_def())?)
            .facts(vec![
                ("charged", quoted.outcome.fill.charged.to_string()),
                ("quoted out", out.to_string()),
                ("min out", least.to_string()),
            ])
            .touched(vec![
                auction_touched(r.auction),
                holding("bidder coll", r.collateral, m.collateral_def()),
                holding("bidder stable", r.stable, m.d.stable_def),
            ]),
    )
}

fn claim(ctx: &Ctx, owner: &str, to: &str, auction: &str) -> Result<Prepared> {
    let (owner, to, id) = (ctx.account(owner)?, ctx.account(to)?, ctx.account(auction)?);
    let node = ctx.node.as_ref();
    let m = market(ctx)?;
    let a = auctions::load(node, &m, id)?;
    if a.owner != owner {
        return Err(Error::Refused(format!(
            "only the position's owner, {}, can claim what is left of this auction",
            a.owner
        )));
    }
    let (_, amount) = engine_core::bid::claim(&a)?;
    let plan = plan_claim_leftover(&m.d, (owner, to), a.position, a.nonce)?;
    Ok(Prepared::one(owner, plan, "claim_leftover", CHECK_AUCTIONS)
        .after(opening(node, &m, to, m.collateral_def())?)
        .facts(vec![("claims", amount.to_string())])
        .touched(vec![
            auction_touched(id),
            holding("owner", to, m.collateral_def()),
        ]))
}

fn settle_empty(ctx: &Ctx, caller: &str, auction: &str) -> Result<Prepared> {
    let (caller, id) = (ctx.account(caller)?, ctx.account(auction)?);
    let m = market(ctx)?;
    let a = auctions::load(ctx.node.as_ref(), &m, id)?;
    engine_core::bid::settle_empty(&a)?;
    let plan = plan_settle_empty(&m.d, m.collateral_def(), a.position, a.nonce)?;
    Ok(Prepared::one(caller, plan, "settle_empty", CHECK_AUCTIONS)
        .touched(vec![auction_touched(id), accounting_touched()]))
}

/// A permissionless system transaction, which moves only the engine's own accounts.
fn system_action(
    ctx: &Ctx,
    caller: &str,
    what: &'static str,
    plan: impl FnOnce(&Source<'_>, &Market) -> std::result::Result<Plan, sdk::SdkError>,
) -> Result<Prepared> {
    let caller = ctx.account(caller)?;
    let m = market(ctx)?;
    let plan = Source::plan(ctx.node.as_ref(), |source| plan(source, &m))?;
    Ok(Prepared::one(caller, plan, what, CHECK_CONFIG).touched(vec![accounting_touched()]))
}

fn start(ctx: &Ctx, caller: &str, kind: Kind) -> Result<Prepared> {
    let node = ctx.node.as_ref();
    let m = market(ctx)?;
    let books = Books::load(node, &m)?;
    if books.live(kind) {
        return Err(Error::Refused(format!(
            "a {} auction is live (nonce {}); take it, or close it once its time is up, first",
            kind.name(),
            books.latest(kind)?
        )));
    }
    if kind == Kind::Debt
        && let Some(earliest) = books.earliest_debt_start()
        && m.now_ms < earliest
    {
        return Err(Error::Refused(format!(
            "the next debt auction may start at {earliest} ms (relist delay, ADR-039)"
        )));
    }
    let nonce = books.next_nonce(kind);
    match kind {
        Kind::Surplus => system_action(ctx, caller, "start_surplus", |source, m| {
            plan_start_surplus(source, &m.d, nonce, m.now_ms)
        }),
        Kind::Debt => system_action(ctx, caller, "start_debt", |source, m| {
            plan_start_debt(source, &m.d, nonce, m.now_ms)
        }),
    }
}

fn close(ctx: &Ctx, caller: &str, kind: Kind) -> Result<Prepared> {
    let nonce = Books::load(ctx.node.as_ref(), &market(ctx)?)?.latest(kind)?;
    match kind {
        Kind::Surplus => system_action(ctx, caller, "close_surplus", |source, m| {
            plan_close_surplus(source, &m.d, nonce, m.now_ms)
        }),
        Kind::Debt => system_action(ctx, caller, "close_debt", |_, m| {
            plan_close_debt(&m.d, nonce, m.now_ms)
        }),
    }
}

/// A take of the latest auction of `kind`: surplus pays protocol tokens for stablecoin, debt pays
/// stablecoin for protocol tokens.
fn take(ctx: &Ctx, r: &Take, kind: Kind) -> Result<Prepared> {
    let (taker, pay_to) = (ctx.account(&r.payer)?, ctx.account(&r.receiver)?);
    let bps = slippage(r.slippage_bps)?;
    let node = ctx.node.as_ref();
    let m = market(ctx)?;
    let q = system::quote_take(node, &m, &Books::load(node, &m)?, kind, r.amount)?;
    let limit = take_limit(kind, q.tokens, bps);
    let args = TakeArgs {
        taker,
        pay_to,
        nonce: q.nonce,
        amount_coin: r.amount,
        limit,
        now_ms: m.now_ms,
    };
    let (protocol, stable) = (m.d.protocol_def, m.d.stable_def);
    let (plan, what, bound, paid, received) = match kind {
        Kind::Surplus => {
            let plan = plan_take_surplus(&m.d, args)?;
            (plan, "take_surplus", "max protocol in", protocol, stable)
        }
        Kind::Debt => {
            let plan = plan_take_debt(&m.d, args)?;
            (plan, "take_debt", "min protocol out", stable, protocol)
        }
    };
    Ok(Prepared::one(taker, plan, what, CHECK_CONFIG)
        .after(opening(node, &m, pay_to, received)?)
        .facts(vec![
            ("quoted tokens", q.tokens.to_string()),
            (bound, limit.to_string()),
        ])
        .touched(vec![
            accounting_touched(),
            holding("payer", taker, paid),
            holding("receiver", pay_to, received),
        ]))
}

fn transfer(ctx: &Ctx, from: &str, to: &str, amount: u128) -> Result<Prepared> {
    ctx.require_dev()?;
    let (from, to) = (ctx.account(from)?, ctx.account(to)?);
    let node = ctx.node.as_ref();
    let m = market(ctx)?;
    let (source, target) = (m.d.holding(from), m.d.holding(to));
    let TokenState::Holding(held) = read(node, source, "token holding", |bytes| {
        borsh::from_slice::<TokenState>(bytes).ok()
    })?
    else {
        return Err(Error::Refused(format!("{from} is a token, not a holding")));
    };
    let message = TokenMsg::Transfer { to, amount };
    let plan = plan_of(source, vec![source, target], vec![source], &message)?;
    Ok(Prepared::one(from, plan, "transfer", CHECK_BALANCE)
        .after(opening(node, &m, to, held.definition_id)?)
        .touched(vec![
            holding("from", from, held.definition_id),
            holding("to", to, held.definition_id),
        ]))
}

/// What the relay program of a publisher account forwards.
#[derive(BorshSerialize)]
struct Forward {
    to: Actor,
    message: Vec<u8>,
}

/// One move of the test oracle's price. Its publisher is an account of the relay test program,
/// which forwards for anyone, so nobody but the payer signs. A price the engine would not accept
/// is refused: it would only stop the auctions.
fn publish(ctx: &Ctx, price_ray: u128, caller: &str) -> Result<Prepared> {
    ctx.require_dev()?;
    let m = market(ctx)?;
    let oracle = read(
        ctx.node.as_ref(),
        m.d.oracle,
        "price oracle of the test network",
        OracleState::decode,
    )?;
    if let Err(fault) = m.at_price(price_ray)?.obs.feed {
        return Err(engine_core::feed::feed_refusal(fault).into());
    }
    let publish = OracleMsg::Publish {
        price_ray,
        timestamp_ms: m.now_ms,
        confidence: 0,
    };
    let forward = Forward {
        to: m.d.oracle,
        message: borsh::to_vec(&publish)
            .map_err(|err| Error::Refused(format!("the message does not encode: {err}")))?,
    };
    let publisher = oracle.publisher;
    let plan = plan_of(publisher, vec![publisher, m.d.oracle], Vec::new(), &forward)?;
    Ok(
        Prepared::one(ctx.account(caller)?, plan, "oracle_publish", CHECK_CONFIG).facts(vec![(
            "price",
            format!("{} -> {price_ray}", oracle.price_ray),
        )]),
    )
}

fn disable_protocol_token(ctx: &Ctx, admin: &str) -> Result<Prepared> {
    ctx.require_dev()?;
    let admin = ctx.account(admin)?;
    let m = market(ctx)?;
    if admin != m.d.admin {
        return Err(Error::Refused(format!(
            "only the engine's admin, {}, can change its settings",
            m.d.admin
        )));
    }
    let EngineChange {
        mut params,
        ref_oracle,
        ext,
    } = m.config.engine_change();
    params.protocol_token_enabled = false;
    let args = SetEngineParamsArgs {
        salt: m.d.salt,
        params,
        ref_oracle,
        ext,
        now_ms: m.now_ms,
    };
    let plan = Source::plan(ctx.node.as_ref(), |source| {
        plan_set_engine_params(source, m.d.engine, admin, args)
    })?;
    Ok(
        Prepared::one(admin, plan, "set_engine_params", CHECK_CONFIG)
            .touched(vec![accounting_touched()]),
    )
}
