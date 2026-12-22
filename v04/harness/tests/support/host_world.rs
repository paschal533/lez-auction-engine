//! The mock host's own test world (`mock_host.rs`, `mock_host_token.rs`): upstream's token, an
//! oracle and an initialised host, with a relay standing in for the engine. No engine is
//! deployed.
//!
//! The owner's own account is its collateral holding; its stablecoin goes to a second account
//! (`owner_stable`), since one account holds one token. `custody` is an initialised collateral
//! holding, as the engine's auction vault is by the time the host pays it.

#![expect(
    dead_code,
    reason = "shared by two test targets, each using a part of it"
)]

use borsh::BorshSerialize;
use harness::{Chain, Key};
use lee::{AccountId, Actor, error::LeeError};
use lee_core::program::TransactionEvent;
use mock_host_core::{
    HostMsg, Params, Position, TAG_POSITION, mint_authority_id, position_id, vault_id,
};
use oracle_core::OracleMsg;
use upstream_token_core::{Message, TokenHolding, TokenState};

pub const RAY: u128 = 1_000_000_000_000_000_000_000_000_000;
pub const MIN_CR_RAY: u128 = RAY * 3 / 2;
pub const OWNER_COLLATERAL: u128 = 1_000_000;
pub const COLLATERAL: u128 = 1_000;
pub const DEBT: u128 = 600;
/// The oracle price is collateral per coin: at 0.5, 600 debt is worth 300 collateral, against
/// 1_000 held (ratio 3.33): safe.
pub const SAFE_PRICE: u128 = RAY / 2;
/// At price 2, 600 debt is worth 1_200 collateral, against 1_000 held (ratio 0.83): unsafe.
pub const UNSAFE_PRICE: u128 = 2 * RAY;

/// The relay guests' root message: forward `message` to `to` as a sync message.
#[derive(BorshSerialize)]
pub struct Forward {
    to: Actor,
    message: Vec<u8>,
}

pub fn forward(to: Actor, msg: &impl BorshSerialize) -> Forward {
    Forward {
        to,
        message: borsh::to_vec(msg).expect("encodes"),
    }
}

pub struct World {
    pub chain: Chain,
    pub host: AccountId,
    pub token: AccountId,
    pub params_key: Key,
    pub params: Actor,
    pub owner_key: Key,
    pub owner: AccountId,
    pub proxy: Actor,
    /// The owner's own token actor: its collateral holding.
    pub owner_holding: Actor,
    /// The owner's stablecoin holding, a second account.
    pub owner_stable: Actor,
    pub collateral_def: Actor,
    pub stable_def: Actor,
    pub oracle: Actor,
    pub publisher: Actor,
    pub engine: Actor,
    pub custody: Actor,
    pub position: Actor,
    pub vault: Actor,
}

