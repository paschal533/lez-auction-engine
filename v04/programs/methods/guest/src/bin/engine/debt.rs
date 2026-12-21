//! Debt auction (design note §4.2 rows 13-15; v0.2.4 `debt.rs`): instant Dutch, the taker's
//! stablecoin is burned and reduces `unbacked_debt`, protocol tokens are minted through the
//! config `K` (`(K, T)` is the definition's mint authority). `debt_on_auction` reserves the lot so
//! `settle_debt` cannot cover the same debt twice (ADR-024 pairing: start ↔ `record_debt_start`,
//! take ↔ `record_debt_take(filled)` and a burn of exactly `filled`, close ↔ `record_debt_close`).
//!
//! - **Start** (root `StartDebt` at `K`, a system op): the accounting pre-checks the nonce and the
//!   relist delay at the claimed time (ADR-039) before its reads; at `Proceed`, [`start`] runs
//!   `start_debt_op` and sends the buffer's `Burn` of the implicit settle (if any, `BUFFER` seed),
//!   then the seeded leaf `DebtOpen` that creates `D = debt_actor(E, K, nonce)`.
//! - **Take** (root `TakeDebt` at `K`): `K` refuses a config without protocol token, reads the
//!   clock (ADR-083), sends a seeded `Probe { Debt }` and `DebtTake`. `D` runs `take_debt` and
//!   sends, in order: the taker's stablecoin `Transfer` of the filled amount from `(taker, T)`
//!   into the buffer (the taker signs; `DebtTake` and the `Transfer` carry exactly its
//!   token-actor grant `(taker, T)`, ADR-084; the buffer is a stablecoin holding, so any other
//!   token is refused by the token's credit), the buffer's `Burn` of the same amount (`BUFFER`
//!   seed; never a `Burn` at the taker's holding, which would burn whatever token it holds),
//!   `DebtTaken` to the accounting and `Mint` (to `protocol_to`) to `K`, which accepts it only
//!   from `debt_actor(E, K, nonce)` and sends the token's `Mint` to its own token actor
//!   `(K, T)` under its CONFIG seed: `K`'s account is the protocol definition's mint authority,
//!   and the token forwards to the definition. `protocol_to` must already hold the protocol
//!   token.
//! - **Close** (root `CloseDebt` at `K`): clock, probe, `DebtClose`; `D` runs `close_debt` and
//!   reports `DebtClosed` with the released lot.
//!
//! The accounting accepts `DebtTaken` / `DebtClosed` only from the auction its own config derives
//! for the reported nonce.

use auction_engine_params::EngineError;
use engine_core::{
    SystemCtx, SystemOp, SystemPending,
    actors::{
        accounting_actor, buffer_holding, buffer_seed, config_seed, debt_actor, debt_seed,
        protocol_def,
    },
    assertions::{debt_report_sender, mint_sender},
    check::{expect_from, expect_root, fail},
    gate,
    msg::EngineMsg,
    state::{AccountingState, ConfigState},
    system::{
        book_debt_close, book_debt_take, close_debt_op, ref_price, start_debt_op, take_debt_op,
    },
    system_state::{DebtAuctionState, SystemPhase, TAG_DEBT},
};
use lee_core::{
    account::{AccountId, Actor},
    program::{ReceiveInput, Response, SyncMessage},
};
use risk_core::{MintBucketArgs, pause::Op};

use crate::{admin::engine, grants, proxy::debt_probe, system, token};

/// Variants 34-42 (the caller matched only these).
pub fn dispatch(input: &ReceiveInput, message: EngineMsg) -> Response {
    match message {
        EngineMsg::StartDebt {
            config,
            nonce,
            now_ms,
        } => on_start(input, config, nonce, now_ms),
        EngineMsg::TakeDebt {
            taker,
            protocol_to,
            config,
            nonce,
            amount_coin,
            min_protocol_out,
            now_ms,
        } => on_take_root(
            input,
            (config, nonce),
            &TakeArgs {
                taker,
                protocol_to,
                amount_coin,
                min_protocol_out,
                now_ms,
            },
        ),
        EngineMsg::CloseDebt {
            config,
            nonce,
            now_ms,
        } => on_close_root(input, (config, nonce), now_ms),
        EngineMsg::DebtOpen {
            config,
            nonce,
            lot,
            start_amount,
            start_ms,
        } => on_open(input, (config, nonce), lot, start_amount, start_ms),
        message => dispatch_internal(input, message),
    }
}

