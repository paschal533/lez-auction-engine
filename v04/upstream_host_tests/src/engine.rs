//! The engine on the [`UpstreamWorld`]: `Init`, `SetCollateral`, `ObserveFeed`, `Liquidate`,
//! `Bid`, `ClaimLeftover`, `SettleEmpty` and `CheckSolvency`, each with the actors its
//! transaction must declare when the host is upstream's stablecoin.

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use engine_core::{
    actors::{
        auction_actor, buffer_holding, protocol_def, protocol_sink_holding, record_actor,
        vault_holding,
    },
    msg::EngineMsg,
    state::{AccountingState, AuctionState, CollateralState, ConfigState},
};
use harness::Key;
use lee::{AccountId, Actor};
use risk_core::{EngineExtArgs, RiskArgs};

use crate::{CLOCK_GRANULARITY_MS, SALT, SLACK_MS, Sent, UpstreamWorld};

impl UpstreamWorld {
    /// The engine parameters the world initialises with.
    #[must_use]
    pub fn engine_params() -> EngineParamsArgs {
        EngineParamsArgs::defaults_for_tests()
    }

    /// The collateral parameters the world configures: the test defaults, whose feed reads RAY.
    #[must_use]
    pub fn collateral_args() -> CollateralArgs {
        CollateralArgs::defaults_for_tests()
    }

    /// `Init` for salt [`SALT`] against the world's stablecoin: its engine actor as the host, its
    /// definition, the world's price actor and the world's host kind.
    #[must_use]
    pub fn init_msg(&self) -> EngineMsg {
        self.init_msg_with(Self::engine_params())
    }

    /// [`UpstreamWorld::init_msg`] with the engine parameters `params`.
    #[must_use]
    pub fn init_msg_with(&self, params: EngineParamsArgs) -> EngineMsg {
        EngineMsg::Init {
            salt: SALT,
            params: Box::new(params),
            host: self.stable.engine(),
            token: self.token,
            stable_def: self.stable.definition(),
            oracle: self.oracle,
            clock: self.chain.clock(),
            slack_ms: SLACK_MS,
            ref_oracle: None,
            protocol_genesis: None,
            ext: Box::new(EngineExtArgs::legacy()),
            clock_granularity_ms: CLOCK_GRANULARITY_MS,
            host_kind: self.host_kind,
        }
    }

    /// The admin's proxy `(admin, E)`.
    #[must_use]
    pub fn admin_proxy(&self) -> Actor {
        Actor::new(self.admin, self.engine)
    }

    /// The admin sends the `Init` `msg` at its proxy, declaring what `Init` reaches: the config,
    /// the oracle and the host the message names, the accounting, the protocol definition and
    /// its first holding (the admin's own token actor, which signs), the stablecoin definition,
    /// the buffer and the protocol sink.
    ///
    /// # Panics
    /// If `msg` is not an `Init`.
    pub fn send_init(&mut self, msg: &EngineMsg) -> Sent {
        let EngineMsg::Init {
            oracle,
            host,
            token,
            stable_def,
            ..
        } = msg
        else {
            panic!("not an Init: {msg:?}")
        };
        let (e, k) = (self.engine, self.config.account_id);
        let root = self.admin_proxy();
        let actors = [
            root,
            self.config,
            *oracle,
            *host,
            self.accounting,
            Actor::new(protocol_def(e, k), *token),
            Actor::new(self.admin, *token),
            Actor::new(*stable_def, *token),
            buffer_holding(e, *token, k),
            protocol_sink_holding(e, *token, k),
        ];
        let key = self.admin_key.clone();
        self.chain.send(root, &actors, &[&key], msg)
    }

    /// The admin's `Init` with [`UpstreamWorld::init_msg`].
    pub fn init(&mut self) -> Sent {
        let msg = self.init_msg();
        self.send_init(&msg)
    }

    /// The admin's `SetCollateral` of the world's collateral with `args` and `risk`, claiming
    /// the world's time: proxy, config, collateral actor, host, oracle, clock.
    pub fn set_collateral(&mut self, args: CollateralArgs, risk: RiskArgs) -> Sent {
        let msg = EngineMsg::SetCollateral {
            salt: SALT,
            collateral_def: self.collateral_def,
            args,
            now_ms: self.now_ms,
            risk: Box::new(risk),
        };
        let root = self.admin_proxy();
        let actors = [
            root,
            self.config,
            self.collateral,
            self.stable.engine(),
            self.oracle,
            self.chain.clock(),
        ];
        let key = self.admin_key.clone();
        self.chain.send(root, &actors, &[&key], &msg)
    }

