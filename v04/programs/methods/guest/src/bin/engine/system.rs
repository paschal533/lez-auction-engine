//! System operations (design note §4.2 rows 9-16, §4.3 a): the one Read block at the accounting
//! actor `Acc = accounting_actor(E, K)` that `settle_debt`, the surplus and debt auctions and
//! `check_solvency` share.
//!
//! 1. Root at the config `K = (config, E)`, permissionless ([`root`]): the receiver must be the
//!    named config (`WrongAccount("config")`); for every op but `SettleDebt`, which claims no
//!    time, `K` stores the claim in `pending_clock` and sends `ReadTimestamp { granularity }` to
//!    the clock ([`config_root`], ADR-083); then `System` with the config's [`SystemCtx`] to its
//!    accounting, and last `Proceed` to `K` itself ([`end_at_config`]). The clock's reply runs
//!    before `K`'s next send (depth first): `read::on_config_reply` checks the claim against it
//!    (6078) and clears `pending_clock`; `read::proceed` refuses while it is set (6078, a clock
//!    that never answered). Every system root is at `K` (ruling R-9d): `Acc` does not
//!    store its config, and an absent surplus/debt auction could not yield the engine's error.
//! 2. `System` at `Acc` ([`on_system`]), only from `(k, E)` with `receiver ==
//!    accounting_actor(E, k)` and `ctx.config == k`: writes a [`SystemPending`], sends `ReadState`
//!    to the buffer's stablecoin holding, `ReadState` to the reference oracle (every op but
//!    `SettleDebt`, when configured), and `Proceed` to itself.
//! 3. [`on_reply`] takes each reading from exactly the actor asked, once; a second reply fails
//!    `WrongAccount("pending")`. An empty buffer holding (never credited) reads as 0; a reference
//!    reply that is not an oracle state is `RefReading::Undecodable` (admin price, never a panic).
//! 4. [`proceed`] needs every reading, clears the scratch and runs the op: `SettleDebt` burns
//!    `min(amount, buffer, unbacked - debt_on_auction)` from the buffer under its `BUFFER` seed;
//!    `StartSurplus` (its nonce checked before the reads) starts a surplus auction
//!    (`surplus::start`); `StartDebt` (its nonce and relist delay checked before the reads)
//!    starts a debt auction (`debt::start`); `CheckSolvency` settles, then refuses while a debt
//!    auction is live or, on a `Freeze` decision, sends `Freeze` to the config, which sends
//!    `EngineFreezeNewDebt` to its bound host ([`on_freeze`]).

use auction_engine_params::EngineError;
use borsh::BorshDeserialize;
use engine_core::{
    SystemCtx, SystemOp, SystemPending,
    actors::{accounting_actor, buffer_holding, buffer_seed},
    assertions::{freeze_sender, system_sender},
    check::{expect_root, fail},
    gate,
    msg::{ClockMsg, EngineMsg},
    solvency::SolvencyDecision,
    state::{AccountingState, ConfigState, OracleReadingRec},
    system::{check_solvency_op, debt_precheck, ref_price},
    system_state::RefReading,
};
use lee_core::{
    account::{AccountId, Actor},
    program::{ReceiveInput, Response, StateReply, SyncMessage},
};
use mock_host_core::HostMsg;
use oracle_core::{OracleMsg, OracleState};
use risk_core::pause::Op;
use token_core::{Holding, TokenMsg, holding_actor};

use crate::{admin::engine, debt, surplus};

/// Root `SettleDebt` at the named config (row 9).
pub fn on_settle_debt(input: &ReceiveInput, config: AccountId, amount: u128) -> Response {
    expect_root(input);
    root(input, config, SystemOp::SettleDebt { amount }, 0)
}

/// Root `CheckSolvency` at the named config (row 16).
pub fn on_check_solvency(input: &ReceiveInput, config: AccountId, now_ms: u64) -> Response {
    expect_root(input);
    root(input, config, SystemOp::CheckSolvency, now_ms)
}

