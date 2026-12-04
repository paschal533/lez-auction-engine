//! `Init`, `SetEngineParams`, `SetSlack` and `SetCollateral` past the proxy (design note §4.2
//! rows 0-2; v0.2.4 `admin.rs` `init_config` / `set_engine_params` / `set_collateral_config`).
//!
//! - Config `K = config_actor(E, admin, salt)`: accepts only `from == (admin, E)` and re-derives
//!   its own address from that sender and the salt.
//! - Accounting `accounting_actor(E, K)` and collateral `collateral_actor(E, K, def)`: accept only
//!   their config, re-derived from the sender and checked against their own address. The config
//!   relays a validated `SetCollateral` as `Configure` with its observe context; the collateral
//!   actor writes the parameters and then observes with the new admin flag (row 2, ruling R-7b).
//! - `Init` also creates the protocol token's definition `(protocol_def(E, K), T)`, minter `K`:
//!   `K` sends `NewDefinition` with the PROTOCOL seed from `InitReads` (an R-8b exception: an
//!   engine seed on a message to the token program, whose only descendant is the `Credit` leaf).
//! - `SetEngineParams` at `K` writes the validated parameters, then asks its recorded collateral
//!   actor for `AssertCapAtMost` and, if a locked field changes, the accounting for
//!   `AssertSystemIdle`; both accept only their config and send nothing.
//! - `SetSlack` at `K` writes a bounded `slack_ms` and `clock_granularity_ms` (ruling R13-2),
//!   then relays them to its recorded collateral actor as `SlackUpdate`, which accepts it only
//!   from its config (ADR-064).
//! - Either one that loosens anything (spec §3.8) is not written but queued in `K`'s pending
//!   slot (`pending`), which `ApplyPending` later writes with the same follow-ups. A loosening
//!   `SetCollateral` likewise waits in the collateral actor's own slot (`Configure`).

use auction_engine_params::{
    EngineError,
    args::{CollateralArgs, EngineParamsArgs, check_ref_price_step},
};
use engine_core::{
    actors::{
        accounting_actor, accounting_seed, collateral_actor, collateral_seed, config_actor,
        protocol_def, protocol_def_seed,
    },
    assertions,
    check::{clock_in_range, expect_from, fail},
    classify::{
        CollateralChange, EngineChange, collateral_change_loosens, engine_change_loosens,
        slack_change_loosens,
    },
    ext::{CollateralExt, ConfigExt, validate_engine_ext, validate_risk},
    msg::{EngineMsg, ProbeKind, ProtocolGenesis},
    pending::{
        ConfigChange, Decision, PendingCollateralChange, changes_nothing_but_the_ref_price, decide,
    },
    state::{
        AccountingState, CollateralState, ConfigState, ObserveCtx, SystemParamsRec, TAG_COLL,
        TAG_CONFIG, recs_from_schedule,
    },
};
use lee_core::{
    account::{AccountId, Actor},
    program::{ReceiveInput, Response, SyncMessage},
};
use mock_host_core::HostMsg;
use oracle_core::OracleMsg;
use risk_core::{EngineExtArgs, RiskArgs};
use token_core::TokenMsg;

use crate::pending;

/// The engine program `E`: the receiver's program.
pub fn engine(input: &ReceiveInput) -> AccountId {
    input.receiver.program_account_id
}

/// The sender's account; the sender must be an actor of this engine program.
pub fn engine_sender(input: &ReceiveInput, err: EngineError) -> AccountId {
    let from = input.from.unwrap_or_else(|| fail(err));
    expect_from(input, Actor::new(from.account_id, engine(input)), err);
    from.account_id
}

fn nonzero(id: AccountId) {
    if id == AccountId::new([0; 32]) {
        fail(EngineError::ZeroId);
    }
}

fn nonzero_actor(actor: Actor) {
    nonzero(actor.account_id);
    nonzero(actor.program_account_id);
}