/// Variants 38-42.
fn dispatch_internal(input: &ReceiveInput, message: EngineMsg) -> Response {
    match message {
        EngineMsg::DebtTake {
            taker,
            protocol_to,
            amount_coin,
            min_protocol_out,
            now_ms,
            ctx,
        } => on_take(
            input,
            &TakeArgs {
                taker,
                protocol_to,
                amount_coin,
                min_protocol_out,
                now_ms,
            },
            &ctx,
        ),
        EngineMsg::DebtClose { now_ms, ctx } => on_close(input, now_ms, &ctx),
        EngineMsg::DebtTaken {
            config,
            nonce,
            filled,
            minted,
            ended,
            now_ms,
            mint_bucket_cap,
            mint_bucket_period_ms,
        } => on_taken(
            input,
            (config, nonce),
            (filled, minted),
            ended,
            now_ms,
            MintBucketArgs {
                cap: mint_bucket_cap,
                period_ms: mint_bucket_period_ms,
            },
        ),
        EngineMsg::DebtClosed {
            config,
            nonce,
            lot_left,
            now_ms,
        } => on_closed(input, (config, nonce), lot_left, now_ms),
        EngineMsg::Mint { nonce, to, amount } => on_mint(input, nonce, to, amount),
        _ => panic!("engine: BadMessage"),
    }
}

/// Root `StartDebt` at the named config (row 13).
fn on_start(input: &ReceiveInput, config: AccountId, nonce: u64, now_ms: u64) -> Response {
    expect_root(input);
    system::root(input, config, SystemOp::StartDebt { nonce }, now_ms)
}

/// At the accounting's `Proceed` for `StartDebt { nonce }`, with every reading in: books the
/// start (implicit settle, reservation), burns the settled amount and opens the auction.
pub fn start(
    input: &ReceiveInput,
    acc: &AccountingState,
    pending: &SystemPending,
    (buffer, nonce): (u128, u64),
) -> Response {
    let (ctx, now_ms) = (&pending.ctx, pending.now_ms);
    let reference = ref_price(ctx, pending.reference, now_ms);
    let (next, d, burned) =
        start_debt_op(acc, ctx, buffer, reference, now_ms, nonce).unwrap_or_else(|err| fail(err));
    let e = engine(input);
    let mut response = Response::set_state(next.encode());
    if burned > 0 {
        let holder = buffer_holding(e, ctx.token, ctx.config);
        let burn = token::burn(holder, burned);
        response = response.send(burn.with_pda_seeds([buffer_seed(ctx.config)]));
    }
    let open = EngineMsg::DebtOpen {
        config: ctx.config,
        nonce,
        lot: d.lot_left,
        start_amount: d.start_amount,
        start_ms: d.start_ms,
    };
    let debt = debt_actor(e, ctx.config, nonce);
    response.send(SyncMessage::new(debt, &open).with_pda_seeds([debt_seed(ctx.config, nonce)]))
}

/// `DebtOpen` at `debt_actor(E, config, nonce)`, from exactly `accounting_actor(E, config)` with
/// the DEBT seed, on an empty state: creates the live auction. Sends nothing.
fn on_open(
    input: &ReceiveInput,
    (config, nonce): (AccountId, u64),
    lot: u128,
    start_amount: u128,
    start_ms: u64,
) -> Response {
    let e = engine(input);
    let err = EngineError::WrongAccount("debt_auction");
    expect_from(input, accounting_actor(e, config), err);
    if input.receiver != debt_actor(e, config, nonce)
        || !input.pre_state.as_ref().is_empty()
        || !input.is_authorized()
    {
        fail(err);
    }
    let state = DebtAuctionState {
        tag: TAG_DEBT,
        config,
        nonce,
        lot_left: lot,
        start_amount,
        start_ms,
        phase: SystemPhase::Live,
    };
    Response::set_state(state.encode())
}