/// `Freeze` at the config, from exactly its accounting (`freeze_sender`): `EngineFreezeNewDebt`
/// to the config's bound host, which accepts it only from this config actor.
pub fn on_freeze(input: &ReceiveInput) -> Response {
    let c = freeze_sender(input).unwrap_or_else(|err| fail(err));
    Response::keep_state().send_sync(c.host, &HostMsg::EngineFreezeNewDebt)
}

/// A system root at the config `config`: reads the clock for the claim `now_ms` (except for
/// `SettleDebt`), runs the config's pause gate (`gate::system_gate`), hands `op` to the
/// config's accounting and ends at the config's `Proceed`.
pub fn root(input: &ReceiveInput, config: AccountId, op: SystemOp, now_ms: u64) -> Response {
    let claim = (!matches!(op, SystemOp::SettleDebt { .. })).then_some(now_ms);
    let (c, response) = config_root(input, config, claim);
    // The pause gate before the relay (ADR-073): level 2 and up stops the system starts.
    let gated = match op {
        SystemOp::SettleDebt { .. } => Op::SettleDebt,
        SystemOp::StartSurplus { .. } => Op::StartSurplus,
        SystemOp::StartDebt { .. } => Op::StartDebt,
        SystemOp::CheckSolvency => Op::CheckSolvency,
    };
    gate::system_gate(&c, gated).unwrap_or_else(|err| fail(err));
    let system = EngineMsg::System {
        op,
        now_ms,
        ctx: Box::new(SystemCtx::from_config(config, &c)),
    };
    let response = response.send_sync(accounting_actor(engine(input), config), &system);
    end_at_config(input, response, &c)
}

/// A root at the config `config` (every system root, ruling R-9d): [`config_at`], then with a
/// claim `now_ms` (ruling R13-4) [`claim_clock`] on the config as it is; without one it keeps
/// the state and sends nothing. Returns the config as written. The caller sends nothing that
/// writes the config and ends with [`end_at_config`].
pub fn config_root(
    input: &ReceiveInput,
    config: AccountId,
    now_ms: Option<u64>,
) -> (ConfigState, Response) {
    let c = config_at(input, config);
    match now_ms {
        Some(now_ms) => claim_clock(c, now_ms),
        None => (c, Response::keep_state()),
    }
}

/// The config at a root naming `config`: the receiver must be that config and hold a config
/// state (`WrongAccount("config")`).
pub fn config_at(input: &ReceiveInput, config: AccountId) -> ConfigState {
    if input.receiver != Actor::new(config, engine(input)) {
        fail(EngineError::WrongAccount("config"));
    }
    ConfigState::decode(input.pre_state.as_ref())
        .unwrap_or_else(|| fail(EngineError::WrongAccount("config")))
}

/// Writes `written` (the config as its caller changed it) with the claim `now_ms` in
/// `pending_clock`, and sends `ReadTimestamp` to its clock (ruling R13-4). Returns the config as
/// written; the caller sends nothing that writes the config and ends with [`end_at_config`].
pub fn claim_clock(written: ConfigState, now_ms: u64) -> (ConfigState, Response) {
    // A committed config never holds a claim (`read::proceed` refuses it); one root per
    // transaction, so a held claim is never overwritten.
    if written.pending_clock.is_some() {
        fail(EngineError::WrongAccount("pending"));
    }
    let pending = ConfigState {
        pending_clock: Some(now_ms),
        ..written
    };
    let read = ClockMsg::ReadTimestamp {
        granularity: pending.clock_granularity_ms,
    };
    let response = Response::set_state(pending.encode()).send_sync(pending.clock, &read);
    (pending, response)
}

/// The last send of a [`config_root`] caller: `Proceed` to the config itself when it read the
/// clock, so the transaction fails unless the clock answered and the claim held.
pub fn end_at_config(input: &ReceiveInput, response: Response, c: &ConfigState) -> Response {
    if c.pending_clock.is_none() {
        return response;
    }
    response.send_sync(input.receiver, &EngineMsg::Proceed)
}

