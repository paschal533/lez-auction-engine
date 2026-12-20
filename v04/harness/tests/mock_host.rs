//! The mock CDP host: owner actions through the proxy, the engine binding, the
//! `LiquidatePosition` hook (whole-actor check, oracle read, sweep to custody, then `Seized`) and
//! the engine's `EngineFreezeNewDebt`.

use borsh::BorshSerialize;
use harness::Key;
use harness::{Chain, expect_revert};
use lee::{AccountId, Actor, error::LeeError};
use lee_core::program::TransactionEvent;
use mock_host_core::{HostMsg, Params, Position, Seized, TAG_POSITION, position_id, vault_id};
use oracle_core::OracleMsg;
use token_core::{Definition, Holding, TokenMsg, holding_actor};

const RAY: u128 = 1_000_000_000_000_000_000_000_000_000;
const MIN_CR_RAY: u128 = RAY * 3 / 2;
const OWNER_COLLATERAL: u128 = 1_000_000;
const COLLATERAL: u128 = 1_000;
const DEBT: u128 = 600;
/// The oracle price is collateral per coin: at 0.5, 600 debt is worth 300 collateral, against
/// 1_000 held (ratio 3.33): safe.
const SAFE_PRICE: u128 = RAY / 2;
/// At price 2, 600 debt is worth 1_200 collateral, against 1_000 held (ratio 0.83): unsafe.
const UNSAFE_PRICE: u128 = 2 * RAY;

/// The relay guests' root message: forward `message` to `to` as a sync message.
#[derive(BorshSerialize)]
struct Forward {
    to: Actor,
    message: Vec<u8>,
}

fn forward(to: Actor, msg: &impl BorshSerialize) -> Forward {
    Forward {
        to,
        message: borsh::to_vec(msg).expect("encodes"),
    }
}

struct World {
    chain: Chain,
    host: AccountId,
    params_key: Key,
    params: Actor,
    owner_key: Key,
    owner: AccountId,
    proxy: Actor,
    owner_holding: Actor,
    collateral_def: Actor,
    stable_def: Actor,
    oracle: Actor,
    publisher: Actor,
    engine: Actor,
    custody: Actor,
    position: Actor,
    vault: Actor,
}