/// Root `TakeDebt` / `CloseDebt` at `K`: the named config, the clock claim and the auction probe;
/// the caller sends its message unseeded as the probe's next sibling, then ends with
/// [`system::end_at_config`] on the returned config.
fn root_at_config(
    input: &ReceiveInput,
    (config, nonce): (AccountId, u64),
    now_ms: u64,
    token_required: bool,
) -> (Response, Actor, Box<SystemCtx>, ConfigState) {
    expect_root(input);
    let (c, response) = system::config_root(input, config, Some(now_ms));
    // The pause gate (ADR-073): level 3 stops the takes; a close always runs.
    let op = if token_required {
        Op::TakeDebt
    } else {
        Op::CloseDebt
    };
    gate::system_gate(&c, op).unwrap_or_else(|err| fail(err));
    if token_required && c.protocol_token.is_none() {
        fail(EngineError::TokenNotConfigured);
    }
    let (debt, probe) = debt_probe(engine(input), config, nonce);
    let ctx = Box::new(SystemCtx::from_config(config, &c));
    (response.send(probe), debt, ctx, c)
}

/// `TakeDebt` without its routing fields.
struct TakeArgs {
    /// Burns the stablecoin.
    taker: AccountId,
    /// Is minted the protocol tokens.
    protocol_to: AccountId,
    amount_coin: u128,
    min_protocol_out: u128,
    now_ms: u64,
}

/// Root `TakeDebt` at the named config (row 14).
fn on_take_root(input: &ReceiveInput, at: (AccountId, u64), t: &TakeArgs) -> Response {
    let (response, debt, ctx, c) = root_at_config(input, at, t.now_ms, true);
    // ADR-084: the take carries exactly the taker's token-actor grant, if the root holds it.
    let lent = grants::lend_actor(input, Actor::new(t.taker, ctx.token));
    let take = EngineMsg::DebtTake {
        taker: t.taker,
        protocol_to: t.protocol_to,
        amount_coin: t.amount_coin,
        min_protocol_out: t.min_protocol_out,
        now_ms: t.now_ms,
        ctx,
    };
    let response = response.send(SyncMessage::new(debt, &take).with_grants(lent));
    system::end_at_config(input, response, &c)
}

/// Root `CloseDebt` at the named config (row 15).
fn on_close_root(input: &ReceiveInput, at: (AccountId, u64), now_ms: u64) -> Response {
    let (response, debt, ctx, c) = root_at_config(input, at, now_ms, false);
    let close = EngineMsg::DebtClose { now_ms, ctx };
    system::end_at_config(input, response.send_sync(debt, &close), &c)
}

/// The receiving auction, which must be the one its config `ctx.config` derives, and the message
/// must come from exactly that config `(config, E)`.
fn load_from_config(input: &ReceiveInput, ctx: &SystemCtx) -> DebtAuctionState {
    let err = EngineError::WrongAccount("debt_auction");
    let d = DebtAuctionState::decode(input.pre_state.as_ref()).unwrap_or_else(|| fail(err));
    let e = engine(input);
    expect_from(
        input,
        Actor::new(d.config, e),
        EngineError::WrongAccount("config"),
    );
    if ctx.config != d.config || input.receiver != debt_actor(e, d.config, d.nonce) {
        fail(err);
    }
    d
}