/// The buffer's stablecoin holding of `ctx`'s config, the one actor whose balance counts.
fn buffer_reader(e: AccountId, ctx: &SystemCtx) -> Actor {
    let buffer = buffer_holding(e, ctx.token, ctx.config);
    holding_actor(ctx.token, buffer.account_id, ctx.stable_def)
}

/// `System` at the accounting, from exactly its config (`system_sender`): start the Read block.
pub fn on_system(input: &ReceiveInput, op: SystemOp, now_ms: u64, ctx: SystemCtx) -> Response {
    let acc = system_sender(input, ctx.config).unwrap_or_else(|err| fail(err));
    precheck(op, now_ms, &acc, ctx.ext.debt_relist_delay_ms);
    let pending = SystemPending {
        op,
        now_ms,
        ctx,
        buffer: None,
        reference: None,
    };
    let oracle = pending
        .ctx
        .ref_oracle
        .filter(|_| pending.awaits_reference());
    let buffer = buffer_reader(engine(input), &pending.ctx);
    let next = AccountingState {
        pending: Some(pending),
        ..acc
    };
    let mut response = Response::set_state(next.encode()).send_sync(buffer, &TokenMsg::ReadState);
    if let Some(oracle) = oracle {
        response = response.send_sync(oracle, &OracleMsg::ReadState);
    }
    response.send_sync(input.receiver, &EngineMsg::Proceed)
}

/// The op's checks before any read: a surplus start names the accounting's next nonce
/// (`NonceMismatch`); a debt start too, and its relist delay has elapsed at the claimed time
/// `now_ms` (`DelayNotElapsed`, ADR-039; the delay is the config's `debt_relist_delay_ms`, carried in
/// the `System` context); `SettleDebt` and `CheckSolvency` check nothing.
fn precheck(op: SystemOp, now_ms: u64, acc: &AccountingState, relist_delay_ms: u64) {
    match op {
        SystemOp::SettleDebt { .. } | SystemOp::CheckSolvency => {}
        SystemOp::StartSurplus { nonce } => {
            if nonce != acc.surplus_nonce {
                fail(EngineError::NonceMismatch);
            }
        }
        SystemOp::StartDebt { nonce } => {
            debt_precheck(acc, nonce, now_ms, relist_delay_ms).unwrap_or_else(|err| fail(err));
        }
    }
}

/// A reading for the pending system op, from exactly the buffer holding or the reference oracle,
/// each once.
pub fn on_reply(input: &ReceiveInput) -> Option<Response> {
    let acc = AccountingState::decode(input.pre_state.as_ref())?;
    let mut pending = acc.pending.clone()?;
    let from = input.from?;
    let buffer = buffer_reader(engine(input), &pending.ctx);
    let reference = pending
        .ctx
        .ref_oracle
        .filter(|_| pending.awaits_reference());
    if from == buffer && pending.buffer.is_none() {
        pending.buffer = Some(holding_balance(input, EngineError::WrongAccount("buffer")));
    } else if Some(from) == reference && pending.reference.is_none() {
        pending.reference = Some(reference_reading(input));
    } else if from == buffer || Some(from) == reference {
        fail(EngineError::WrongAccount("pending"));
    } else {
        return None;
    }
    let next = AccountingState {
        pending: Some(pending),
        ..acc
    };
    Some(Response::set_state(next.encode()))
}

/// A holding's balance from its `StateReply`: 0 for an empty state (never credited), else a
/// holding's; anything else fails with `err`.
pub fn holding_balance(input: &ReceiveInput, err: EngineError) -> u128 {
    let reply = StateReply::try_from_slice(&input.message).unwrap_or_else(|_| fail(err));
    let state = reply.state.as_ref();
    if state.is_empty() {
        return 0;
    }
    Holding::decode(state).unwrap_or_else(|| fail(err)).balance
}

