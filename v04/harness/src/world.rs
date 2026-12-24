//! The shared engine test world: token, oracle, mock CDP host and engine deployed on one
//! [`Chain`], with the engine's config, accounting and collateral actors for one admin and salt.
//!
//! [`World::bare`] stops before the engine is initialised; [`World::new`] also runs `Init` and
//! `SetCollateral` through the admin's signer proxy and binds the host to the config actor.

use std::collections::BTreeMap;

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use engine_core::{
    actors::{
        accounting_actor, auction_actor, buffer_holding, collateral_actor, config_actor,
        protocol_def, protocol_sink_holding, record_actor, vault_holding,
    },
    host::HostKind,
    msg::{EngineMsg, ProtocolGenesis},
    state::ConfigState,
};
use lee::{AccountId, Actor, error::LeeError};
use lee_core::program::TransactionEvent;
use mock_host_core::{HostMsg, Params, TAG_PARAMS, mint_authority_id, vault_id};
use oracle_core::OracleMsg;
use risk_core::{EngineExtArgs, RiskArgs};
use upstream_token_core::Message as TokenMessage;

use crate::{Chain, Key};

/// 1e27.
pub const RAY: u128 = 1_000_000_000_000_000_000_000_000_000;
/// The mock host's minimum collateral ratio, 200 %. At 200 % the standard scenario
/// `(500_000, 600_000)` is unsafe at both prices the tests use (0.9 and 0.5).
pub const MIN_CR_RAY: u128 = RAY * 2;
/// The factor of `debt / collateral` that `open_unsafe_position` publishes as the price: the
/// value it has always published, so the scenario's quotes keep their numbers.
pub const SCENARIO_PRICE_FACTOR_RAY: u128 = RAY * 3 / 4;
/// The oracle price the world starts at. The name is historical: the oracle number is collateral
/// per coin, and at 2 a position of `(1_000, 600)` is below the host's ratio.
pub const SAFE_PRICE_RAY: u128 = 2 * RAY;
/// The config salt of the world's admin.
pub const SALT: u64 = 1;
/// The config's clock slack, ms. In-process only: a 15 s-block sequencer needs >= 60 s (ADR-058;
/// the SDK example's `SLACK_MS` default).
pub const SLACK_MS: u64 = 6_000;
/// The config's clock read step, ms (ruling R13-2): 1, so every claim window is rc1's.
pub const CLOCK_GRANULARITY_MS: u64 = 1;
/// The collateral supply, all minted to the whale that funds position owners.
pub const WHALE_COLLATERAL: u128 = 1_000_000_000_000;

/// The relay guest's root message: forward `message` to `to` as a sync message.
#[derive(borsh::BorshSerialize)]
pub struct Forward {
    pub to: Actor,
    pub message: Vec<u8>,
}

impl Forward {
    pub fn new(to: Actor, msg: &impl borsh::BorshSerialize) -> Self {
        Self {
            to,
            message: borsh::to_vec(msg).expect("message encodes"),
        }
    }
}

/// A position opened by [`World::open_unsafe_position`].
#[derive(Clone)]
pub struct Owner {
    pub key: Key,
    pub account: AccountId,
    /// The host's position PDA.
    pub position: AccountId,
}