/// At the config: the admin whose proxy `(admin, E)` sent the message, with the receiver being
/// exactly that admin's config for `salt`.
pub(crate) fn expect_admin_proxy(input: &ReceiveInput, salt: u64) -> AccountId {
    let admin = engine_sender(input, EngineError::NotAdmin);
    if input.receiver != config_actor(engine(input), admin, salt) {
        fail(EngineError::WrongAccount("config"));
    }
    admin
}

/// `Init` at the config, forwarded by the admin's proxy with the CONFIG seed.
pub fn on_init(input: &ReceiveInput, message: &EngineMsg) -> Response {
    let EngineMsg::Init {
        salt,
        params,
        host,
        token,
        stable_def,
        oracle,
        clock,
        slack_ms,
        ref_oracle,
        protocol_genesis,
        ext,
        clock_granularity_ms,
    } = message
    else {
        panic!("engine: BadMessage")
    };
    let admin = expect_admin_proxy(input, *salt);
    let config = InitConfig {
        admin,
        salt: *salt,
        params,
        host: *host,
        token: *token,
        stable_def: *stable_def,
        oracle: *oracle,
        clock: *clock,
        slack_ms: *slack_ms,
        ref_oracle: *ref_oracle,
        protocol_genesis: *protocol_genesis,
        ext: **ext,
        clock_granularity_ms: *clock_granularity_ms,
    };
    init_config(input, &config)
}

struct InitConfig<'a> {
    admin: AccountId,
    salt: u64,
    params: &'a EngineParamsArgs,
    host: Actor,
    token: AccountId,
    stable_def: AccountId,
    oracle: Actor,
    clock: Actor,
    slack_ms: u64,
    ref_oracle: Option<Actor>,
    protocol_genesis: Option<ProtocolGenesis>,
    ext: EngineExtArgs,
    clock_granularity_ms: u64,
}

/// The reference-oracle slot (v0.2.4 `optional_slot` / `check_distinct_slots`): an actor iff
/// enabled (`ZeroId` when enabled without one, `WrongAccount("unused slot")` when given while
/// disabled), never zero, never at one of the `distinct` accounts (the stablecoin and the
/// protocol definitions) and never an actor of the token program `token`, so never the buffer's
/// holding a system op reads beside it (ruling R-3b; `WrongAccount("ref_oracle")`).
fn ref_oracle_slot(
    enabled: bool,
    actor: Option<Actor>,
    token: AccountId,
    distinct: &[AccountId],
) -> Option<Actor> {
    match (enabled, actor) {
        (false, None) => None,
        (true, None) => fail(EngineError::ZeroId),
        (false, Some(_)) => fail(EngineError::WrongAccount("unused slot")),
        (true, Some(oracle)) => {
            nonzero_actor(oracle);
            if oracle.program_account_id == token || distinct.contains(&oracle.account_id) {
                fail(EngineError::WrongAccount("ref_oracle"));
            }
            Some(oracle)
        }
    }
}

/// v0.2.4 `check_distinct_slots` (`WrongAccount("protocol_token")`): `def`, a stablecoin or
/// collateral definition, is never the receiving config's own engine-mintable protocol
/// definition `protocol_def(E, K)`, whether or not the protocol token is enabled yet.
fn not_the_protocol_def(input: &ReceiveInput, def: AccountId) {
    if def == protocol_def(engine(input), input.receiver.account_id) {
        fail(EngineError::WrongAccount("protocol_token"));
    }
}

/// The protocol token the config `k` names: its definition while enabled.
fn protocol_token(engine: AccountId, k: AccountId, enabled: bool) -> Option<AccountId> {
    enabled.then(|| protocol_def(engine, k))
}

