//! ADR-092, decision D2 as ruled: when the stablecoin's admin names another market price oracle,
//! the config stays halted until the engine's admin accepts it (`AcceptHostOracle`). Nothing
//! switches by itself, the admin can accept only the oracle the stablecoin names, and after the
//! acceptance observations, liquidations and bids on running auctions go on at the new oracle.

use auction_engine_params::EngineError;
use engine_core::{
    actors::config_actor,
    check::{Refusal, fail_text},
    host::HostKind,
    msg::EngineMsg,
};
use harness::expect_revert;
use lee::Actor;
use risk_core::RiskArgs;
use stablecoin_core::Message;
use upstream_host_tests::{Q64, SALT, Sent, UpstreamWorld};

const COLLATERAL: u128 = 300_000;
const DEBT: u128 = 100_000;

fn refused(result: Sent, err: impl Into<Refusal>) {
    expect_revert(result, &fail_text(err));
}

/// The stablecoin's admin names `oracle` as its market price oracle.
fn point_stablecoin_at(w: &mut UpstreamWorld, oracle: Actor) {
    let stable = w.stable.clone();
    let message = Message::SetMarketPriceOracle {
        oracle_account_id: oracle.account_id,
        oracle_program_id: oracle.program_account_id,
    };
    w.stable_admin(&stable, &message)
        .expect("the stablecoin's admin changes the oracle");
}

/// A second price source quoting the same price as the world's.
fn second_source(w: &mut UpstreamWorld) -> Actor {
    let quote = w.quote(Q64);
    w.second_source("oracle-2", quote)
}

/// A world with the engine initialised and its collateral type configured.
fn configured() -> UpstreamWorld {
    let mut w = UpstreamWorld::bare();
    w.init().expect("Init");
    w.set_collateral(UpstreamWorld::collateral_args(), RiskArgs::legacy())
        .expect("SetCollateral");
    w
}

#[test]
fn the_admin_accepts_the_stablecoin_s_new_oracle_and_observations_resume() {
    let mut w = configured();
    let other = second_source(&mut w);
    point_stablecoin_at(&mut w, other);
    refused(w.observe_feed(), EngineError::OracleMismatch);
    // Nothing switched by itself.
    assert_eq!(w.config_state().expect("the config").oracle, w.oracle);
    assert_eq!(w.collateral_state().ctx.oracle, w.oracle);

    w.accept_host_oracle(other)
        .expect("the engine's admin accepts the new oracle");

    let config = w.config_state().expect("the config");
    assert_eq!(config.oracle, other);
    assert_eq!(config.pending_read, None, "the price read completed");
    assert!(!config.pending_host_read, "the host read completed");
    assert_eq!(config.host_kind, HostKind::UpstreamStablecoin);
    assert_eq!(w.collateral_state().ctx.oracle, other);
    w.oracle = other;
    w.observe_feed().expect("ObserveFeed at the new oracle");
}

/// Everything but the oracle and the two read flags is as it was.
#[test]
fn an_acceptance_changes_only_the_oracle() {
    let mut w = configured();
    let other = second_source(&mut w);
    point_stablecoin_at(&mut w, other);
    let (config, coll) = (w.config_state().expect("the config"), w.collateral_state());
    w.accept_host_oracle(other).expect("AcceptHostOracle");
    let mut expected_config = config;
    expected_config.oracle = other;
    assert_eq!(w.config_state(), Some(expected_config));
    let mut expected_coll = coll;
    expected_coll.ctx.oracle = other;
    assert_eq!(w.collateral_state(), expected_coll);
}

#[test]
fn a_config_without_a_collateral_type_accepts_too() {
    let mut w = UpstreamWorld::bare();
    w.init().expect("Init");
    let other = second_source(&mut w);
    point_stablecoin_at(&mut w, other);
    w.accept_host_oracle(other).expect("AcceptHostOracle");
    assert_eq!(w.config_state().expect("the config").oracle, other);
    // The type configured afterwards observes at the accepted oracle.
    w.oracle = other;
    w.set_collateral(UpstreamWorld::collateral_args(), RiskArgs::legacy())
        .expect("SetCollateral");
    assert_eq!(w.collateral_state().ctx.oracle, other);
}