#[derive(Clone)]
pub struct World {
    pub chain: Chain,
    /// The engine program `E`.
    pub engine: AccountId,
    /// The token program `T`.
    pub token: AccountId,
    /// The oracle actor the host and the engine read.
    pub oracle: Actor,
    /// The mock host program `H`.
    pub host_prog: AccountId,
    /// The engine admin (a signer).
    pub admin: AccountId,
    pub admin_key: Key,
    /// `config_actor(E, admin, SALT)`.
    pub config: Actor,
    /// `collateral_actor(E, config, collateral_def)`.
    pub collateral: Actor,
    /// `accounting_actor(E, config)`.
    pub accounting: Actor,
    /// The stablecoin definition account (mint authority: the host's `mint_authority_id(H, params)`).
    pub stable_def: AccountId,
    /// The collateral definition account.
    pub collateral_def: AccountId,
    /// The host params actor `P = (params, H)`; its account signs host admin messages.
    pub params: Actor,
    pub params_key: Key,
    /// The oracle's publisher, a relay actor.
    pub publisher: Actor,
    /// Holds the collateral supply.
    pub whale: AccountId,
    pub whale_key: Key,
    /// Owners of the positions opened so far, in order.
    pub owners: Vec<Owner>,
    /// The keeper that liquidates (a signer; its reward goes to its own collateral holding).
    pub keeper: AccountId,
    pub keeper_key: Key,
    /// The chain time the world last set, ms.
    pub now_ms: u64,
    /// The protocol token's genesis supply of the world's config: recorded by
    /// [`World::send_engine`] when the config's `Init` applies, 0 before (and without a genesis).
    /// `invariants::check` asserts the definition's supply against it.
    pub protocol_genesis: u128,
    /// The definition each registered identity's own account holds (`holdings`).
    pub(crate) homes: BTreeMap<AccountId, AccountId>,
    /// The key of every derived holding account `ensure_holding` made (`holdings`).
    pub(crate) holding_keys: BTreeMap<AccountId, Key>,
}

impl World {
    /// Everything deployed and the host initialised; the engine is not initialised yet and the
    /// host is not bound.
    pub fn bare() -> Self {
        Self::bare_at(RAY)
    }

    /// [`World::bare`] with the host's redemption price `redemption_price_ray`.
    pub fn bare_at(redemption_price_ray: u128) -> Self {
        Self::bare_with(redemption_price_ray, |_| {})
    }