/// Creates the config (v0.2.4 checks and codes) with its oracle and host reads pending, and sends
/// nothing (ruling R-8b's shape, kept by R13-7: on LEZ v0.4.1 the seed's grant would not reach
/// a later message anyway, since nothing is inherited). `InitReads` follows.
fn init_config(input: &ReceiveInput, c: &InitConfig<'_>) -> Response {
    // Uninitialised = empty state; without the proxy's seed grant the PDA is not ours to create.
    if !input.pre_state.as_ref().is_empty() || !input.is_authorized() {
        fail(EngineError::WrongAccount("config"));
    }
    let system = c.params.validate().unwrap_or_else(|err| fail(err));
    validate_engine_ext(&c.ext).unwrap_or_else(|err| fail(err));
    clock_in_range(c.slack_ms, c.clock_granularity_ms).unwrap_or_else(|err| fail(err));
    nonzero_actor(c.host);
    nonzero(c.token);
    nonzero(c.stable_def);
    nonzero_actor(c.oracle);
    nonzero_actor(c.clock);
    not_the_protocol_def(input, c.stable_def);
    let k = input.receiver.account_id;
    let ref_oracle = ref_oracle_slot(
        c.params.ref_oracle_enabled,
        c.ref_oracle,
        c.token,
        &[c.stable_def, protocol_def(engine(input), k)],
    );
    if let Some(genesis) = c.protocol_genesis {
        nonzero(genesis.to);
    }

    let state = ConfigState {
        tag: TAG_CONFIG,
        salt: c.salt,
        admin: c.admin,
        host: c.host,
        token: c.token,
        stablecoin_definition_id: c.stable_def,
        oracle: c.oracle,
        clock: c.clock,
        slack_ms: c.slack_ms,
        protocol_token: protocol_token(engine(input), k, c.params.protocol_token_enabled),
        protocol_token_ref_price: c.params.protocol_token_ref_price,
        protocol_token_oracle: ref_oracle,
        ref_oracle_max_age_ms: c.params.ref_oracle_max_age_ms,
        global_cap: c.params.global_cap,
        global_reserved: 0,
        freeze_on_bad_debt: c.params.freeze_on_bad_debt,
        bad_debt_freeze_threshold: c.params.bad_debt_freeze_threshold,
        system: SystemParamsRec::from_core(&system),
        pending_read: Some(c.oracle),
        pending_genesis: c.protocol_genesis,
        collateral_def: None,
        pending_host_read: true,
        ext: ConfigExt::new(c.ext),
        clock_granularity_ms: c.clock_granularity_ms,
        pending_clock: None,
    };
    Response::set_state(state.encode())
}

/// `InitReads` from an engine actor: at the sender's accounting actor it is the config's
/// creation relay; at a config just created by `Init`, it is the admin proxy's continuation:
/// read the oracle and the host's parameters once each (ADR-065), create the accounting (ACCT seed,
/// a message that sends nothing), create the protocol definition (PROTOCOL seed; the genesis
/// scratch is consumed), and end with the `Proceed` sentinel.
pub fn on_init_reads(input: &ReceiveInput) -> Response {
    let from = engine_sender(input, EngineError::NotAdmin);
    let (e, k) = (engine(input), input.receiver);
    if k == accounting_actor(e, from) {
        return init_accounting(input);
    }
    let config = ConfigState::decode(input.pre_state.as_ref())
        .unwrap_or_else(|| fail(EngineError::WrongAccount("config")));
    expect_from(input, Actor::new(config.admin, e), EngineError::NotAdmin);
    if k != config_actor(e, config.admin, config.salt)
        || config.pending_read != Some(config.oracle)
        || !config.pending_host_read
    {
        fail(EngineError::WrongAccount("config"));
    }
    let accounting = SyncMessage::new(accounting_actor(e, k.account_id), &EngineMsg::InitReads)
        .with_pda_seeds([accounting_seed(k.account_id)]);
    let genesis = config.pending_genesis;
    let new_definition = TokenMsg::NewDefinition {
        minter: Some(k),
        initial_to: genesis.map(|g| g.to),
        initial_supply: genesis.map_or(0, |g| g.supply),
    };
    let definition = Actor::new(protocol_def(e, k.account_id), config.token);
    let create = SyncMessage::new(definition, &new_definition)
        .with_pda_seeds([protocol_def_seed(k.account_id)]);
    let (oracle, host) = (config.oracle, config.host);
    let consumed = ConfigState {
        pending_genesis: None,
        ..config
    };
    Response::set_state(consumed.encode())
        .send_sync(oracle, &OracleMsg::ReadState)
        .send_sync(host, &HostMsg::ReadState)
        .send(accounting)
        .send(create)
        .send_sync(k, &EngineMsg::Proceed)
}