/// `DebtTake` at the auction: v0.2.4's `take_debt`, then exactly the filled amount pulled from
/// the taker into the buffer and burnt there (the burn also pins the buffer, so its credit is
/// delivered or fails the transaction), the report and the mint request for `protocol_to`.
/// Token refusals (an unsigned taker, too little stablecoin, another token) are the token's.
fn on_take(input: &ReceiveInput, t: &TakeArgs, ctx: &SystemCtx) -> Response {
    let d = load_from_config(input, ctx);
    if ctx.protocol_token.is_none() {
        fail(EngineError::TokenNotConfigured);
    }
    let (next, minted, filled) =
        take_debt_op(&d, ctx, (t.amount_coin, t.min_protocol_out), t.now_ms)
            .unwrap_or_else(|err| fail(err));
    let e = engine(input);
    let taken = EngineMsg::DebtTaken {
        config: d.config,
        nonce: d.nonce,
        filled,
        minted,
        ended: next.phase == SystemPhase::Ended,
        now_ms: t.now_ms,
        mint_bucket_cap: ctx.ext.mint_bucket_cap,
        mint_bucket_period_ms: ctx.ext.mint_bucket_period_ms,
    };
    let mint = EngineMsg::Mint {
        nonce: d.nonce,
        to: t.protocol_to,
        amount: minted,
    };
    let payer = Actor::new(t.taker, ctx.token);
    let lent = grants::lend_actor(input, payer);
    let buffer = buffer_holding(e, ctx.token, d.config);
    Response::set_state(next.encode())
        .send(token::transfer(payer, buffer.account_id, filled).with_grants(lent))
        .send(token::burn(buffer, filled).with_pda_seeds([buffer_seed(d.config)]))
        .send_sync(accounting_actor(e, d.config), &taken)
        .send_sync(Actor::new(d.config, e), &mint)
}

/// `DebtClose` at the auction: v0.2.4's `close_debt` (`NotLive`, `DelayNotElapsed`), then the
/// report of the released lot.
fn on_close(input: &ReceiveInput, now_ms: u64, ctx: &SystemCtx) -> Response {
    let d = load_from_config(input, ctx);
    let (next, released) = close_debt_op(&d, ctx, now_ms).unwrap_or_else(|err| fail(err));
    let closed = EngineMsg::DebtClosed {
        config: d.config,
        nonce: d.nonce,
        lot_left: released,
        now_ms,
    };
    Response::set_state(next.encode()).send_sync(accounting_actor(engine(input), d.config), &closed)
}

/// The accounting of `config`, receiving from exactly `debt_actor(E, config, nonce)`
/// (`debt_report_sender`).
fn accounting_from(input: &ReceiveInput, config: AccountId, nonce: u64) -> AccountingState {
    debt_report_sender(input, config, nonce).unwrap_or_else(|err| fail(err))
}

/// `DebtTaken` at the accounting: `record_debt_take(filled)`, the mint booked; a take that
/// emptied the lot ends the auction.
fn on_taken(
    input: &ReceiveInput,
    (config, nonce): (AccountId, u64),
    amounts: (u128, u128),
    ended: bool,
    now_ms: u64,
    bucket: MintBucketArgs,
) -> Response {
    let acc = accounting_from(input, config, nonce);
    let next = book_debt_take(&acc, amounts, ended, now_ms, bucket).unwrap_or_else(|err| fail(err));
    Response::set_state(next.encode())
}

/// `DebtClosed` at the accounting: the reservation of the untaken lot is released.
fn on_closed(
    input: &ReceiveInput,
    (config, nonce): (AccountId, u64),
    released: u128,
    now_ms: u64,
) -> Response {
    let acc = accounting_from(input, config, nonce);
    let next = book_debt_close(&acc, released, now_ms).unwrap_or_else(|err| fail(err));
    Response::set_state(next.encode())
}

/// `Mint` at the config `K`, only from `debt_actor(E, K, nonce)`: the token's `Mint` of the
/// protocol definition `protocol_def(E, K)` at `K`'s own token actor `(K, T)`, authorised by
/// `K`'s CONFIG seed (the seed of exactly `K`'s account); the token forwards it to the
/// definition, which checks the sender's account is its mint authority, `K`.
fn on_mint(input: &ReceiveInput, nonce: u64, to: AccountId, amount: u128) -> Response {
    mint_sender(input, nonce).unwrap_or_else(|err| fail(err));
    let c = ConfigState::decode(input.pre_state.as_ref())
        .unwrap_or_else(|| fail(EngineError::WrongAccount("config")));
    let k = input.receiver;
    let definition = protocol_def(k.program_account_id, k.account_id);
    let authority = Actor::new(k.account_id, c.token);
    let mint = token::mint(authority, definition, to, amount);
    Response::keep_state().send(mint.with_pda_seeds([config_seed(c.admin, c.salt)]))
}