    /// [`World::bare_at`] with the host's `Params` edited by `edit` before the host is
    /// initialised, so the host can disagree with the engine's `Init` (ADR-065). `edit` must
    /// leave `admin` (the params actor itself) alone.
    pub(crate) fn bare_with(redemption_price_ray: u128, edit: impl FnOnce(&mut Params)) -> Self {
        let mut chain = Chain::new(&[
            ("token", upstream_token_methods::TOKEN_ELF),
            ("oracle", methods::ORACLE_ELF),
            ("mock_host", methods::MOCK_HOST_ELF),
            ("relay", methods::RELAY_ELF),
            ("engine", methods::ENGINE_ELF),
            ("grant_probe", methods::GRANT_PROBE_ELF),
            ("token_probe", methods::TOKEN_PROBE_ELF),
            ("impostor", methods::IMPOSTOR_ELF),
            ("price_probe", methods::PRICE_PROBE_ELF),
        ]);
        let (token, host_prog, engine) = (
            chain.program("token"),
            chain.program("mock_host"),
            chain.program("engine"),
        );
        let (admin_key, admin) = chain.key("admin");
        let (params_key, params_account) = chain.key("params");
        let (whale_key, whale) = chain.key("whale");
        let (cdef_key, collateral_def) = chain.key("collateral-def");
        let (sdef_key, stable_def) = chain.key("stable-def");
        let (oracle_key, oracle_account) = chain.key("oracle");
        let (sgen_key, stable_genesis) = chain.key("stable-genesis");
        let (_, publisher_account) = chain.key("publisher");
        let (keeper_key, keeper) = chain.key("keeper");
        for account in [
            admin,
            params_account,
            whale,
            publisher_account,
            keeper,
            collateral_def,
            stable_def,
            stable_genesis,
        ] {
            chain.fund(account, 1);
        }
        let config = config_actor(engine, admin, SALT);
        let params = Actor::new(params_account, host_prog);
        let mut w = Self {
            engine,
            token,
            oracle: Actor::new(oracle_account, chain.program("oracle")),
            host_prog,
            admin,
            admin_key,
            config,
            collateral: collateral_actor(engine, config.account_id, collateral_def),
            accounting: accounting_actor(engine, config.account_id),
            stable_def,
            collateral_def,
            params,
            params_key,
            publisher: Actor::new(publisher_account, chain.program("relay")),
            whale,
            whale_key,
            owners: Vec::new(),
            keeper,
            keeper_key,
            now_ms: 0,
            protocol_genesis: 0,
            homes: BTreeMap::new(),
            holding_keys: BTreeMap::new(),
            chain,
        };
        w.set_home(whale, collateral_def);
        w.set_home(keeper, collateral_def);

        // The whale's own account holds the whole collateral supply. The stablecoin starts at
        // zero in a holding nobody uses; only the host's mint authority mints it.
        let cdef = Actor::new(collateral_def, token);
        let new_collateral = TokenMessage::NewDefinition {
            name: "collateral".to_owned(),
            total_supply: WHALE_COLLATERAL,
            mint_authority: None,
            holding: whale,
        };
        let whale_holding = Actor::new(whale, token);
        let whale_signer = w.whale_key.clone();
        w.chain
            .send(
                cdef,
                &[cdef, whale_holding],
                &[&cdef_key, &whale_signer],
                &new_collateral,
            )
            .expect("the collateral definition is created");
        let sdef = Actor::new(stable_def, token);
        let new_stable = TokenMessage::NewDefinition {
            name: "stablecoin".to_owned(),
            total_supply: 0,
            mint_authority: Some(mint_authority_id(host_prog, params_account)),
            holding: stable_genesis,
        };
        w.chain
            .send(
                sdef,
                &[sdef, Actor::new(stable_genesis, token)],
                &[&sdef_key, &sgen_key],
                &new_stable,
            )
            .expect("the stablecoin definition is created");
        w.ensure_holding(keeper, collateral_def);

        let oracle = w.oracle;
        let init_oracle = OracleMsg::Init {
            publisher: w.publisher,
        };
        w.chain
            .send(oracle, &[oracle], &[&oracle_key], &init_oracle)
            .expect("the oracle is initialised");
        w.set_price(SAFE_PRICE_RAY);

        let mut host = Params {
            tag: TAG_PARAMS,
            admin: params,
            token,
            stable_def,
            collateral_def,
            oracle,
            redemption_price_ray,
            min_cr_ray: MIN_CR_RAY,
            engine_actor: None,
            pending: None,
            is_frozen: false,
        };
        edit(&mut host);
        let init_host = HostMsg::Init {
            admin: host.admin,
            token: host.token,
            stable_def: host.stable_def,
            collateral_def: host.collateral_def,
            oracle: host.oracle,
            redemption_price_ray: host.redemption_price_ray,
            min_cr_ray: host.min_cr_ray,
        };
        w.chain
            .send(params, &[params], &[&w.params_key], &init_host)
            .expect("the host is initialised");
        w
    }

    /// [`World::bare`], then the admin's `Init` and `SetCollateral` and the host bound to the
    /// config actor.
    pub fn new() -> Self {
        Self::new_with_host(|_| {})
    }

    /// [`World::new`] with the host's redemption price `redemption_price_ray`.
    pub fn new_at(redemption_price_ray: u128) -> Self {
        Self::new_with(
            redemption_price_ray,
            |_| {},
            Self::collateral_args(),
            RiskArgs::legacy(),
        )
    }

    /// [`World::new`] with the host's `Params` edited by `edit` before the host is initialised.
    /// Only an edit the engine's `Init` accepts leaves a world to return (ADR-065); for one it
    /// refuses use [`World::bare_with_host`].
    pub fn new_with_host(edit: impl FnOnce(&mut Params)) -> Self {
        Self::new_with(RAY, edit, Self::collateral_args(), RiskArgs::legacy())
    }