/// At `accounting_actor(E, K)`, relayed by `K` with the ACCT seed: creates the accounting and
/// sends nothing.
fn init_accounting(input: &ReceiveInput) -> Response {
    if !input.pre_state.as_ref().is_empty() || !input.is_authorized() {
        fail(EngineError::WrongAccount("accounting"));
    }
    Response::set_state(AccountingState::new().encode())
}

/// `SetEngineParams` at the config, forwarded by the admin's proxy, in v0.2.4's order: admin,
/// `validate`, the reference-oracle slot (as at `Init`), the reference-price step. Then, by the
/// classification of the change against the config's current values (spec §3.8):
///
/// - it applies at once (it loosens nothing, or `loosen_delay_ms` is 0): write, clearing the
///   pending slot unless only the reference price moved, then [`engine_followups`] (no clock
///   read, so legacy keeps its message sequence);
/// - it queues: only the reference price is written now; the change waits in the slot, due at
///   the clock-checked claim `now_ms` plus the config's slack plus the delay
///   ([`pending::queue_at_config`]), and no assertion is sent.
pub fn on_set_engine_params(input: &ReceiveInput, message: &EngineMsg) -> Response {
    let EngineMsg::SetEngineParams {
        salt,
        params,
        ref_oracle,
        ext,
        now_ms,
    } = message
    else {
        panic!("engine: BadMessage")
    };
    let config = admin_config(input, *salt);
    let next = updated_config(input, &config, params, *ref_oracle, ext);
    let (old, new) = (
        config.engine_change(),
        EngineChange {
            params: (**params).clone(),
            ref_oracle: *ref_oracle,
            ext: **ext,
        },
    );
    let loosens = engine_change_loosens(&old, &new);
    let delay_ms = config.ext.engine.loosen_delay_ms;
    match decide(loosens, delay_ms, config.slack_ms, *now_ms) {
        Decision::Apply => {
            let kept = changes_nothing_but_the_ref_price(&old, &new);
            let next = with_slot(next, kept);
            let response = Response::set_state(next.encode());
            engine_followups(input, response, &config, &next)
        }
        Decision::Queue { eta_ms } => {
            let priced = ConfigState {
                protocol_token_ref_price: params.protocol_token_ref_price,
                ..config
            };
            let change = ConfigChange::Engine(Box::new(new));
            pending::queue_at_config(input, priced, change, *now_ms, eta_ms)
        }
    }
}

/// The config at the receiver, sent by its admin's proxy for `salt` (`WrongAccount("config")`,
/// `NotAdmin`).
pub(crate) fn admin_config(input: &ReceiveInput, salt: u64) -> ConfigState {
    let admin = expect_admin_proxy(input, salt);
    let config = ConfigState::decode(input.pre_state.as_ref())
        .unwrap_or_else(|| fail(EngineError::WrongAccount("config")));
    if config.admin != admin {
        fail(EngineError::NotAdmin);
    }
    config
}

/// `next` with its pending slot kept (`kept`) or emptied: a change at the config that applies at
/// once clears the slot unless it changes nothing the slot guards.
fn with_slot(next: ConfigState, kept: bool) -> ConfigState {
    if kept {
        next
    } else {
        pending::with_pending(next, None)
    }
}