    /// `AcceptHostOracle` for salt [`SALT`] naming `oracle`.
    #[must_use]
    pub fn accept_host_oracle_msg(oracle: Actor) -> EngineMsg {
        EngineMsg::AcceptHostOracle { salt: SALT, oracle }
    }

    /// What an `AcceptHostOracle` naming `oracle` reaches past the admin's proxy: the config,
    /// that oracle, the stablecoin and, once a collateral type is recorded, its actor.
    #[must_use]
    pub fn accept_host_oracle_actors(&self, oracle: Actor) -> Vec<Actor> {
        let mut actors = vec![
            self.admin_proxy(),
            self.config,
            oracle,
            self.stable.engine(),
        ];
        let recorded = self.config_state().and_then(|c| c.collateral_def);
        actors.extend(recorded.map(|_| self.collateral));
        actors
    }

    /// The admin's `AcceptHostOracle` naming `oracle`. The world keeps its own price actor; a
    /// test that goes on observing sets `self.oracle` itself.
    pub fn accept_host_oracle(&mut self, oracle: Actor) -> Sent {
        let (root, actors) = (self.admin_proxy(), self.accept_host_oracle_actors(oracle));
        let key = self.admin_key.clone();
        let msg = Self::accept_host_oracle_msg(oracle);
        self.chain.send(root, &actors, &[&key], &msg)
    }

    /// The permissionless `ObserveFeed` at the collateral actor, claiming the world's time.
    pub fn observe_feed(&mut self) -> Sent {
        let msg = EngineMsg::ObserveFeed {
            config: self.config.account_id,
            collateral_def: self.collateral_def,
            now_ms: self.now_ms,
        };
        let root = self.collateral;
        let actors = [root, self.stable.engine(), self.oracle, self.chain.clock()];
        self.chain.send(root, &actors, &[], &msg)
    }

    /// The auction `auction_actor(E, config, position, nonce)`.
    #[must_use]
    pub fn auction(&self, position: AccountId, nonce: u64) -> Actor {
        auction_actor(self.engine, self.config.account_id, position, nonce)
    }

    /// The auction's collateral vault.
    #[must_use]
    pub fn vault(&self, position: AccountId, nonce: u64) -> Actor {
        vault_holding(
            self.engine,
            self.token,
            self.auction(position, nonce).account_id,
        )
    }

    /// The config's stablecoin buffer.
    #[must_use]
    pub fn buffer(&self) -> Actor {
        buffer_holding(self.engine, self.token, self.config.account_id)
    }

    /// What a liquidation of `position` (the owner's account) as auction `nonce` reaches past
    /// the keeper's proxy, without the stablecoin's fee mint: collateral actor, host (the
    /// stablecoin's engine actor), oracle, clock, config, record, auction, the position's actor,
    /// its vault, the auction's vault, the collateral definition and the keeper's holding.
    #[must_use]
    pub fn liquidate_actors_without_mint(&self, position: AccountId, nonce: u64) -> Vec<Actor> {
        vec![
            self.collateral,
            self.stable.engine(),
            self.oracle,
            self.chain.clock(),
            self.config,
            record_actor(self.engine, self.config.account_id, position),
            self.auction(position, nonce),
            self.stable.at(position),
            self.at_token(self.stable.vault(position)),
            self.vault(position, nonce),
            self.at_token(self.collateral_def),
            self.at_token(self.keeper),
        ]
    }

    /// [`UpstreamWorld::liquidate_actors_without_mint`] and what the stablecoin's accrual mints
    /// through: its definition and its surplus holding.
    #[must_use]
    pub fn liquidate_actors(&self, position: AccountId, nonce: u64) -> Vec<Actor> {
        let mut actors = self.liquidate_actors_without_mint(position, nonce);
        actors.push(self.at_token(self.stable.definition()));
        actors.push(self.at_token(self.stable.surplus()));
        actors
    }

    /// The keeper's `Liquidate` of `position` as auction `nonce`, claiming `now_ms`.
    #[must_use]
    pub fn liquidate_msg(&self, position: AccountId, nonce: u64, now_ms: u64) -> EngineMsg {
        EngineMsg::Liquidate {
            config: self.config.account_id,
            collateral_def: self.collateral_def,
            position,
            nonce,
            now_ms,
        }
    }

    /// The keeper sends `msg` at its proxy, declaring the proxy and `past_proxy`.
    pub fn send_liquidate(&mut self, msg: &EngineMsg, past_proxy: &[Actor]) -> Sent {
        let root = Actor::new(self.keeper, self.engine);
        let mut actors = vec![root];
        actors.extend_from_slice(past_proxy);
        let key = self.keeper_key.clone();
        self.chain.send(root, &actors, &[&key], msg)
    }