impl World {
    /// Token, oracle (price `SAFE_PRICE`), and an initialised host; the engine actor `(K, relay)`
    /// is bound only if `bind`. The owner holds `OWNER_COLLATERAL` and no position yet.
    pub fn new(bind: bool) -> Self {
        let mut chain = Chain::new(&[
            ("token", upstream_token_methods::TOKEN_ELF),
            ("oracle", methods::ORACLE_ELF),
            ("mock_host", methods::MOCK_HOST_ELF),
            ("relay", methods::RELAY_ELF),
            ("twin", methods::RELAY_TWIN_ELF),
        ]);
        let (token, host, relay) = (
            chain.program("token"),
            chain.program("mock_host"),
            chain.program("relay"),
        );
        let (params_key, params_account) = chain.key("params");
        let (owner_key, owner) = chain.key("owner");
        let (cdef_key, cdef_account) = chain.key("collateral-def");
        let (sdef_key, sdef_account) = chain.key("stable-def");
        let (sgen_key, stable_genesis) = chain.key("stable-genesis");
        let (oracle_key, oracle_account) = chain.key("oracle");
        let (_, publisher_account) = chain.key("publisher");
        let (_, k) = chain.key("engine-config");
        for account in [
            params_account,
            owner,
            publisher_account,
            k,
            cdef_account,
            sdef_account,
            stable_genesis,
        ] {
            chain.fund(account, 1);
        }
        let params = Actor::new(params_account, host);
        let at = |account| Actor::new(account, token);
        let (cdef, sdef) = (at(cdef_account), at(sdef_account));
        chain
            .send(
                cdef,
                &[cdef, at(owner)],
                &[&cdef_key, &owner_key],
                &Message::NewDefinition {
                    name: "collateral".to_owned(),
                    total_supply: OWNER_COLLATERAL,
                    mint_authority: None,
                    holding: owner,
                },
            )
            .expect("the collateral definition is created");
        chain
            .send(
                sdef,
                &[sdef, at(stable_genesis)],
                &[&sdef_key, &sgen_key],
                &Message::NewDefinition {
                    name: "stablecoin".to_owned(),
                    total_supply: 0,
                    mint_authority: Some(mint_authority_id(host, params_account)),
                    holding: stable_genesis,
                },
            )
            .expect("the stablecoin definition is created");
        let mut w = Self {
            host,
            token,
            params_key,
            params,
            owner,
            proxy: Actor::new(owner, host),
            owner_holding: at(owner),
            owner_stable: at(owner),
            collateral_def: cdef,
            stable_def: sdef,
            oracle: Actor::new(oracle_account, chain.program("oracle")),
            publisher: Actor::new(publisher_account, relay),
            engine: Actor::new(k, relay),
            custody: at(owner),
            position: Actor::new(position_id(host, owner), host),
            vault: at(vault_id(host, owner)),
            owner_key,
            chain,
        };
        w.owner_stable = w.new_holding("owner-stable", sdef);
        w.custody = w.new_holding("custody", cdef);

        let oracle = w.oracle;
        let init_oracle = OracleMsg::Init {
            publisher: w.publisher,
        };
        w.chain
            .send(oracle, &[oracle], &[&oracle_key], &init_oracle)
            .expect("the oracle is initialised");
        w.set_price(SAFE_PRICE);

        let init = HostMsg::Init {
            admin: params,
            token,
            stable_def: sdef_account,
            collateral_def: cdef_account,
            oracle,
            redemption_price_ray: RAY,
            min_cr_ray: MIN_CR_RAY,
        };
        w.chain
            .send(params, &[params], &[&w.params_key], &init)
            .expect("the host is initialised");
        if bind {
            let engine_actor = w.engine;
            w.bind(engine_actor).expect("the engine is bound");
        }
        w
    }

    /// A fresh signer `label` whose account is an empty holding of `definition`.
    pub fn new_holding(&mut self, label: &str, definition: Actor) -> Actor {
        let (key, account) = self.chain.key(label);
        self.chain.fund(account, 1);
        let holding = Actor::new(account, self.token);
        let init = Message::InitializeHolding {
            definition: definition.account_id,
        };
        self.chain
            .send(holding, &[holding, definition], &[&key], &init)
            .expect("the holding is initialised");
        holding
    }

    /// The token actor through which the params actor `params` mints the stablecoin.
    pub fn mint_authority(&self, params: Actor) -> Actor {
        Actor::new(mint_authority_id(self.host, params.account_id), self.token)
    }

    pub fn bind(&mut self, engine_actor: Actor) -> Result<Vec<TransactionEvent>, LeeError> {
        let params = self.params;
        let msg = HostMsg::SetLiquidationEngine { engine_actor };
        self.chain
            .send(params, &[params], &[&self.params_key], &msg)
    }

    pub fn set_price(&mut self, price_ray: u128) {
        let (oracle, publisher) = (self.oracle, self.publisher);
        let publish = OracleMsg::Publish {
            price_ray,
            timestamp_ms: 1,
            confidence: 0,
        };
        self.chain
            .send(
                publisher,
                &[publisher, oracle],
                &[],
                &forward(oracle, &publish),
            )
            .expect("the publisher publishes");
    }

    /// The owner's root message at its proxy, wrapping `message` for `P`.
    pub fn proxied(&self, message: HostMsg) -> HostMsg {
        HostMsg::Proxy {
            params: self.params.account_id,
            message: Box::new(message),
        }
    }

    /// The owner opens a position with `collateral`, signing (or not) at its proxy. The host
    /// initialises the vault (asking the collateral definition) and the owner's holding pays it.
    pub fn open(
        &mut self,
        owner: AccountId,
        collateral: u128,
        sign: bool,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let msg = self.proxied(HostMsg::OpenPosition { owner, collateral });
        let actors = [
            self.proxy,
            self.params,
            self.position,
            self.owner_holding,
            self.vault,
            self.collateral_def,
        ];
        let signers: &[&Key] = if sign { &[&self.owner_key] } else { &[] };
        let proxy = self.proxy;
        self.chain.send(proxy, &actors, signers, &msg)
    }