/// What follows an engine change written over `before` as `after`: the cap check of the config's
/// recorded collateral type and, if the protocol token, the reference oracle, the system
/// parameters or `ext.ref_scale` change (R10-5), `AssertSystemIdle` at the accounting, so a cap
/// error is reported before the lock error, as in v0.2.4.
pub(crate) fn engine_followups(
    input: &ReceiveInput,
    response: Response,
    before: &ConfigState,
    after: &ConfigState,
) -> Response {
    let locked_fields_change = after.protocol_token != before.protocol_token
        || after.protocol_token_oracle != before.protocol_token_oracle
        || after.system != before.system
        || after.ext.engine.ref_scale != before.ext.engine.ref_scale;
    let capped = cap_check(input, response, after);
    if locked_fields_change {
        let accounting = accounting_actor(engine(input), input.receiver.account_id);
        capped.send_sync(accounting, &EngineMsg::AssertSystemIdle)
    } else {
        capped
    }
}

/// `SetSlack` at the config, forwarded by the admin's proxy: admin, bounds (`clock_in_range`).
/// Slack is not a locked field, so there is no cap check and no `AssertSystemIdle` (ADR-064).
/// A narrower (or unchanged) window applies at once: write, clearing the pending slot unless
/// nothing changed, then [`slack_followups`]. A wider one (spec §3.8)
/// queues as `ConfigChange::Slack`, due at the clock-checked claim `now_ms` plus the slack in
/// force (the current one, which the claim is checked against) plus the delay.
pub fn on_set_slack(input: &ReceiveInput, message: &EngineMsg) -> Response {
    let EngineMsg::SetSlack {
        salt,
        slack_ms,
        clock_granularity_ms,
        now_ms,
    } = message
    else {
        panic!("engine: BadMessage")
    };
    let config = admin_config(input, *salt);
    clock_in_range(*slack_ms, *clock_granularity_ms).unwrap_or_else(|err| fail(err));
    let (old, new) = (
        (config.slack_ms, config.clock_granularity_ms),
        (*slack_ms, *clock_granularity_ms),
    );
    let loosens = slack_change_loosens(old, new);
    let delay_ms = config.ext.engine.loosen_delay_ms;
    match decide(loosens, delay_ms, config.slack_ms, *now_ms) {
        Decision::Apply => {
            let next = with_slot(
                ConfigState {
                    slack_ms: *slack_ms,
                    clock_granularity_ms: *clock_granularity_ms,
                    ..config
                },
                old == new,
            );
            slack_followups(input, Response::set_state(next.encode()), &next)
        }
        Decision::Queue { eta_ms } => {
            let change = ConfigChange::Slack {
                slack_ms: *slack_ms,
                clock_granularity_ms: *clock_granularity_ms,
            };
            pending::queue_at_config(input, config, change, *now_ms, eta_ms)
        }
    }
}

/// What follows a slack change written as `after`: with a recorded collateral type, `SlackUpdate`
/// to the collateral actor, which keeps its own copy of the slack and the clock's read step in
/// step.
pub(crate) fn slack_followups(
    input: &ReceiveInput,
    response: Response,
    after: &ConfigState,
) -> Response {
    match after.collateral_def {
        Some(def) => to_collateral(
            input,
            response,
            def,
            &EngineMsg::SlackUpdate {
                slack_ms: after.slack_ms,
                clock_granularity_ms: after.clock_granularity_ms,
            },
        ),
        None => response,
    }
}

/// `SlackUpdate` at a collateral actor, from exactly its config: writes `ctx.slack_ms` and
/// `ctx.clock_granularity_ms`, sends nothing.
pub fn on_slack_update(input: &ReceiveInput, slack_ms: u64, clock_granularity_ms: u64) -> Response {
    let coll = assertions::slack_update(input).unwrap_or_else(|err| fail(err));
    let next = CollateralState {
        ctx: ObserveCtx {
            slack_ms,
            clock_granularity_ms,
            ..coll.ctx
        },
        ..coll
    };
    Response::set_state(next.encode())
}