    /// The common constructor: [`World::bare_with`], then `Init`, `SetCollateral` with `args`
    /// and `risk`, and the host bound to the config actor.
    pub(crate) fn new_with(
        redemption_price_ray: u128,
        edit: impl FnOnce(&mut Params),
        args: CollateralArgs,
        risk: RiskArgs,
    ) -> Self {
        let mut w = Self::bare_with(redemption_price_ray, edit);
        let key = w.admin_key.clone();
        let init = w.init_msg();
        w.send_engine(w.admin, &[&key], &init)
            .expect("the engine is initialised");
        let set = w.set_collateral_msg_with(args, risk);
        w.send_engine(w.admin, &[&key], &set)
            .expect("the collateral is configured");
        w.bind_host().expect("the host binds the config actor");
        w
    }

    /// The engine parameters the world initialises with.
    pub fn engine_params() -> EngineParamsArgs {
        EngineParamsArgs::defaults_for_tests()
    }

    /// The collateral parameters the world configures.
    pub fn collateral_args() -> CollateralArgs {
        CollateralArgs::defaults_for_tests()
    }

    /// `Init` for salt [`SALT`] with [`World::engine_params`].
    pub fn init_msg(&self) -> EngineMsg {
        self.init_msg_with(Self::engine_params())
    }

    /// `Init` for salt [`SALT`] with `params`, no reference oracle and no protocol genesis.
    pub fn init_msg_with(&self, params: EngineParamsArgs) -> EngineMsg {
        self.init_msg_full(params, None, None)
    }

    /// `Init` for salt [`SALT`] with `params`, the reference oracle `ref_oracle` and the protocol
    /// token's genesis `genesis`; the legacy engine parameters.
    pub fn init_msg_full(
        &self,
        params: EngineParamsArgs,
        ref_oracle: Option<Actor>,
        genesis: Option<ProtocolGenesis>,
    ) -> EngineMsg {
        self.init_msg_ext(params, EngineExtArgs::legacy(), ref_oracle, genesis)
    }

    /// [`World::init_msg_full`] with the engine parameters `ext`.
    pub fn init_msg_ext(
        &self,
        params: EngineParamsArgs,
        ext: EngineExtArgs,
        ref_oracle: Option<Actor>,
        genesis: Option<ProtocolGenesis>,
    ) -> EngineMsg {
        EngineMsg::Init {
            salt: SALT,
            params: Box::new(params),
            host: self.params,
            token: self.token,
            stable_def: self.stable_def,
            oracle: self.oracle,
            clock: self.chain.clock(),
            slack_ms: SLACK_MS,
            ref_oracle,
            protocol_genesis: genesis,
            ext: Box::new(ext),
            clock_granularity_ms: CLOCK_GRANULARITY_MS,
            host_kind: HostKind::Mock,
        }
    }

    /// `SetEngineParams` for salt [`SALT`] with `params`, the reference oracle `ref_oracle` and
    /// the legacy engine parameters.
    pub fn set_engine_params_msg(
        &self,
        params: EngineParamsArgs,
        ref_oracle: Option<Actor>,
    ) -> EngineMsg {
        self.set_engine_params_msg_ext(params, EngineExtArgs::legacy(), ref_oracle)
    }

    /// [`World::set_engine_params_msg`] with the engine parameters `ext`, claiming the world's
    /// time ([`World::set_engine_params_msg_at`]).
    pub fn set_engine_params_msg_ext(
        &self,
        params: EngineParamsArgs,
        ext: EngineExtArgs,
        ref_oracle: Option<Actor>,
    ) -> EngineMsg {
        self.set_engine_params_msg_at(params, ext, ref_oracle, self.now_ms)
    }

    /// `SetSlack` for salt [`SALT`] with `slack_ms` and `clock_granularity_ms`, claiming the
    /// world's time (read only if the change queues).
    pub fn set_slack_msg(&self, slack_ms: u64, clock_granularity_ms: u64) -> EngineMsg {
        EngineMsg::SetSlack {
            salt: SALT,
            slack_ms,
            clock_granularity_ms,
            now_ms: self.now_ms,
        }
    }

    /// The protocol token's definition account of the world's config, `protocol_def(E, K)`.
    pub fn protocol_def(&self) -> AccountId {
        protocol_def(self.engine, self.config.account_id)
    }

