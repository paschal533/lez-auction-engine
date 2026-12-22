//! The engine's message set (design note §4.2). Variant order is part of the wire format: the
//! root variants come first, in the order of the instruction table, then the internal ones. New
//! variants are only ever appended. Replies to `ReadState` arrive as LEZ `StateReply`s, not as
//! `EngineMsg`, so the Read block needs no variant of its own.

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use borsh::{BorshDeserialize, BorshSerialize};
use lee_core::account::{AccountId, Actor};
use risk_core::{EngineExtArgs, RiskArgs};

use crate::{
    host::{HostKind, HostSeen},
    pending::{CollateralPendingOp, PendingTarget},
    state::{CollateralState, ObserveCtx},
    system_state::{SystemCtx, SystemOp},
};

/// Borsh variant index of [`EngineMsg::Seized`] (ruling R-P1); the mock host encodes the same.
pub const SEIZED_INDEX: u8 = 5;

#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum EngineMsg {
    // Root variants (0-4): sent by a transaction, at a proxy `(signer, E)` or at the actor itself.
    /// 0. Creates the config at the config actor, then `Accounting` and the protocol token's
    ///    definition `(protocol_def(E, K), T)`, mint authority `(K, T)`, its genesis supply sent to
    ///    `protocol_genesis.to` (none without a genesis). The config names that definition only
    ///    while `params.protocol_token_enabled`; `ref_oracle` fills the reference-oracle slot,
    ///    present iff `params.ref_oracle_enabled`. `ext` is the engine's reference-oracle and
    ///    relist parameters (Plan 10, R10-1). `clock_granularity_ms` is the step the clock's
    ///    timestamp is read at, `1..=slack_ms + 1` (ruling R13-2). `host_kind` is which program
    ///    `host` is (Plan 16 step 5), appended last.
    Init {
        salt: u64,
        params: Box<EngineParamsArgs>,
        host: Actor,
        token: AccountId,
        stable_def: AccountId,
        oracle: Actor,
        clock: Actor,
        slack_ms: u64,
        ref_oracle: Option<Actor>,
        protocol_genesis: Option<ProtocolGenesis>,
        ext: Box<EngineExtArgs>,
        clock_granularity_ms: u64,
        host_kind: HostKind,
    },
    /// 1. Sets (or replaces) a collateral type's parameters, then observes the feed with the new
    ///    admin flag at the clock claim `now_ms` (row 2). `risk` is the type's Tier 2 parameters
    ///    (spec §3.1.6, §3.2.4), appended last.
    SetCollateral {
        salt: u64,
        collateral_def: AccountId,
        args: CollateralArgs,
        now_ms: u64,
        risk: Box<RiskArgs>,
    },
    /// 2. Liquidates `position`; `nonce` is the expected auction number, `now_ms` the clock claim.
    Liquidate {
        config: AccountId,
        collateral_def: AccountId,
        position: AccountId,
        nonce: u64,
        now_ms: u64,
    },
    /// 3. A bid on the auction `(config, position, nonce)`, root at the collateral actor
    ///    `collateral_actor(E, config, collateral_def)`. `bidder` pays the charge from its own
    ///    holding `(bidder, T)`, so it must sign (rows 5-6); the collateral is paid to
    ///    `collateral_to`'s holding (the bidder itself, or any other account it names).
    Bid {
        bidder: AccountId,
        collateral_to: AccountId,
        config: AccountId,
        collateral_def: AccountId,
        position: AccountId,
        nonce: u64,
        max_debt_in: u128,
        min_collateral_out: u128,
        now_ms: u64,
    },
    /// 4. The owner claims the leftover collateral of a settled auction, root at the owner's
    ///    proxy `(owner, E)` (row 8); it is paid to `to`'s holding (the owner itself, or any
    ///    other account it names), appended last.
    ClaimLeftover {
        config: AccountId,
        position: AccountId,
        nonce: u64,
        to: AccountId,
    },

    // Internal variants (5 and up).
    /// 5. Host to auction: the position was seized (ruling R-P1). From the actor `(requested position, bound host program)` only.
    Seized {
        position: AccountId,
        owner: AccountId,
        collateral: u128,
        normalized_debt: u128,
        nominal_debt: u128,
    },
    /// 6. Collateral actor to config: observation done, the liquidation may go ahead (row 4 context).
    LiqCtx {
        position: AccountId,
        nonce: u64,
        keeper: AccountId,
        now_ms: u64,
        /// The bid price `P` (v0.2.4 `bid_price`) of this observation.
        price_ray: u128,
        /// The collateral actor's state after this observation.
        collateral: Box<CollateralState>,
        /// The host's minimum collateral ratio, in RAY, of this observation (Plan 11).
        min_cr_ray: u128,
        /// What else the host's reply of this observation told, on a host kind whose seizure
        /// needs it (Plan 16 step 5); `None` on the mock. Appended last. Boxed as in
        /// `PendingObserve`; the bytes are those of the value itself.
        host_seen: Option<Box<HostSeen>>,
    },
    /// 7. Config to `position`'s record: auction number `nonce`; the record asserts
    ///    `nonce == count`, then increments.
    Bump { position: AccountId, nonce: u64 },
    /// 8. Config to auction (empty state): creates it in `AwaitingSeize`, bound to `host`, with
    ///    what the host's `Seized` report is quoted against.
    Open {
        position: AccountId,
        nonce: u64,
        keeper: AccountId,
        host: Actor,
        token: AccountId,
        stable_def: AccountId,
        now_ms: u64,
        price_ray: u128,
        collateral: Box<CollateralState>,
        global_cap: u128,
        global_reserved: u128,
        /// The host's minimum collateral ratio, in RAY, of this observation (Plan 11).
        min_cr_ray: u128,
    },
    /// 9. Auction to collateral actor and config: reserve `amount` of cap for the auction.
    Reserve {
        position: AccountId,
        nonce: u64,
        amount: u128,
    },
    /// 10. Auction to collateral actor and config: release `amount` of cap at chain end.
    ///     `shortfall` is the debt this auction's chain end booked as unbacked; the collateral
    ///     actor adds it to its per-type ledger, the config ignores it.
    Release {
        position: AccountId,
        nonce: u64,
        amount: u128,
        shortfall: u128,
    },
    /// 11. Auction to accounting `accounting_actor(E, config)`: the auction `(config, position,
    ///     nonce)` settled with these cumulative totals and this chain end (v0.2.4
    ///     `record_settled`).
    Settled {
        config: AccountId,
        position: AccountId,
        nonce: u64,
        debt_raised: u128,
        penalty_raised: u128,
        shortfall: u128,
        release: u128,
        leftover: u128,
    },
    /// 12. Sentinel, the last message of a liquidation: the conversation must have reached its end.
    Finish,
    /// 13. Collateral actor to auction: a bid with its observation context (rows 5-6): the bid
    ///     price `P`, the clock claim, the type's pause total after this (live) observation, and
    ///     the type's current `min_bid` and `chost` (v0.2.4 quotes with the current parameters).
    ///     `bidder` pays, `collateral_to` is paid the collateral, as in the root `Bid`.
    BidCtx {
        bidder: AccountId,
        collateral_to: AccountId,
        position: AccountId,
        nonce: u64,
        max_debt_in: u128,
        min_collateral_out: u128,
        price_ray: u128,
        now_ms: u64,
        paused_total_ms: u64,
        min_bid: u128,
        chost: u128,
        /// The open pause clock of a D4 fallback bid (spec §3.2.3); `None` for a live bid.
        paused_since_ms: Option<u64>,
        /// Whether the price is the D4 fallback price (spec §3.2.3).
        fallback: bool,
    },
    /// 14. Sentinel of the Read block: the replies are in, consume them.
    Proceed,
    /// 15. Config to collateral actor (COLL seed): writes the validated `SetCollateral` with the
    ///     config's observe context, and sends nothing; `Observe` follows unseeded. On an
    ///     existing type a change that loosens anything (spec §3.8) is not written but queued in
    ///     the type's slot, due at the claim `now_ms` (checked by the `Observe` that follows) plus
    ///     `ctx.slack_ms` plus the config's `loosen_delay_ms` (`now_ms` and `loosen_delay_ms`
    ///     appended last).
    Configure {
        collateral_def: AccountId,
        args: CollateralArgs,
        ctx: ObserveCtx,
        /// The validated `SetCollateral` risk parameters (Plan 9 ruling R9-4).
        risk: Box<RiskArgs>,
        now_ms: u64,
        loosen_delay_ms: u64,
    },
    /// 16. A seeded probe (ruling R-8b, kept by R13-7): its handler only asserts the receiver
    ///     holds a `kind` state and sends nothing, so an absent PDA fails with the engine's own
    ///     error. The real message follows it unseeded, as its next sibling. (LEZ v0.4.1
    ///     inherits no grant, so R-8b's reason is gone; the probes keep the conversations and
    ///     refusal texts unchanged.)
    Probe { kind: ProbeKind },
    /// 17. After the seeded `Init` created the config: proxy to config, the config's reads and
    ///     the accounting's creation; config to accounting (ACCT seed), the creation itself.
    InitReads,
    /// 18. After the seeded `Configure` wrote the parameters: config to collateral actor, observe
    ///     at the clock claim `now_ms`.
    Observe { now_ms: u64 },
    /// 19. Root at the config `K = (config, E)`, permissionless (row 7; v0.2.4 `settle_empty`):
    ///     settles the auction `(config, position, nonce)` whose lot is empty. `K` sends a seeded
    ///     `Probe { Auction }`, then this message unseeded to the auction, which accepts it only
    ///     from `K` and ends with the same `Settled` / `Release` tail as a bid's chain end.
    SettleEmpty {
        config: AccountId,
        position: AccountId,
        nonce: u64,
    },
    /// 20. Root at the admin's proxy (row 1; v0.2.4 `set_engine_params`): a seeded
    ///     `Probe { Config }`, then this message unseeded to the config, which validates and writes
    ///     the parameters, then asks the collateral actor of its recorded type (if any, behind a
    ///     seeded `Probe { Collateral }`) for `AssertCapAtMost`, and, if the protocol token, the
    ///     reference oracle or the system parameters change, the accounting for
    ///     `AssertSystemIdle`. The actors fixed at `Init` are not settable; `slack_ms` is, by
    ///     [`EngineMsg::SetSlack`]. `ext` replaces the engine's reference-oracle and relist
    ///     parameters; a change of `ext.ref_scale` is a locked-field change (R10-5).
    ///     A change that loosens anything (spec §3.8) is not written: it waits `loosen_delay_ms`
    ///     in the config's pending slot, due at the clock-checked claim `now_ms` (appended last)
    ///     plus the slack plus the delay, and sends no assertion; only
    ///     `protocol_token_ref_price` is written now.
    SetEngineParams {
        salt: u64,
        params: Box<EngineParamsArgs>,
        ref_oracle: Option<Actor>,
        ext: Box<EngineExtArgs>,
        now_ms: u64,
    },
    /// 21. Root at `collateral_actor(E, config, collateral_def)`, permissionless (row 3; v0.2.4
    ///     `observe_feed`): observes the feed at the clock claim `now_ms` and records the pause
    ///     clock; a stale feed is recorded, not refused.
    ObserveFeed {
        config: AccountId,
        collateral_def: AccountId,
        now_ms: u64,
    },
    /// 22. Config to collateral actor: the type's cap must not exceed `global_cap`
    ///     (`TypeCapAboveGlobal`). Sends nothing.
    AssertCapAtMost { global_cap: u128 },
    /// 23. Config to accounting: no surplus or debt auction may be live
    ///     (`ProtocolTokenLocked`). Sends nothing.
    AssertSystemIdle,
    /// 24. Root at the config `K = (config, E)`, permissionless (row 9; v0.2.4 `settle_debt`):
    ///     `K` sends `System { SettleDebt }` to its accounting, which reads the buffer and burns
    ///     `min(amount, buffer, unbacked - debt_on_auction)` from it.
    SettleDebt { config: AccountId, amount: u128 },
    /// 25. Config to its accounting `accounting_actor(E, config)`: run `op` with the config's
    ///     context at the clock claim `now_ms` (checked by `K` against the clock's reading,
    ///     ADR-083, for every op but `SettleDebt`). The accounting reads the buffer (and the
    ///     reference oracle), then acts at `Proceed`.
    System {
        op: SystemOp,
        now_ms: u64,
        ctx: Box<SystemCtx>,
    },
    /// 26. Root at the config `K`, permissionless (row 10; v0.2.4 `start_surplus_auction`): `K`
    ///     reads the clock to check the claim (ADR-083) and sends
    ///     `System { StartSurplus { nonce } }` to its accounting, which reads the buffer (and the
    ///     reference oracle), settles, moves the lot into the auction's vault and opens
    ///     `surplus_actor(E, config, nonce)`.
    StartSurplus {
        config: AccountId,
        nonce: u64,
        now_ms: u64,
    },
    /// 27. Root at `K` (row 11; v0.2.4 `take_surplus`): `taker` pays protocol tokens from its own
    ///     holding (so it signs) for up to `amount_coin` stablecoin, paid to `coin_to`'s holding
    ///     (the taker itself, or any other account it names). `K` reads the clock to check the
    ///     claim (ADR-083), probes the auction and sends it `SurplusTake`.
    TakeSurplus {
        taker: AccountId,
        coin_to: AccountId,
        config: AccountId,
        nonce: u64,
        amount_coin: u128,
        max_protocol_in: u128,
        now_ms: u64,
    },
    /// 28. Root at `K`, permissionless (row 12; v0.2.4 `close_surplus_auction`): after the TTL
    ///     the vault's whole balance returns to the buffer. `K` reads the clock to check the
    ///     claim (ADR-083), probes the auction and sends it `SurplusClose`.
    CloseSurplus {
        config: AccountId,
        nonce: u64,
        now_ms: u64,
    },
    /// 29. Accounting to `surplus_actor(E, config, nonce)` (SURP seed, empty state; a leaf):
    ///     creates the live auction.
    SurplusOpen {
        config: AccountId,
        nonce: u64,
        lot: u128,
        start_ms: u64,
        ref_ray: u128,
    },
    /// 30. Config to its surplus auction: a take with the config's context; `taker` pays,
    ///     `coin_to` is paid the stablecoin, as in the root `TakeSurplus`.
    SurplusTake {
        taker: AccountId,
        coin_to: AccountId,
        amount_coin: u128,
        max_protocol_in: u128,
        now_ms: u64,
        ctx: Box<SystemCtx>,
    },
    /// 31. Config to its surplus auction: a close with the config's context.
    SurplusClose { now_ms: u64, ctx: Box<SystemCtx> },
    /// 32. Surplus auction to its accounting: `protocol_burned` burned; `ended` if the lot is
    ///     gone.
    SurplusTaken {
        config: AccountId,
        nonce: u64,
        protocol_burned: u128,
        ended: bool,
        now_ms: u64,
    },
    /// 33. Surplus auction to its accounting: closed, `amount` returned to the buffer.
    SurplusReturned {
        config: AccountId,
        nonce: u64,
        amount: u128,
        now_ms: u64,
    },
    /// 34. Root at `K`, permissionless (row 13; v0.2.4 `start_debt_auction`): `K` reads the
    ///     clock to check the claim (ADR-083) and sends `System { StartDebt { nonce } }`; the
    ///     accounting reads the buffer (and the reference oracle), settles, reserves the lot and
    ///     opens `debt_actor(E, K, nonce)`.
    StartDebt {
        config: AccountId,
        nonce: u64,
        now_ms: u64,
    },
    /// 35. Root at `K` (row 14; v0.2.4 `take_debt`): `taker` burns up to `amount_coin` of its own
    ///     stablecoin (so it signs) for at least `min_protocol_out` freshly minted protocol tokens,
    ///     minted to `protocol_to`'s holding (the taker itself, or any other account it names).
    TakeDebt {
        taker: AccountId,
        protocol_to: AccountId,
        config: AccountId,
        nonce: u64,
        amount_coin: u128,
        min_protocol_out: u128,
        now_ms: u64,
    },
    /// 36. Root at `K`, permissionless (row 15; v0.2.4 `close_debt_auction`): after the TTL the
    ///     untaken lot's reservation is released.
    CloseDebt {
        config: AccountId,
        nonce: u64,
        now_ms: u64,
    },
    /// 37. Accounting to `debt_actor(E, config, nonce)` (DEBT seed, empty state; a leaf).
    DebtOpen {
        config: AccountId,
        nonce: u64,
        lot: u128,
        start_amount: u128,
        start_ms: u64,
    },
    /// 38. Config to its debt auction: a take with the config's context; `taker` pays,
    ///     `protocol_to` is minted the protocol tokens, as in the root `TakeDebt`.
    DebtTake {
        taker: AccountId,
        protocol_to: AccountId,
        amount_coin: u128,
        min_protocol_out: u128,
        now_ms: u64,
        ctx: Box<SystemCtx>,
    },
    /// 39. Config to its debt auction: a close with the config's context.
    DebtClose { now_ms: u64, ctx: Box<SystemCtx> },
    /// 40. Debt auction to its accounting: `filled` burned, `minted` minted; `ended` if the lot
    ///     is gone.
    DebtTaken {
        config: AccountId,
        nonce: u64,
        filled: u128,
        minted: u128,
        ended: bool,
        now_ms: u64,
        /// The mint bucket's capacity from the config's engine parameters (spec 3.7); 0 = off.
        mint_bucket_cap: u128,
        /// The mint bucket's refill period, ms.
        mint_bucket_period_ms: u64,
    },
    /// 41. Debt auction to its accounting: closed, `lot_left` released.
    DebtClosed {
        config: AccountId,
        nonce: u64,
        lot_left: u128,
        now_ms: u64,
    },
    /// 42. Debt auction `nonce` to its config: mint `amount` to `to`. `K` accepts it only from
    ///     `debt_actor(E, K, nonce)` and sends the token's `Mint` at `(K, T)`, the mint authority.
    Mint {
        nonce: u64,
        to: AccountId,
        amount: u128,
    },
    /// 43. Root at `K`, permissionless (row 16; v0.2.4 `check_solvency`): `K` reads the clock
    ///     to check the claim (ADR-083) and sends `System { CheckSolvency }`; the accounting reads
    ///     the buffer (and the reference oracle), settles what it can, then refuses while a debt
    ///     auction is live (`RecoveryInProgress`) or, on a `Freeze` decision, sends
    ///     [`EngineMsg::Freeze`].
    CheckSolvency { config: AccountId, now_ms: u64 },
    /// 44. Accounting to its config `K`: freeze new debt at the host. `K` accepts it only from
    ///     `accounting_actor(E, K)` and sends `EngineFreezeNewDebt` to its bound host.
    Freeze,
    /// 45. Root at the admin's proxy (ADR-064): a seeded `Probe { Config }`, then this message
    ///     unseeded to the config, which checks the admin and
    ///     [`clock_in_range`](crate::check::clock_in_range), writes `slack_ms` and
    ///     `clock_granularity_ms` (ruling R13-2, appended last) and sends the recorded collateral
    ///     actor a [`EngineMsg::SlackUpdate`], if any. The system instructions copy the new
    ///     values from the config at their next relay. A wider slack or a finer granularity
    ///     (spec §3.8) waits in the pending slot like a loosening
    ///     `SetEngineParams`, due at the clock-checked claim `now_ms` (appended last) plus the
    ///     slack in force plus the delay.
    SetSlack {
        salt: u64,
        slack_ms: u64,
        clock_granularity_ms: u64,
        now_ms: u64,
    },
    /// 46. Config to its recorded collateral actor, behind a seeded `Probe { Collateral }`, from
    ///     `SetSlack` (ADR-064): the collateral actor accepts it only from its own config, writes
    ///     `ctx.slack_ms` and `ctx.clock_granularity_ms` and sends nothing. Not sent while the
    ///     config has no collateral type.
    SlackUpdate {
        slack_ms: u64,
        clock_granularity_ms: u64,
    },
    /// 47. Root at the admin's proxy (ADR-073, spec §3.2.1): a seeded `Probe { Config }`, then
    ///     this message unseeded to the config, which checks the admin, `level <= 3`
    ///     (`InvalidConfig`) and that `collateral_def` is its recorded type
    ///     (`WrongAccount("collateral_def")`), writes `ext.system_level`, and sends the collateral
    ///     actor a [`EngineMsg::PauseLevelUpdate`] behind a seeded `Probe { Collateral }`, then
    ///     `Observe { now_ms }` unseeded so the pause clock records the change.
    ///     Raising the level applies at once. Lowering it under a non-zero `loosen_delay_ms` is
    ///     queued in the config's slot instead, due at the claim plus `slack_ms` plus the delay.
    SetPauseLevel {
        salt: u64,
        collateral_def: AccountId,
        level: u8,
        now_ms: u64,
    },
    /// 48. Config to its recorded collateral actor, from `SetPauseLevel`: the collateral actor
    ///     accepts it only from its own config, writes `ext.pause_level` and sends nothing.
    PauseLevelUpdate { level: u8 },
    /// 49. Root at the config `K = (config, E)`, permissionless (spec §3.8): applies the change
    ///     waiting in `target`'s slot once due at the claim `now_ms` (`ChangeNotDue`;
    ///     `NoPendingChange` when empty). The claim is checked against the clock (ADR-083): for
    ///     an engine or slack change `K` reads the clock itself; a pause-level change and the
    ///     collateral slot end with the `Observe { now_ms }` whose clock read checks it, so `K`
    ///     reads none there. `K` re-validates the change against the config as it is now,
    ///     keeping its current reference price; an engine change then runs `SetEngineParams`'s
    ///     assertions, a slack change its `SlackUpdate`.
    ApplyPending {
        config: AccountId,
        target: PendingTarget,
        now_ms: u64,
    },
    /// 50. Root at the admin's proxy: a seeded `Probe { Config }`, then this message unseeded to
    ///     the config, which checks the admin and empties `target`'s slot (`NoPendingChange` when
    ///     it is empty).
    CancelPending { salt: u64, target: PendingTarget },
    /// 51. Config to its recorded collateral actor, behind a seeded `Probe { Collateral }`, from
    ///     `ApplyPending` / `CancelPending` with the collateral target: the collateral actor
    ///     accepts it only from its own config and applies (due at `now_ms`, re-validated against
    ///     `global_cap`) or empties its slot (`NoPendingChange` when empty). Sends nothing; an
    ///     apply is followed by the config's `Observe { now_ms }`, which checks the claim.
    CollateralPending { op: CollateralPendingOp },
    /// 52. Root at the admin's proxy (ADR-092, decision D2 as ruled): a seeded
    ///     `Probe { Config }`, then this message unseeded to the config, which checks the admin
    ///     and that its host kind takes an oracle change (`InvalidConfig` on the mock kind),
    ///     writes `oracle` as its price oracle with both reads pending, and reads the oracle
    ///     and the host once each, as `Init` does: the oracle must answer with a price and the
    ///     host's state must name exactly `oracle` (`OracleMismatch`), its stablecoin and its
    ///     token (`HostMismatch`). Its recorded collateral actor, if any, gets an
    ///     [`EngineMsg::OracleUpdate`]; `Proceed` ends it. Until the admin sends this the config
    ///     keeps the oracle it has, whatever the host names. Applies at once, with no delay: the
    ///     only oracle it can write is the one the host already judges health by.
    AcceptHostOracle { salt: u64, oracle: Actor },
    /// 53. Config to its recorded collateral actor, behind a seeded `Probe { Collateral }`, from
    ///     `AcceptHostOracle`: the collateral actor accepts it only from its own config, writes
    ///     `ctx.oracle` and sends nothing. Not sent while the config has no collateral type.
    OracleUpdate { oracle: Actor },
}