/// `config` with the validated `params`, reference oracle and engine `ext` (v0.2.4 checks and
/// codes; an out-of-bound `ext` is `InvalidConfig`); the system level and the pending slot are
/// kept (the caller decides the slot).
pub(crate) fn updated_config(
    input: &ReceiveInput,
    config: &ConfigState,
    params: &EngineParamsArgs,
    ref_oracle: Option<Actor>,
    ext: &EngineExtArgs,
) -> ConfigState {
    let system = params.validate().unwrap_or_else(|err| fail(err));
    validate_engine_ext(ext).unwrap_or_else(|err| fail(err));
    let (e, k) = (engine(input), input.receiver.account_id);
    let ref_oracle = ref_oracle_slot(
        params.ref_oracle_enabled,
        ref_oracle,
        config.token,
        &[config.stablecoin_definition_id, protocol_def(e, k)],
    );
    check_ref_price_step(
        config.protocol_token_ref_price,
        params.protocol_token_ref_price,
    )
    .unwrap_or_else(|err| fail(err));
    ConfigState {
        protocol_token: protocol_token(e, k, params.protocol_token_enabled),
        protocol_token_ref_price: params.protocol_token_ref_price,
        protocol_token_oracle: ref_oracle,
        ref_oracle_max_age_ms: params.ref_oracle_max_age_ms,
        global_cap: params.global_cap,
        freeze_on_bad_debt: params.freeze_on_bad_debt,
        bad_debt_freeze_threshold: params.bad_debt_freeze_threshold,
        system: SystemParamsRec::from_core(&system),
        ext: ConfigExt {
            engine: *ext,
            ..config.ext.clone()
        },
        ..config.clone()
    }
}

/// Appends the cap check of the config's recorded collateral type (one per config, R-F3): a
/// seeded `Probe { Collateral }`, then the unseeded `AssertCapAtMost` with the new global cap
/// (R-8b). A config with no type yet has no cap to violate.
fn cap_check(input: &ReceiveInput, response: Response, config: &ConfigState) -> Response {
    let Some(def) = config.collateral_def else {
        return response;
    };
    let assert = EngineMsg::AssertCapAtMost {
        global_cap: config.global_cap,
    };
    to_collateral(input, response, def, &assert)
}

/// Appends `msg` for the config's collateral actor of type `def`: a seeded `Probe { Collateral }`,
/// then `msg` unseeded (R-8b).
pub(crate) fn to_collateral(
    input: &ReceiveInput,
    response: Response,
    def: AccountId,
    msg: &EngineMsg,
) -> Response {
    let k = input.receiver.account_id;
    let collateral = collateral_actor(engine(input), k, def);
    let probe = EngineMsg::Probe {
        kind: ProbeKind::Collateral,
    };
    response
        .send(SyncMessage::new(collateral, &probe).with_pda_seeds([collateral_seed(k, def)]))
        .send_sync(collateral, msg)
}

/// `AssertCapAtMost` at a collateral actor, from exactly its config (`assertions::cap_at_most`).
/// Writes and sends nothing.
pub fn on_assert_cap_at_most(input: &ReceiveInput, global_cap: u128) -> Response {
    assertions::cap_at_most(input, global_cap).unwrap_or_else(|err| fail(err));
    Response::keep_state()
}

/// `AssertSystemIdle` at an accounting actor, from exactly its config
/// (`assertions::system_idle`). Writes and sends nothing.
pub fn on_assert_system_idle(input: &ReceiveInput) -> Response {
    assertions::system_idle(input).unwrap_or_else(|err| fail(err));
    Response::keep_state()
}

