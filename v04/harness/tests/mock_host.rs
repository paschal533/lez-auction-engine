//! The mock CDP host: owner actions through the proxy, the engine binding, the
//! `LiquidatePosition` hook (whole-actor check, oracle read, transfer to custody, then `Seized`)
//! and the engine's `EngineFreezeNewDebt`. The world is `support/host_world.rs`; the token-facing
//! cases (vault initialisation, the mint authority) are in `mock_host_token.rs`.

use harness::expect_revert;
use lee::Actor;
use mock_host_core::{HostMsg, Seized};
use oracle_core::OracleMsg;

#[path = "support/host_world.rs"]
mod host_world;
use host_world::{
    COLLATERAL, DEBT, MIN_CR_RAY, OWNER_COLLATERAL, RAY, SAFE_PRICE, UNSAFE_PRICE, World, forward,
};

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
    assert_eq!(w.balance(w.owner_stable, sdef), DEBT);
    assert_eq!(w.supply(sdef), DEBT);
}

/// The debt is the owner's; the stablecoin goes to the account `GenerateDebt` names.
#[test]
fn generate_debt_mints_to_the_named_account() {
    let mut w = World::new(true);
    let (owner, sdef) = (w.owner, w.stable_def);
    let payee = w.new_holding("payee", sdef);
    w.open(owner, COLLATERAL, true).expect("the position opens");

    w.generate_debt_to(payee, DEBT).expect("debt is generated");

    assert_eq!(
        w.position_state(),
        Some(w.expected_position(COLLATERAL, DEBT))
    );
    assert_eq!(w.balance(payee, sdef), DEBT);
    assert_eq!(w.balance(w.owner_stable, sdef), 0);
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
/// custody holds the position's collateral, the position is zeroed and the stored report is the `Seized`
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
            to: w.owner_stable.account_id,
        }),
    };
    let actors = [
        w.proxy,
        rogue.params,
        w.position,
        w.mint_authority(rogue.params),
        w.stable_def,
        w.owner_stable,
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
    assert_eq!(w.balance(w.owner_stable, w.stable_def), DEBT);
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
    assert_eq!(w.balance(w.owner_stable, w.stable_def), DEBT);
}