    /// The permissionless root `ObserveFeed` of the world's collateral at the collateral actor,
    /// claiming `now_ms`: collateral actor, host params, oracle, clock; no signer.
    pub fn observe_feed(&mut self, now_ms: u64) -> Result<Vec<TransactionEvent>, LeeError> {
        let msg = EngineMsg::ObserveFeed {
            config: self.config.account_id,
            collateral_def: self.collateral_def,
            now_ms,
        };
        let root = self.collateral;
        let actors = [root, self.params, self.oracle, self.chain.clock()];
        self.chain.send(root, &actors, &[], &msg)
    }

    /// `SetCollateral` of the world's collateral definition for salt [`SALT`], claiming the
    /// world's current time, with the legacy (Tier 2 off) risk parameters.
    pub fn set_collateral_msg(&self, args: CollateralArgs) -> EngineMsg {
        self.set_collateral_msg_with(args, RiskArgs::legacy())
    }

    /// The actors a root engine message at the proxy `(proxy, E)` touches.
    ///
    /// # Panics
    /// For a message that is not sent through the proxy.
    pub fn proxy_actors(&self, proxy: AccountId, msg: &EngineMsg) -> Vec<Actor> {
        let at = Actor::new(proxy, self.engine);
        if let EngineMsg::Init {
            salt,
            oracle,
            host,
            token,
            stable_def,
            protocol_genesis,
            ..
        } = msg
        {
            let config = config_actor(self.engine, proxy, *salt);
            let accounting = accounting_actor(self.engine, config.account_id);
            // The protocol definition and the holding its first supply is written to (the
            // genesis recipient, or the admin itself: it must sign), then the stablecoin
            // definition the buffer's initialisation asks, the buffer and the protocol sink.
            let definition = protocol_def(self.engine, config.account_id);
            let first = Self::genesis_holder(proxy, *protocol_genesis);
            return vec![
                at,
                config,
                *oracle,
                *host,
                accounting,
                Actor::new(definition, *token),
                Actor::new(first, *token),
                Actor::new(*stable_def, *token),
                buffer_holding(self.engine, *token, config.account_id),
                protocol_sink_holding(self.engine, *token, config.account_id),
            ];
        }
        if let EngineMsg::SetEngineParams { salt, .. } = msg {
            // The accounting (`AssertSystemIdle`), the clock (a queued change's claim) and the
            // config's recorded collateral type (`AssertCapAtMost`), read from the config's state.
            let config = config_actor(self.engine, proxy, *salt);
            let accounting = accounting_actor(self.engine, config.account_id);
            let mut actors = vec![at, config, accounting, self.chain.clock()];
            let recorded = self
                .chain
                .raw_state(config)
                .and_then(|bytes| ConfigState::decode(&bytes))
                .and_then(|state| state.collateral_def);
            actors
                .extend(recorded.map(|def| collateral_actor(self.engine, config.account_id, def)));
            return actors;
        }
        if let EngineMsg::SetSlack { salt, .. } = msg {
            // The clock (a queued change's claim) and the config's recorded collateral type
            // (`SlackUpdate`), read from its state.
            let config = config_actor(self.engine, proxy, *salt);
            let mut actors = vec![at, config, self.chain.clock()];
            let recorded = self
                .chain
                .raw_state(config)
                .and_then(|bytes| ConfigState::decode(&bytes))
                .and_then(|state| state.collateral_def);
            actors
                .extend(recorded.map(|def| collateral_actor(self.engine, config.account_id, def)));
            return actors;
        }
        if let EngineMsg::SetCollateral {
            salt,
            collateral_def,
            ..
        }
        | EngineMsg::SetPauseLevel {
            salt,
            collateral_def,
            ..
        } = msg
        {
            let config = config_actor(self.engine, proxy, *salt);
            let collateral = collateral_actor(self.engine, config.account_id, *collateral_def);
            // The collateral actor observes (after `SetPauseLevel` too): host params, oracle,
            // clock.
            let clock = self.chain.clock();
            return vec![at, config, collateral, self.params, self.oracle, clock];
        }
        if let EngineMsg::Liquidate {
            position, nonce, ..
        } = msg
        {
            let mut actors = vec![at];
            actors.extend(self.liquidate_actors(*position, *nonce));
            return actors;
        }
        if let EngineMsg::ClaimLeftover {
            position,
            nonce,
            to,
            ..
        } = msg
        {
            let mut actors = vec![at];
            actors.extend(self.claim_actors(*position, *nonce, *to));
            return actors;
        }
        if let EngineMsg::AcceptHostOracle { salt, oracle } = msg {
            // The oracle it names and the host (both read as at `Init`), and the config's
            // recorded collateral type (`OracleUpdate`), read from its state.
            let config = config_actor(self.engine, proxy, *salt);
            let mut actors = vec![at, config, *oracle, self.params];
            let recorded = self
                .chain
                .raw_state(config)
                .and_then(|bytes| ConfigState::decode(&bytes))
                .and_then(|state| state.collateral_def);
            actors
                .extend(recorded.map(|def| collateral_actor(self.engine, config.account_id, def)));
            return actors;
        }
        if let Some(actors) = self.pending_proxy_actors(proxy, msg) {
            return actors;
        }
        panic!("not a proxied engine message: {msg:?}")
    }