/// `SetCollateral` at the config, forwarded by the admin's proxy: checks the admin and the
/// arguments (v0.2.4 codes), then relays `Configure` with the config's observe context to
/// `collateral_actor(E, K, def)` with the COLL seed (it creates the actor and sends nothing),
/// followed by the unseeded `Observe` (ruling R-8b).
pub fn on_set_collateral(
    input: &ReceiveInput,
    salt: u64,
    collateral_def: AccountId,
    args: &CollateralArgs,
    now_ms: u64,
    risk: &RiskArgs,
) -> Response {
    let admin = expect_admin_proxy(input, salt);
    let config = ConfigState::decode(input.pre_state.as_ref())
        .unwrap_or_else(|| fail(EngineError::WrongAccount("config")));
    if config.admin != admin {
        fail(EngineError::NotAdmin);
    }
    nonzero(collateral_def);
    not_the_protocol_def(input, collateral_def);
    // One collateral type per config (ruling R-F3): the first `SetCollateral` records it.
    if config
        .collateral_def
        .is_some_and(|recorded| recorded != collateral_def)
    {
        fail(EngineError::WrongAccount("collateral_def"));
    }
    args.validate(config.global_cap)
        .unwrap_or_else(|err| fail(err));
    validate_risk(risk, args).unwrap_or_else(|err| fail(err));
    let k = input.receiver.account_id;
    let configure = EngineMsg::Configure {
        collateral_def,
        args: args.clone(),
        ctx: ObserveCtx {
            host: config.host,
            oracle: config.oracle,
            clock: config.clock,
            slack_ms: config.slack_ms,
            clock_granularity_ms: config.clock_granularity_ms,
        },
        risk: Box::new(*risk),
        now_ms,
        loosen_delay_ms: config.ext.engine.loosen_delay_ms,
    };
    let collateral = collateral_actor(engine(input), k, collateral_def);
    let relay = SyncMessage::new(collateral, &configure)
        .with_pda_seeds([collateral_seed(k, collateral_def)]);
    let recorded = if config.collateral_def.is_none() {
        let next = ConfigState {
            collateral_def: Some(collateral_def),
            ..config
        };
        Response::set_state(next.encode())
    } else {
        Response::keep_state()
    };
    recorded
        .send(relay)
        .send_sync(collateral, &EngineMsg::Observe { now_ms })
}

/// `Configure` at `collateral_actor(E, K, def)`, relayed by `K` (which validated `args` against
/// its global cap) with the COLL seed: creates the type with the parameters; on an existing type,
/// by the classification of the change against its current values (spec §3.8):
///
/// - it applies at once (it loosens nothing, or the delay is 0): [`configured`], keeping the
///   reservation and the pause clock, and clearing the type's slot unless the values are exactly
///   the current ones;
/// - it queues: every parameter is kept, `ctx` is written, and the change waits in the slot, due
///   at the claim `now_ms` plus `ctx.slack_ms` plus the delay. `ctx` is the config's own observe
///   context, and the config's `Observe`, which follows either way, checks the claim against that
///   same slack.
///
/// Sends nothing.
pub fn on_configure(
    input: &ReceiveInput,
    collateral_def: AccountId,
    args: &CollateralArgs,
    ctx: ObserveCtx,
    risk: &RiskArgs,
    now_ms: u64,
    loosen_delay_ms: u64,
) -> Response {
    let config = engine_sender(input, EngineError::NotAdmin);
    if input.receiver != collateral_actor(engine(input), config, collateral_def)
        || !input.is_authorized()
    {
        fail(EngineError::WrongAccount("coll_config"));
    }
    let next = if input.pre_state.as_ref().is_empty() {
        let fresh = fresh_collateral(config, collateral_def, ctx);
        configured(fresh, args, risk, ctx)
    } else {
        let base = CollateralState::decode(input.pre_state.as_ref())
            .filter(|state| {
                state.config == config && state.collateral_definition_id == collateral_def
            })
            .unwrap_or_else(|| fail(EngineError::WrongAccount("coll_config")));
        let (old, new) = (
            base.collateral_change(),
            CollateralChange {
                args: args.clone(),
                risk: *risk,
            },
        );
        let loosens = collateral_change_loosens(&old, &new);
        match decide(loosens, loosen_delay_ms, ctx.slack_ms, now_ms) {
            Decision::Apply => {
                let written = configured(base, args, risk, ctx);
                if old == new {
                    written
                } else {
                    let ext = written.ext.with_pending_change(None);
                    CollateralState { ext, ..written }
                }
            }
            Decision::Queue { eta_ms } => {
                let pending = PendingCollateralChange {
                    change: Box::new(new),
                    eta_ms,
                };
                let ext = base.ext.with_pending_change(Some(pending));
                CollateralState { ctx, ext, ..base }
            }
        }
    };
    if next.pending.is_some() {
        fail(EngineError::WrongAccount("pending"));
    }
    Response::set_state(next.encode())
}