/// The protocol token's genesis at `Init`: `supply` credited to `to`'s holding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct ProtocolGenesis {
    pub to: AccountId,
    pub supply: u128,
}

/// What a [`EngineMsg::Probe`] expects at its receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum ProbeKind {
    /// A config; otherwise `WrongAccount("config")`.
    Config,
    /// A collateral actor; otherwise `WrongAccount("coll_config")`.
    Collateral,
    /// An auction; otherwise `WrongAccount("auction")` (v0.2.4 `load_auction`).
    Auction,
    /// A surplus auction; otherwise `WrongAccount("surplus_auction")` (v0.2.4 `load_surplus`).
    Surplus,
    /// A debt auction; otherwise `WrongAccount("debt_auction")` (v0.2.4 `load_debt`).
    Debt,
}

/// The clock program's message set (`clock_core::Message` at LEZ v0.4.1), mirrored so the guest
/// needs no clock crate; only `ReadTimestamp` is sent (ruling R13-3). Pinned by a test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum ClockMsg {
    Tick {
        timestamp: u64,
        block_id: u64,
    },
    /// The clock replies [`ClockReply::BlockId`] with its block id rounded down to `granularity`.
    ReadBlockId {
        granularity: u64,
    },
    /// The clock replies [`ClockReply::Timestamp`] with its timestamp, ms, rounded down to
    /// `granularity` (at least 1).
    ReadTimestamp {
        granularity: u64,
    },
}

/// The clock's reply to a read (`clock_core::Reply` at LEZ v0.4.1), a sync message from
/// `clock_core::clock_actor()` back to the reader. Pinned by a test.
#[derive(Debug, Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum ClockReply {
    BlockId(u64),
    Timestamp(u64),
}

#[cfg(test)]
#[path = "msg_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "msg_layout_tests.rs"]
mod layout_tests;