    /// The keeper liquidates `position` as auction `nonce`, claiming the world's time.
    pub fn liquidate(&mut self, position: AccountId, nonce: u64) -> Sent {
        let msg = self.liquidate_msg(position, nonce, self.now_ms);
        let actors = self.liquidate_actors(position, nonce);
        self.send_liquidate(&msg, &actors)
    }

    /// `bidder` (whose own account is its coin holding) bids `(max_debt_in,
    /// min_collateral_out)` on auction `nonce` of `position`, the collateral paid to the holding
    /// `collateral_to`, claiming the world's time.
    pub fn bid(
        &mut self,
        bidder: &Key,
        collateral_to: AccountId,
        (position, nonce): (AccountId, u64),
        (max_debt_in, min_collateral_out): (u128, u128),
    ) -> Sent {
        let msg = EngineMsg::Bid {
            bidder: bidder.account(),
            collateral_to,
            config: self.config.account_id,
            collateral_def: self.collateral_def,
            position,
            nonce,
            max_debt_in,
            min_collateral_out,
            now_ms: self.now_ms,
        };
        let root = self.collateral;
        let actors = [
            root,
            self.stable.engine(),
            self.oracle,
            self.chain.clock(),
            self.auction(position, nonce),
            self.at_token(bidder.account()),
            self.at_token(collateral_to),
            self.at_token(self.stable.definition()),
            self.buffer(),
            self.vault(position, nonce),
            self.accounting,
            self.config,
        ];
        self.chain.send(root, &actors, &[bidder], &msg)
    }

    /// `claimant` claims the leftover of auction `nonce` of `position` at its proxy, paid to the
    /// holding `to`.
    pub fn claim(
        &mut self,
        claimant: &Key,
        position: AccountId,
        nonce: u64,
        to: AccountId,
    ) -> Sent {
        let msg = EngineMsg::ClaimLeftover {
            config: self.config.account_id,
            position,
            nonce,
            to,
        };
        let root = Actor::new(claimant.account(), self.engine);
        let actors = [
            root,
            self.auction(position, nonce),
            self.vault(position, nonce),
            self.at_token(to),
        ];
        self.chain.send(root, &actors, &[claimant], &msg)
    }

    /// Anyone settles the empty-lot auction `nonce` of `position`.
    pub fn settle_empty(&mut self, position: AccountId, nonce: u64) -> Sent {
        let msg = EngineMsg::SettleEmpty {
            config: self.config.account_id,
            position,
            nonce,
        };
        let root = self.config;
        let actors = [
            root,
            self.auction(position, nonce),
            self.accounting,
            self.collateral,
        ];
        self.chain.send(root, &actors, &[], &msg)
    }

    /// Anyone checks the config's solvency, claiming the world's time: config, accounting,
    /// buffer, the stablecoin definition, the clock and the host a freeze is sent to.
    pub fn check_solvency(&mut self) -> Sent {
        let msg = EngineMsg::CheckSolvency {
            config: self.config.account_id,
            now_ms: self.now_ms,
        };
        let root = self.config;
        let actors = [
            root,
            self.accounting,
            self.buffer(),
            self.at_token(self.stable.definition()),
            self.chain.clock(),
            self.stable.engine(),
        ];
        self.chain.send(root, &actors, &[], &msg)
    }

    // ── Reading engine state ─────────────────────────────────────────────────────

    /// The config's state, if `Init` created it.
    #[must_use]
    pub fn config_state(&self) -> Option<ConfigState> {
        ConfigState::decode(&self.chain.raw_state(self.config)?)
    }

    /// The collateral actor's state.
    ///
    /// # Panics
    /// If the collateral is not configured.
    #[must_use]
    pub fn collateral_state(&self) -> CollateralState {
        self.chain
            .raw_state(self.collateral)
            .and_then(|bytes| CollateralState::decode(&bytes))
            .expect("the collateral is configured")
    }

    /// The state of auction `nonce` of `position`, if it exists.
    #[must_use]
    pub fn auction_state(&self, position: AccountId, nonce: u64) -> Option<AuctionState> {
        AuctionState::decode(&self.chain.raw_state(self.auction(position, nonce))?)
    }

    /// The accounting's state.
    ///
    /// # Panics
    /// If the engine is not initialised.
    #[must_use]
    pub fn accounting_state(&self) -> AccountingState {
        self.chain
            .raw_state(self.accounting)
            .and_then(|bytes| AccountingState::decode(&bytes))
            .expect("the accounting exists")
    }
}