/// `base` with the parameters `args` and `risk` and the observe context `ctx` written (the one
/// mapping of a `SetCollateral` onto the state, used by `Configure` and by an applied pending
/// change); the reservation, the pause clock, the pause level, the ring and the ledger are kept.
/// `args` must already have been checked against the global cap; this only parses.
pub fn configured(
    base: CollateralState,
    args: &CollateralArgs,
    risk: &RiskArgs,
    ctx: ObserveCtx,
) -> CollateralState {
    let (params, feed) = args.validate(u128::MAX).unwrap_or_else(|err| fail(err));
    CollateralState {
        oracle_scale: args.oracle_scale,
        max_oracle_age_ms: feed.max_age_ms,
        max_conf_bps: feed.max_conf_bps,
        band_lo_bps: feed.band_lo_bps,
        band_hi_bps: feed.band_hi_bps,
        penalty_bps: params.penalty_bps,
        tip: params.tip,
        chip_bps: params.chip_bps,
        reward_cap: params.reward_cap,
        debt_floor: params.debt_floor,
        min_bid: params.min_bid,
        type_cap: args.type_cap,
        schedule: recs_from_schedule(&params.schedule),
        admin_paused: args.admin_paused,
        ctx,
        // Plan 9 ruling R9-6: a new `SetCollateral` keeps the pause level and the ring.
        ext: CollateralExt {
            risk: *risk,
            ..base.ext.clone()
        },
        ..base
    }
}

fn fresh_collateral(
    config: AccountId,
    collateral_def: AccountId,
    ctx: ObserveCtx,
) -> CollateralState {
    CollateralState {
        tag: TAG_COLL,
        config,
        collateral_definition_id: collateral_def,
        oracle_scale: 0,
        max_oracle_age_ms: 0,
        max_conf_bps: 0,
        band_lo_bps: 0,
        band_hi_bps: 0,
        penalty_bps: 0,
        tip: 0,
        chip_bps: 0,
        reward_cap: 0,
        debt_floor: 0,
        min_bid: 0,
        type_cap: 0,
        type_reserved: 0,
        schedule: Vec::new(),
        admin_paused: false,
        paused_since_ms: None,
        paused_total_ms: 0,
        last_seen_oracle_ts: None,
        ctx,
        pending: None,
        // No presets in the guest (ADR-082): the all-zero (TWAP off) parameters, written out.
        ext: CollateralExt::new(RiskArgs {
            twap_window_ms: 0,
            twap_min_spacing_ms: 0,
            twap_min_obs: 0,
            max_spot_twap_dev_bps: 0,
            stale_bid_max_age_ms: 0,
            sanity_lo_bps: 5_000,
            sanity_hi_bps: 20_000,
            feed_min_raw: 0,
            feed_max_raw: u128::MAX,
            grace_ms: 0,
            grace_min_gap_ms: 0,
            health_slope_bps: 0,
            health_floor_bps: 0,
            max_liquidation_debt: 0,
        }),
    }
}