impl World {
    /// Token, oracle (price `SAFE_PRICE`), and an initialised host; the engine actor `(K, relay)`
    /// is bound only if `bind`. The owner holds `OWNER_COLLATERAL` and no position yet.
    fn new(bind: bool) -> Self {
        let mut chain = Chain::new(&[
            ("token", methods::TOKEN_ELF),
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
        let (oracle_key, oracle_account) = chain.key("oracle");
        let (_, publisher_account) = chain.key("publisher");
        let (_, k) = chain.key("engine-config");
        let (_, custody_account) = chain.key("custody");
        for account in [params_account, owner, publisher_account, k, custody_account] {
            chain.fund(account, 1);
        }
        let params = Actor::new(params_account, host);
        let mut w = Self {
            host,
            params_key,
            params,
            owner,
            proxy: Actor::new(owner, host),
            owner_holding: Actor::new(owner, token),
            collateral_def: Actor::new(cdef_account, token),
            stable_def: Actor::new(sdef_account, token),
            oracle: Actor::new(oracle_account, chain.program("oracle")),
            publisher: Actor::new(publisher_account, relay),
            engine: Actor::new(k, relay),
            custody: Actor::new(custody_account, token),
            position: Actor::new(position_id(host, owner), host),
            vault: Actor::new(vault_id(host, owner), token),
            owner_key,
            chain,
        };

        let (cdef, sdef) = (w.collateral_def, w.stable_def);
        let owner_collateral = w.holding(w.owner_holding, cdef);
        let collateral_def = TokenMsg::NewDefinition {
            minter: None,
            initial_to: Some(owner),
            initial_supply: OWNER_COLLATERAL,
        };
        w.chain
            .send(
                cdef,
                &[cdef, owner_collateral],
                &[&cdef_key],
                &collateral_def,
            )
            .expect("the collateral definition is created");
        let stable_def = TokenMsg::NewDefinition {
            minter: Some(params),
            initial_to: None,
            initial_supply: 0,
        };
        w.chain
            .send(sdef, &[sdef], &[&sdef_key], &stable_def)
            .expect("the stablecoin definition is created");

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

    fn bind(&mut self, engine_actor: Actor) -> Result<Vec<TransactionEvent>, LeeError> {
        let params = self.params;
        let msg = HostMsg::SetLiquidationEngine { engine_actor };
        self.chain
            .send(params, &[params], &[&self.params_key], &msg)
    }

    fn set_price(&mut self, price_ray: u128) {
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
    fn proxied(&self, message: HostMsg) -> HostMsg {
        HostMsg::Proxy {
            params: self.params.account_id,
            message: Box::new(message),
        }
    }

    /// The owner opens a position with `collateral`, signing (or not) at its proxy. The fresh
    /// vault collateral holding is a token PDA its `Credit` grants (ADR-062): no evidence.
    fn open(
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
            self.holding(self.owner_holding, self.collateral_def),
            self.holding(self.vault, self.collateral_def),
        ];
        let signers: &[&Key] = if sign { &[&self.owner_key] } else { &[] };
        let proxy = self.proxy;
        self.chain.send(proxy, &actors, signers, &msg)
    }

    fn generate_debt(&mut self, normalized_debt: u128) -> Result<Vec<TransactionEvent>, LeeError> {
        self.generate_debt_to(self.owner_holding, normalized_debt)
    }

    /// The owner generates `normalized_debt`, minted to the token actor `to`.
    fn generate_debt_to(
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
            self.stable_def,
            self.holding(to, self.stable_def),
        ];
        let proxy = self.proxy;
        self.chain.send(proxy, &actors, &[&self.owner_key], &msg)
    }

    /// A position with `COLLATERAL` and `DEBT`.
    fn with_position(bind: bool) -> Self {
        let mut w = Self::new(bind);
        let owner = w.owner;
        w.open(owner, COLLATERAL, true).expect("the position opens");
        w.generate_debt(DEBT).expect("debt is generated");
        w
    }

    /// `from` (a relay actor) sends `LiquidatePosition` to `P` with itself as `reply_to`.
    fn liquidate(&mut self, from: Actor) -> Result<Vec<TransactionEvent>, LeeError> {
        self.liquidate_up_to(from, u128::MAX, 0)
    }

    /// As [`Self::liquidate`], seizing at most `max_debt` and leaving no remainder below
    /// `min_remainder`.
    fn liquidate_up_to(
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
            self.holding(self.vault, self.collateral_def),
            self.holding(self.custody, self.collateral_def),
        ];
        self.chain.send(from, &actors, &[], &forward(params, &msg))
    }

    /// `from` (a relay actor) sends `EngineFreezeNewDebt` to `P`.
    fn freeze(&mut self, from: Actor) -> Result<Vec<TransactionEvent>, LeeError> {
        let params = self.params;
        let msg = HostMsg::EngineFreezeNewDebt;
        self.chain
            .send(from, &[from, params], &[], &forward(params, &msg))
    }

    /// The holding of the token actor `owner` for the definition actor `definition` (ADR-062).
    fn holding(&self, owner: Actor, definition: Actor) -> Actor {
        holding_actor(
            owner.program_account_id,
            owner.account_id,
            definition.account_id,
        )
    }

    /// The balance of the token actor `owner` of `definition`; zero while it has no holding.
    fn balance(&self, owner: Actor, definition: Actor) -> u128 {
        self.chain
            .state::<Holding>(self.holding(owner, definition))
            .map_or(0, |h| h.balance)
    }

    fn position_state(&self) -> Option<Position> {
        self.chain
            .raw_state(self.position)
            .map(|bytes| Position::decode(&bytes).expect("a position"))
    }

    fn params_state(&self) -> Params {
        let bytes = self.chain.raw_state(self.params).expect("params exist");
        Params::decode(&bytes).expect("params")
    }

    fn expected_position(&self, collateral: u128, normalized_debt: u128) -> Position {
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

#[test]
fn open_position_and_generate_debt_mint_stablecoin() {
    let mut w = World::new(true);
    let (owner, cdef, sdef) = (w.owner, w.collateral_def, w.stable_def);

    // Unsigned at the proxy, or naming another owner, is refused.
    expect_revert(w.open(owner, COLLATERAL, false), "host: Unauthorized");
    let (_, stranger) = w.chain.key("stranger");
    expect_revert(w.open(stranger, COLLATERAL, true), "host: OwnerMismatch");
    assert_eq!(w.position_state(), None);

    w.open(owner, COLLATERAL, true).expect("the position opens");
    assert_eq!(w.position_state(), Some(w.expected_position(COLLATERAL, 0)));
    assert_eq!(w.balance(w.vault, cdef), COLLATERAL);
    assert_eq!(
        w.balance(w.owner_holding, cdef),
        OWNER_COLLATERAL - COLLATERAL
    );

    // One position per owner.
    expect_revert(w.open(owner, COLLATERAL, true), "host: PositionExists");

    w.generate_debt(DEBT).expect("debt is generated");
    assert_eq!(
        w.position_state(),
        Some(w.expected_position(COLLATERAL, DEBT))
    );
    assert_eq!(w.balance(w.owner_holding, sdef), DEBT);
    let supply = w
        .chain
        .state::<Definition>(sdef)
        .expect("stable definition")
        .supply;
    assert_eq!(supply, DEBT);
}

/// The debt is the owner's; the stablecoin goes to the account `GenerateDebt` names.
#[test]
fn generate_debt_mints_to_the_named_account() {
    let mut w = World::new(true);
    let (owner, sdef) = (w.owner, w.stable_def);
    let (_, payee) = w.chain.key("payee");
    let payee = Actor::new(payee, sdef.program_account_id);
    w.open(owner, COLLATERAL, true).expect("the position opens");

    w.generate_debt_to(payee, DEBT).expect("debt is generated");

    assert_eq!(
        w.position_state(),
        Some(w.expected_position(COLLATERAL, DEBT))
    );
    assert_eq!(w.balance(payee, sdef), DEBT);
    assert_eq!(w.balance(w.owner_holding, sdef), 0);
}

#[test]
fn liquidate_refused_before_binding_and_from_any_other_actor() {
    let mut w = World::with_position(false);
    w.set_price(UNSAFE_PRICE);
    let engine = w.engine;
    let before = w.position_state();

    expect_revert(w.liquidate(engine), "host: NotEngine");

    w.bind(engine).expect("the engine is bound");
    // A rogue config of the same (engine) program, and an attacker program at the config account.
    let (_, rogue_account) = w.chain.key("rogue-config");
    w.chain.fund(rogue_account, 1);
    let rogue = Actor::new(rogue_account, w.chain.program("relay"));
    let attacker = Actor::new(engine.account_id, w.chain.program("twin"));
    expect_revert(w.liquidate(rogue), "host: NotEngine");
    expect_revert(w.liquidate(attacker), "host: NotEngine");

    // A root LiquidatePosition at P has no sender at all.
    let params = w.params;
    let root = HostMsg::LiquidatePosition {
        position: w.position.account_id,
        custody: w.custody.account_id,
        reply_to: engine,
        max_debt: u128::MAX,
        min_remainder: 0,
    };
    expect_revert(
        w.chain.send(params, &[params], &[], &root),
        "host: NotEngine",
    );

    // Rebinding is admin-only and root-only.
    let rebind = HostMsg::SetLiquidationEngine {
        engine_actor: attacker,
    };
    expect_revert(
        w.chain.send(params, &[params], &[], &rebind),
        "host: Unauthorized",
    );

    assert_eq!(w.position_state(), before);
    assert_eq!(w.balance(w.vault, w.collateral_def), COLLATERAL);
    assert_eq!(w.params_state().engine_actor, Some(engine));
}

#[test]
fn liquidate_refused_while_safe() {
    let mut w = World::with_position(true);
    let engine = w.engine;
    expect_revert(w.liquidate(engine), "host: PositionSafe");
    assert_eq!(
        w.position_state(),
        Some(w.expected_position(COLLATERAL, DEBT))
    );
    assert_eq!(w.balance(w.vault, w.collateral_def), COLLATERAL);
    assert_eq!(w.balance(w.custody, w.collateral_def), 0);
    assert_eq!(w.params_state().pending, None);
    assert_eq!(w.chain.raw_state(engine), None, "no report was sent");
}

/// The oracle number is collateral per coin, the engine's convention: `(500_000, 600_000)` at
/// 0.5 has a collateral ratio of 1.67, above the host's 150 %, so it is not seized.
#[test]
fn a_position_safe_at_collateral_per_coin_is_not_seized() {
    let mut w = World::new(true);
    let owner = w.owner;
    w.open(owner, 500_000, true).expect("the position opens");
    w.generate_debt(600_000).expect("debt is generated");
    w.set_price(RAY / 2);
    let (engine, before) = (w.engine, w.position_state());
    expect_revert(w.liquidate(engine), "host: PositionSafe");
    assert_eq!(w.position_state(), before);
    assert_eq!(
        w.position_state(),
        Some(w.expected_position(500_000, 600_000))
    );
    assert_eq!(w.balance(w.vault, w.collateral_def), 500_000);
    assert_eq!(w.balance(w.custody, w.collateral_def), 0);
    assert_eq!(w.chain.raw_state(engine), None, "no report was sent");
}

/// The bound engine (a relay sink that stores what it receives) liquidates an unsafe position:
/// custody holds the whole vault, the position is zeroed and the stored report is the `Seized`
/// of the position. This checks content and final balances only; the Transfer-before-`Seized`
/// order is pinned by `liquidate_opens_an_auction_and_pays_the_keeper` (liquidate.rs), whose
/// keeper reward is paid from the auction vault inside the `Seized` subtree (ADR-060).
#[test]
fn liquidate_sweeps_to_custody_then_reports_seized() {
    let mut w = World::with_position(true);
    w.set_price(UNSAFE_PRICE);
    let engine = w.engine;
    w.liquidate(engine).expect("the position is liquidated");

    assert_eq!(w.balance(w.custody, w.collateral_def), COLLATERAL);
    assert_eq!(w.balance(w.vault, w.collateral_def), 0);
    assert_eq!(w.position_state(), Some(w.expected_position(0, 0)));
    assert_eq!(w.params_state().pending, None);

    let report = w.chain.raw_state(engine).expect("the engine got a report");
    assert_eq!(report.first(), Some(&mock_host_core::SEIZED_INDEX));
    assert_eq!(
        Seized::decode(&report),
        Some(Seized {
            position: w.position.account_id,
            owner: w.owner,
            collateral: COLLATERAL,
            normalized_debt: DEBT,
            nominal_debt: DEBT,
        })
    );

    // The position is empty now; a second liquidation finds nothing unsafe.
    expect_revert(w.liquidate(engine), "host: PositionSafe");
}

/// A seizure limited by `max_debt` takes the proportional part of the collateral (rounded down)
/// and that much debt; the rest stays in the position and the vault, and `Seized` reports the part.
#[test]
fn a_partial_seizure_leaves_the_rest_of_the_position() {
    let mut w = World::new(true);
    let owner = w.owner;
    w.open(owner, 1_000_000, true).expect("the position opens");
    w.generate_debt(600_000).expect("debt is generated");
    w.set_price(UNSAFE_PRICE); // ratio 0.83 against the 150 % minimum
    let engine = w.engine;
    w.liquidate_up_to(engine, 200_000, 50_000)
        .expect("the position is partly liquidated");

    assert_eq!(w.balance(w.custody, w.collateral_def), 333_333);
    assert_eq!(w.balance(w.vault, w.collateral_def), 666_667);
    assert_eq!(
        w.position_state(),
        Some(w.expected_position(666_667, 400_000))
    );
    assert_eq!(w.params_state().pending, None);
    let report = w.chain.raw_state(engine).expect("the engine got a report");
    assert_eq!(
        Seized::decode(&report),
        Some(Seized {
            position: w.position.account_id,
            owner: w.owner,
            collateral: 333_333,
            normalized_debt: 200_000,
            nominal_debt: 200_000,
        })
    );
}

/// A zero `max_debt` would seize nothing; the host refuses it before reading the oracle.
#[test]
fn a_zero_max_debt_is_refused() {
    let mut w = World::with_position(true);
    w.set_price(UNSAFE_PRICE);
    let engine = w.engine;
    expect_revert(w.liquidate_up_to(engine, 0, 0), "host: BadMaxDebt");
    assert_eq!(
        w.position_state(),
        Some(w.expected_position(COLLATERAL, DEBT))
    );
    assert_eq!(w.balance(w.vault, w.collateral_def), COLLATERAL);
    assert_eq!(w.params_state().pending, None);
    assert_eq!(w.chain.raw_state(engine), None, "no report was sent");
}

/// An attacker's own params actor `P'` under the same host program: its own oracle (with its own
/// publisher) and its own relay bound as `P'`'s engine.
struct RogueParams {
    params: Actor,
    oracle: Actor,
    engine: Actor,
}

impl RogueParams {
    /// Inits `P'` with the victim world's token and definitions, the attacker's oracle publishing
    /// `price_ray`, and binds the attacker's relay as `P'`'s engine.
    fn new(w: &mut World, price_ray: u128) -> Self {
        let (params_key, params_account) = w.chain.key("rogue-params");
        let (oracle_key, oracle_account) = w.chain.key("rogue-oracle");
        let (_, publisher_account) = w.chain.key("rogue-publisher");
        let (_, engine_account) = w.chain.key("rogue-engine");
        for account in [params_account, publisher_account, engine_account] {
            w.chain.fund(account, 1);
        }
        let relay = w.chain.program("relay");
        let params = Actor::new(params_account, w.host);
        let oracle = Actor::new(oracle_account, w.chain.program("oracle"));
        let publisher = Actor::new(publisher_account, relay);
        let engine = Actor::new(engine_account, relay);

        w.chain
            .send(
                oracle,
                &[oracle],
                &[&oracle_key],
                &OracleMsg::Init { publisher },
            )
            .expect("the rogue oracle is initialised");
        let publish = OracleMsg::Publish {
            price_ray,
            timestamp_ms: 1,
            confidence: 0,
        };
        w.chain
            .send(
                publisher,
                &[publisher, oracle],
                &[],
                &forward(oracle, &publish),
            )
            .expect("the rogue publisher publishes");

        let token = w.owner_holding.program_account_id;
        let init = HostMsg::Init {
            admin: params,
            token,
            stable_def: w.stable_def.account_id,
            collateral_def: w.collateral_def.account_id,
            oracle,
            redemption_price_ray: RAY,
            min_cr_ray: MIN_CR_RAY,
        };
        w.chain
            .send(params, &[params], &[&params_key], &init)
            .expect("the rogue params actor is initialised");
        let bind = HostMsg::SetLiquidationEngine {
            engine_actor: engine,
        };
        w.chain
            .send(params, &[params], &[&params_key], &bind)
            .expect("the rogue engine is bound to P'");
        Self {
            params,
            oracle,
            engine,
        }
    }
}

/// A position obeys only the `P` that created it: a `Seize` that a foreign params actor `P'` of
/// the same host program sends (after its own bound engine asked and its own oracle called the
/// position unsafe) fails `host: NotItsParams`, and the victim's position and vault are untouched.
#[test]
fn seize_from_another_params_actor_reverts() {
    let mut w = World::with_position(true);
    // Safe under P's oracle; P' reads its own oracle, which calls it unsafe.
    let rogue = RogueParams::new(&mut w, UNSAFE_PRICE);
    let msg = HostMsg::LiquidatePosition {
        position: w.position.account_id,
        custody: w.custody.account_id,
        reply_to: rogue.engine,
        max_debt: u128::MAX,
        min_remainder: 0,
    };
    let actors = [
        rogue.engine,
        rogue.params,
        rogue.oracle,
        w.position,
        w.vault,
        w.custody,
    ];
    expect_revert(
        w.chain
            .send(rogue.engine, &actors, &[], &forward(rogue.params, &msg)),
        "host: NotItsParams",
    );

    assert_eq!(
        w.position_state(),
        Some(w.expected_position(COLLATERAL, DEBT))
    );
    assert_eq!(w.balance(w.vault, w.collateral_def), COLLATERAL);
    assert_eq!(w.balance(w.custody, w.collateral_def), 0);
    assert_eq!(w.chain.raw_state(rogue.engine), None, "no report was sent");
}

/// The same guard on `AddDebt`: an owner action routed through a foreign `P'` (here the victim
/// signs a `GenerateDebt` naming `P'`) reaches the victim's position from `P'` and fails
/// `host: NotItsParams`; no debt is added and nothing is minted.
#[test]
fn add_debt_from_another_params_actor_reverts() {
    let mut w = World::with_position(true);
    let rogue = RogueParams::new(&mut w, SAFE_PRICE);
    let msg = HostMsg::Proxy {
        params: rogue.params.account_id,
        message: Box::new(HostMsg::GenerateDebt {
            normalized_debt: DEBT,
            to: w.owner,
        }),
    };
    let actors = [
        w.proxy,
        rogue.params,
        w.position,
        w.stable_def,
        w.owner_holding,
    ];
    let (proxy, key) = (w.proxy, w.owner_key.clone());
    expect_revert(
        w.chain.send(proxy, &actors, &[&key], &msg),
        "host: NotItsParams",
    );

    assert_eq!(
        w.position_state(),
        Some(w.expected_position(COLLATERAL, DEBT))
    );
    assert_eq!(w.balance(w.owner_holding, w.stable_def), DEBT);
    assert_eq!(w.balance(w.vault, w.collateral_def), COLLATERAL);
}

/// `EngineFreezeNewDebt` (the engine's `check_solvency` freeze): refused before binding, from a
/// rogue relay, from another program at the engine's account and as a root message; from the
/// bound engine it sets `is_frozen` (again harmlessly), after which `GenerateDebt` is refused.
#[test]
fn engine_freeze_only_from_the_bound_engine_actor() {
    let mut w = World::with_position(false);
    let engine = w.engine;
    assert!(!w.params_state().is_frozen);
    expect_revert(w.freeze(engine), "host: NotEngine");

    w.bind(engine).expect("the engine is bound");
    let (_, rogue_account) = w.chain.key("rogue-config");
    w.chain.fund(rogue_account, 1);
    let rogue = Actor::new(rogue_account, w.chain.program("relay"));
    let attacker = Actor::new(engine.account_id, w.chain.program("twin"));
    expect_revert(w.freeze(rogue), "host: NotEngine");
    expect_revert(w.freeze(attacker), "host: NotEngine");
    let params = w.params;
    expect_revert(
        w.chain
            .send(params, &[params], &[], &HostMsg::EngineFreezeNewDebt),
        "host: NotEngine",
    );
    assert!(!w.params_state().is_frozen);

    w.freeze(engine).expect("the bound engine freezes");
    let frozen = w.params_state();
    assert!(frozen.is_frozen);
    assert_eq!(
        w.chain.raw_state(engine),
        None,
        "the host sends nothing back"
    );
    w.freeze(engine).expect("a second freeze is harmless");
    assert_eq!(w.params_state(), frozen);

    expect_revert(w.generate_debt(1), "host: Frozen");
    assert_eq!(
        w.position_state(),
        Some(w.expected_position(COLLATERAL, DEBT))
    );
    assert_eq!(w.balance(w.owner_holding, w.stable_def), DEBT);
}