    /// The account whose token actor receives the protocol token's first supply at an `Init`
    /// sent through `proxy`: the genesis recipient, or the admin itself.
    pub fn genesis_holder(proxy: AccountId, genesis: Option<ProtocolGenesis>) -> AccountId {
        genesis.map_or(proxy, |genesis| genesis.to)
    }

    /// Sends `msg` as the root message at the proxy `(proxy, E)`, signed by `signers`; an `Init`
    /// with a genesis is also signed by the genesis recipient when the world has its key, since
    /// the token only writes a first holding that authorises it. (A test of a recipient that
    /// does not sign sends the transaction itself.)
    pub fn send_engine(
        &mut self,
        proxy: AccountId,
        signers: &[&Key],
        msg: &EngineMsg,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let actors = self.proxy_actors(proxy, msg);
        let root = Actor::new(proxy, self.engine);
        let genesis_key = if let EngineMsg::Init {
            protocol_genesis, ..
        } = msg
        {
            let holder = Self::genesis_holder(proxy, *protocol_genesis);
            // Never the proxy's own key: whether the admin signed is the caller's to decide.
            self.signer_for(holder)
                .filter(|_| holder != proxy)
                .filter(|_| signers.iter().all(|key| key.account() != holder))
        } else {
            None
        };
        let signers: Vec<&Key> = signers.iter().copied().chain(&genesis_key).collect();
        let sent = self.chain.send(root, &actors, &signers, msg)?;
        if let EngineMsg::Init {
            salt,
            protocol_genesis,
            ..
        } = msg
            && config_actor(self.engine, proxy, *salt) == self.config
        {
            self.protocol_genesis = protocol_genesis.map_or(0, |genesis| genesis.supply);
        }
        Ok(sent)
    }

    /// Binds the host to the config actor `(config, E)`.
    pub fn bind_host(&mut self) -> Result<Vec<TransactionEvent>, LeeError> {
        let params = self.params;
        let bind = HostMsg::SetLiquidationEngine {
            engine_actor: self.config,
        };
        self.chain
            .send(params, &[params], &[&self.params_key], &bind)
    }

    /// Sets chain time to `ms`; later publications carry it as their timestamp.
    pub fn set_now_ms(&mut self, ms: u64) {
        self.now_ms = ms;
        self.chain.set_now_ms(ms);
    }

    /// The publisher publishes `price_ray` at the world's current time.
    pub fn set_price(&mut self, price_ray: u128) {
        self.set_price_with_confidence(price_ray, 0);
    }