/// The admin cannot choose a price source: only the oracle the stablecoin names is accepted,
/// whether the stablecoin changed its oracle or not.
#[test]
fn an_oracle_the_stablecoin_does_not_name_is_refused() {
    let mut w = configured();
    let other = second_source(&mut w);
    let (config, coll) = (w.config_state(), w.collateral_state());
    refused(w.accept_host_oracle(other), EngineError::OracleMismatch);

    let quote = w.quote(Q64);
    let third = w.second_source("oracle-3", quote);
    point_stablecoin_at(&mut w, other);
    refused(w.accept_host_oracle(third), EngineError::OracleMismatch);
    let ours = w.oracle;
    refused(w.accept_host_oracle(ours), EngineError::OracleMismatch);

    assert_eq!(w.config_state(), config);
    assert_eq!(w.collateral_state(), coll);
}

/// The oracle the stablecoin now names must answer the standard price read, as at `Init`.
#[test]
fn a_new_oracle_that_answers_no_price_is_refused() {
    let mut w = configured();
    let silent = w.silent_source("oracle-silent");
    point_stablecoin_at(&mut w, silent);
    let config = w.config_state();
    refused(w.accept_host_oracle(silent), EngineError::OracleMismatch);
    assert_eq!(w.config_state(), config);
}

#[test]
fn only_the_engine_s_admin_accepts() {
    let mut w = configured();
    let other = second_source(&mut w);
    point_stablecoin_at(&mut w, other);
    let (config, coll) = (w.config_state(), w.collateral_state());
    let msg = UpstreamWorld::accept_host_oracle_msg(other);
    let actors = w.accept_host_oracle_actors(other);
    let (stranger_key, stranger) = w.signer("stranger");

    // Another signer at the admin's proxy, or nobody.
    let root = w.admin_proxy();
    refused(
        w.chain.send(root, &actors, &[&stranger_key], &msg),
        EngineError::NotAdmin,
    );
    refused(
        w.chain.send(root, &actors, &[], &msg),
        EngineError::NotAdmin,
    );
    // The stranger at its own proxy reaches only its own config, which does not exist.
    let own = Actor::new(stranger, w.engine);
    let own_config = config_actor(w.engine, stranger, SALT);
    let own_actors: Vec<Actor> = [own, own_config]
        .into_iter()
        .chain(actors.iter().skip(2).copied())
        .collect();
    refused(
        w.chain.send(own, &own_actors, &[&stranger_key], &msg),
        EngineError::WrongAccount("config"),
    );
    // A root straight at the config.
    let at = w.config;
    refused(w.chain.send(at, &actors, &[], &msg), EngineError::NotAdmin);
    // The relay to the collateral actor, sent by anyone but its config.
    let (to, update) = (w.collateral, EngineMsg::OracleUpdate { oracle: other });
    refused(w.chain.send(to, &[to], &[], &update), EngineError::NotAdmin);

    assert_eq!(w.config_state(), config);
    assert_eq!(w.collateral_state(), coll);
}

/// A running auction and a second unhealthy position: both are stuck while the oracles differ
/// and both go on once the admin has accepted, without the stablecoin pointing back.
#[test]
fn after_the_acceptance_liquidations_and_bids_resume() {
    let mut w = UpstreamWorld::new();
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    let second = w.open_position("second", COLLATERAL, DEBT);
    w.raise_ratio();
    w.liquidate(owner.account, 0).expect("the liquidation");
    let other = second_source(&mut w);
    point_stablecoin_at(&mut w, other);

    let bidder = owner.coins_key.clone();
    let bid =
        |w: &mut UpstreamWorld| w.bid(&bidder, owner.collateral, (owner.account, 0), (1_000, 0));
    refused(w.liquidate(second.account, 0), EngineError::OracleMismatch);
    refused(bid(&mut w), EngineError::OracleMismatch);

    w.accept_host_oracle(other).expect("AcceptHostOracle");
    w.oracle = other;
    bid(&mut w).expect("the bid on the running auction");
    w.liquidate(second.account, 0)
        .expect("the liquidation at the new oracle");
}