    pub fn generate_debt(
        &mut self,
        normalized_debt: u128,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        self.generate_debt_to(self.owner_stable, normalized_debt)
    }

    /// The owner generates `normalized_debt`, minted to the stablecoin holding `to`.
    pub fn generate_debt_to(
        &mut self,
        to: Actor,
        normalized_debt: u128,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let msg = self.proxied(HostMsg::GenerateDebt {
            normalized_debt,
            to: to.account_id,
        });
        let actors = [
            self.proxy,
            self.params,
            self.position,
            self.mint_authority(self.params),
            self.stable_def,
            to,
        ];
        let proxy = self.proxy;
        self.chain.send(proxy, &actors, &[&self.owner_key], &msg)
    }

    /// A position with `COLLATERAL` and `DEBT`.
    pub fn with_position(bind: bool) -> Self {
        let mut w = Self::new(bind);
        let owner = w.owner;
        w.open(owner, COLLATERAL, true).expect("the position opens");
        w.generate_debt(DEBT).expect("debt is generated");
        w
    }

    /// `from` (a relay actor) sends `LiquidatePosition` to `P` with itself as `reply_to`.
    pub fn liquidate(&mut self, from: Actor) -> Result<Vec<TransactionEvent>, LeeError> {
        self.liquidate_up_to(from, u128::MAX, 0)
    }

    /// As [`Self::liquidate`], seizing at most `max_debt` and leaving no remainder below
    /// `min_remainder`.
    pub fn liquidate_up_to(
        &mut self,
        from: Actor,
        max_debt: u128,
        min_remainder: u128,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let params = self.params;
        let msg = HostMsg::LiquidatePosition {
            position: self.position.account_id,
            custody: self.custody.account_id,
            reply_to: from,
            max_debt,
            min_remainder,
        };
        let actors = [
            from,
            params,
            self.oracle,
            self.position,
            self.vault,
            self.custody,
        ];
        self.chain.send(from, &actors, &[], &forward(params, &msg))
    }

    /// `from` (a relay actor) sends `EngineFreezeNewDebt` to `P`.
    pub fn freeze(&mut self, from: Actor) -> Result<Vec<TransactionEvent>, LeeError> {
        let params = self.params;
        let msg = HostMsg::EngineFreezeNewDebt;
        self.chain
            .send(from, &[from, params], &[], &forward(params, &msg))
    }

    /// The token state at `holding`, `None` while it is empty.
    pub fn holding_state(&self, holding: Actor) -> Option<TokenHolding> {
        let bytes = self.chain.raw_state(holding)?;
        match TokenState::decode(&bytes)? {
            TokenState::Holding(held) => Some(held),
            TokenState::Definition(_) => panic!("{holding:?} is a definition"),
        }
    }

    /// The balance of the holding `holding` of `definition`; zero while it holds nothing (or
    /// another token).
    pub fn balance(&self, holding: Actor, definition: Actor) -> u128 {
        self.holding_state(holding)
            .filter(|held| held.definition_id == definition.account_id)
            .map_or(0, |held| held.balance)
    }

    /// `definition`'s total supply.
    pub fn supply(&self, definition: Actor) -> u128 {
        let bytes = self.chain.raw_state(definition).expect("a definition");
        match TokenState::decode(&bytes) {
            Some(TokenState::Definition(state)) => state.total_supply,
            Some(TokenState::Holding(_)) | None => panic!("{definition:?} is no definition"),
        }
    }

    pub fn position_state(&self) -> Option<Position> {
        self.chain
            .raw_state(self.position)
            .map(|bytes| Position::decode(&bytes).expect("a position"))
    }

    pub fn params_state(&self) -> Params {
        let bytes = self.chain.raw_state(self.params).expect("params exist");
        Params::decode(&bytes).expect("params")
    }

    pub fn expected_position(&self, collateral: u128, normalized_debt: u128) -> Position {
        Position {
            tag: TAG_POSITION,
            params: self.params,
            owner: self.owner,
            collateral,
            normalized_debt,
            vault: self.vault.account_id,
        }
    }
}