/// The reference oracle's reading; anything but an oracle state is `Undecodable`.
fn reference_reading(input: &ReceiveInput) -> RefReading {
    StateReply::try_from_slice(&input.message)
        .ok()
        .and_then(|reply| OracleState::decode(reply.state.as_ref()))
        .map_or(RefReading::Undecodable, |o| {
            RefReading::Valid(OracleReadingRec {
                price_raw: o.price_ray,
                confidence_raw: o.confidence,
                timestamp_ms: o.timestamp_ms,
            })
        })
}

/// The sentinel at the accounting (the caller checked it came from the actor itself): every
/// reading must be in; clear the scratch and run the op.
pub fn proceed(input: &ReceiveInput) -> Response {
    let acc = AccountingState::decode(input.pre_state.as_ref())
        .unwrap_or_else(|| fail(EngineError::WrongAccount("accounting")));
    let pending = acc
        .pending
        .clone()
        .unwrap_or_else(|| fail(EngineError::WrongAccount("proceed")));
    let buffer = pending
        .buffer
        .unwrap_or_else(|| fail(EngineError::WrongAccount("buffer")));
    if pending.awaits_reference() && pending.reference.is_none() {
        fail(EngineError::WrongAccount("ref_oracle"));
    }
    let cleared = AccountingState {
        pending: None,
        ..acc
    };
    match pending.op {
        SystemOp::SettleDebt { amount } => {
            settle_debt(input, &cleared, &pending.ctx, (amount, buffer))
        }
        SystemOp::StartSurplus { nonce } => {
            surplus::start(input, &cleared, &pending, (buffer, nonce))
        }
        SystemOp::StartDebt { nonce } => debt::start(input, &cleared, &pending, (buffer, nonce)),
        SystemOp::CheckSolvency => check_solvency(input, &cleared, &pending, buffer),
    }
}

/// v0.2.4 `settle_debt`: books the burn, then the buffer's `Burn` ([`buffer_burn`]).
fn settle_debt(
    input: &ReceiveInput,
    acc: &AccountingState,
    ctx: &SystemCtx,
    (amount, buffer): (u128, u128),
) -> Response {
    let (next, burned) = acc.core().settle_debt(amount, buffer);
    let response = Response::set_state(AccountingState::with_core(acc, &next).encode());
    buffer_burn(input, ctx, response, burned)
}

/// v0.2.4 `check_solvency` at the accounting's `Proceed`: books the implicit settle (and, on a
/// `Freeze`, `host_frozen_by_engine`), sends the buffer's `Burn` first, then on a `Freeze`
/// decision `Freeze` to the config, which asks the host. `RecoveryInProgress` reverts the whole
/// transaction, settle included; so does a host that refuses the freeze (Review Focus 4).
fn check_solvency(
    input: &ReceiveInput,
    acc: &AccountingState,
    pending: &SystemPending,
    buffer: u128,
) -> Response {
    let (ctx, now_ms) = (&pending.ctx, pending.now_ms);
    let reference = ref_price(ctx, pending.reference, now_ms);
    let (next, burned, decision) =
        check_solvency_op(acc, ctx, buffer, reference, now_ms).unwrap_or_else(|err| fail(err));
    let response = buffer_burn(input, ctx, Response::set_state(next.encode()), burned);
    if decision != SolvencyDecision::Freeze {
        return response;
    }
    response.send_sync(Actor::new(ctx.config, engine(input)), &EngineMsg::Freeze)
}

/// Appends the buffer's `Burn` of `burned` at its token actor (`BUFFER` seed, R-8b's token
/// exception) if anything burns; a `Burn` on an absent holding would write a fresh state the
/// transaction cannot admit.
fn buffer_burn(
    input: &ReceiveInput,
    ctx: &SystemCtx,
    response: Response,
    burned: u128,
) -> Response {
    if burned == 0 {
        return response;
    }
    let burn = TokenMsg::Burn {
        definition: ctx.stable_def,
        amount: burned,
    };
    let holder = buffer_holding(engine(input), ctx.token, ctx.config);
    response.send(SyncMessage::new(holder, &burn).with_pda_seeds([buffer_seed(ctx.config)]))
}