    /// `position`'s liquidation record `record_actor(E, config, position)`.
    pub fn record(&self, position: AccountId) -> Actor {
        record_actor(self.engine, self.config.account_id, position)
    }

    /// The auction `auction_actor(E, config, position, nonce)`.
    pub fn auction(&self, position: AccountId, nonce: u64) -> Actor {
        auction_actor(self.engine, self.config.account_id, position, nonce)
    }

    /// The auction vault `(pda(E, ["VAULT", auction]), T)`: the collateral holding itself, which
    /// the engine initialises at `Liquidate` and debits under its seed.
    pub fn vault(&self, position: AccountId, nonce: u64) -> Actor {
        let auction = self.auction(position, nonce).account_id;
        vault_holding(self.engine, self.token, auction)
    }

    /// The host vault of `position`'s owner, `(vault_id(H, owner), T)`: the collateral holding
    /// itself, which the host initialises at `OpenPosition`.
    pub fn host_vault(&self, position: AccountId) -> Actor {
        let owner = self.owner_of(position).account;
        Actor::new(vault_id(self.host_prog, owner), self.token)
    }

    /// `account`'s holding of `definition`: the token actor of
    /// [`World::holding_account`]`(account, definition)`.
    pub fn holding(&self, account: AccountId, definition: AccountId) -> Actor {
        Actor::new(self.holding_account(account, definition), self.token)
    }

    /// `account`'s balance of `definition`; zero if its holding account holds nothing, or holds
    /// another definition.
    pub fn balance(&self, account: AccountId, definition: AccountId) -> u128 {
        self.token_holding(self.holding_account(account, definition))
            .filter(|held| held.definition_id == definition)
            .map_or(0, |held| held.balance)
    }

    /// `account`'s collateral balance.
    pub fn collateral_balance(&self, account: AccountId) -> u128 {
        self.balance(account, self.collateral_def)
    }

    /// The keeper's `Liquidate` of `position` with expected auction number `nonce`, claiming
    /// `now_ms`.
    pub fn liquidate_msg(&self, position: AccountId, nonce: u64, now_ms: u64) -> EngineMsg {
        EngineMsg::Liquidate {
            config: self.config.account_id,
            collateral_def: self.collateral_def,
            position,
            nonce,
            now_ms,
        }
    }

    /// Every actor a liquidation of `position` as auction `nonce` touches, except the proxy:
    /// collateral, host params, oracle, clock, config, record, auction, host position, the host
    /// vault, the auction vault, the collateral definition (the vault's initialisation asks it)
    /// and the keeper's collateral holding (its reward; the keeper's own account).
    pub fn liquidate_actors(&self, position: AccountId, nonce: u64) -> Vec<Actor> {
        let cdef = self.collateral_def;
        let (host_vault, vault) = (self.host_vault(position), self.vault(position, nonce));
        vec![
            self.collateral,
            self.params,
            self.oracle,
            self.chain.clock(),
            self.config,
            self.record(position),
            self.auction(position, nonce),
            Actor::new(position, self.host_prog),
            host_vault,
            vault,
            Actor::new(cdef, self.token),
            self.holding(self.keeper, cdef),
        ]
    }

    /// The keeper liquidates `position` as auction `nonce`, claiming the world's current time.
    pub fn liquidate(
        &mut self,
        position: AccountId,
        nonce: u64,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        self.liquidate_at(position, nonce, self.now_ms)
    }

    /// The keeper liquidates `position` as auction `nonce`, claiming `now_ms`. No evidence: the
    /// engine's own seed admits the fresh vault.
    pub fn liquidate_at(
        &mut self,
        position: AccountId,
        nonce: u64,
        now_ms: u64,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let msg = self.liquidate_msg(position, nonce, now_ms);
        let actors = self.proxy_actors(self.keeper, &msg);
        let root = Actor::new(self.keeper, self.engine);
        let key = self.keeper_key.clone();
        self.chain.send(root, &actors, &[&key], &msg)
    }
}

impl Default for World {
    fn default() -> Self {
        Self::new()
    }
}
