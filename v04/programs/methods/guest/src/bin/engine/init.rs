//! `Init` past the proxy (design note §4.2 row 0; v0.2.4 `admin.rs` `init_config`), split from
//! `admin`.
//!
//! - `Init` at the config `K = config_actor(E, admin, salt)`: accepted only from `(admin, E)`,
//!   with the receiver re-derived from that sender and the salt. It writes the config with its
//!   oracle and host reads pending and sends nothing.
//! - `InitReads`, the admin proxy's continuation at `K`: reads the oracle and the host once each
//!   (ADR-065, `host`), creates the accounting `accounting_actor(E, K)` (ACCT seed), then, from
//!   `genesis::sends`, the protocol token's definition `(protocol_def(E, K), T)` (mint authority
//!   `K`) and the config's two payment holdings, the buffer and the protocol sink, in that
//!   order, and ends with `Proceed` (R-8b exceptions: engine seeds on messages to the token
//!   program, whose descendants are token actors only).

use auction_engine_params::{EngineError, args::EngineParamsArgs};
use engine_core::{
    actors::{accounting_actor, accounting_seed, config_actor, protocol_def},
    check::{clock_in_range, expect_from, fail},
    ext::{ConfigExt, validate_engine_ext},
    host::HostKind,
    msg::{EngineMsg, ProtocolGenesis},
    state::{AccountingState, ConfigState, SystemParamsRec, TAG_CONFIG},
};
use lee_core::{
    account::{AccountId, Actor},
    program::{ReceiveInput, Response, SyncMessage},
};
use risk_core::EngineExtArgs;

use crate::{
    admin::{
        engine, engine_sender, expect_admin_proxy, nonzero, nonzero_actor, not_the_protocol_def,
        protocol_token, ref_oracle_slot,
    },
    genesis, host,
};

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
        host_kind,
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
        host_kind: *host_kind,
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
    host_kind: HostKind,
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
    genesis::check_token(input, c.token, c.host);
    nonzero(c.stable_def);
    nonzero_actor(c.oracle);
    nonzero_actor(c.clock);
    // On upstream's kind the clock must be the one the stablecoin itself reads.
    c.host_kind
        .check_clock(c.clock)
        .unwrap_or_else(|err| fail(err));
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
        host_kind: c.host_kind,
    };
    Response::set_state(state.encode())
}

/// `InitReads` from an engine actor: at the sender's accounting actor it is the config's
/// creation relay; at a config just created by `Init`, it is the admin proxy's continuation:
/// read the oracle and the host's parameters once each (ADR-065), create the accounting (ACCT seed,
/// a message that sends nothing), create the protocol definition, the buffer and the protocol
/// sink (`genesis::sends`; the genesis scratch is consumed), and end with the `Proceed` sentinel.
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
    let first = config.pending_genesis;
    let holding = (
        genesis::holder(first, config.admin),
        first.map_or(0, |g| g.supply),
    );
    let tokens = (config.token, config.stablecoin_definition_id);
    let (kind, oracle, host) = (config.host_kind, config.oracle, config.host);
    let consumed = ConfigState {
        pending_genesis: None,
        ..config
    };
    let response = Response::set_state(consumed.encode())
        .send(host::read_price(kind, oracle))
        .send(host::read_state(kind, host))
        .send(accounting);
    genesis::sends(input, response, tokens, holding).send_sync(k, &EngineMsg::Proceed)
}

/// At `accounting_actor(E, K)`, relayed by `K` with the ACCT seed: creates the accounting and
/// sends nothing.
fn init_accounting(input: &ReceiveInput) -> Response {
    if !input.pre_state.as_ref().is_empty() || !input.is_authorized() {
        fail(EngineError::WrongAccount("accounting"));
    }
    Response::set_state(AccountingState::new().encode())
}
