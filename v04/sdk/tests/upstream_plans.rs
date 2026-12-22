//! The SDK's plans on the upstream host kind (Plan 16 step 5, ADR-092): the shape of what they
//! declare. The stablecoin itself cannot be built in this workspace, so nothing here runs a
//! transaction; the same plans are sent to the real stablecoin, and the address derivations
//! compared with upstream's, in `v04/upstream_host_tests/tests/sdk_plans.rs`, which CI does not
//! run.

use engine_core::{
    actors::{accounting_actor, config_actor, protocol_def},
    msg::EngineMsg,
};
use lee::{AccountId, Actor};
use sdk::{
    Deployment, HostKind, InitArgs, LiquidateArgs, plan_init, plan_liquidate,
    upstream::{
        position_vault, stablecoin_definition, stablecoin_engine, surplus_holding,
        upstream_host_actors,
    },
};

const fn id(byte: u8) -> AccountId {
    AccountId::new([byte; 32])
}

const ENGINE: AccountId = id(1);
const ADMIN: AccountId = id(2);
const TOKEN: AccountId = id(3);
const STABLECOIN: AccountId = id(4);
const OWNER: AccountId = id(5);
const KEEPER: AccountId = id(6);
const COLLATERAL_DEF: AccountId = id(7);
const SALT: u64 = 1;

fn clock() -> Actor {
    Actor::new(id(8), id(9))
}

fn oracle() -> Actor {
    Actor::new(id(10), id(11))
}

/// A deployment of the upstream kind, as `Deployment::load` would read it.
fn deployment() -> Deployment {
    let config = config_actor(ENGINE, ADMIN, SALT);
    Deployment {
        engine: ENGINE,
        config,
        admin: ADMIN,
        salt: SALT,
        host: stablecoin_engine(STABLECOIN),
        host_kind: HostKind::UpstreamStablecoin,
        token: TOKEN,
        stable_def: stablecoin_definition(STABLECOIN),
        oracle: oracle(),
        clock: clock(),
        accounting: accounting_actor(ENGINE, config.account_id),
        protocol_def: protocol_def(ENGINE, config.account_id),
        ref_oracle: None,
        ref_oracle_evidence: None,
    }
}

/// The stablecoin's side of a seizure: the position is the owner's own actor of the
/// stablecoin program; its vault, the stablecoin's definition and its surplus holding are
/// token actors.
#[test]
fn the_host_actors_are_the_position_its_vault_and_the_fee_mint_s_two() {
    let d = deployment();
    assert_eq!(
        upstream_host_actors(&d, OWNER),
        [
            Actor::new(OWNER, STABLECOIN),
            Actor::new(position_vault(STABLECOIN, OWNER), TOKEN),
            Actor::new(stablecoin_definition(STABLECOIN), TOKEN),
            Actor::new(surplus_holding(STABLECOIN), TOKEN),
        ]
    );
    assert_ne!(
        upstream_host_actors(&d, OWNER),
        upstream_host_actors(&d, KEEPER),
        "another owner, another position and vault"
    );
}

/// The stablecoin's engine actor is an actor of the stablecoin program, and none of its
/// fixed accounts is another.
#[test]
fn the_stablecoin_s_fixed_accounts_are_three_accounts_of_its_program() {
    let engine = stablecoin_engine(STABLECOIN);
    assert_eq!(engine.program_account_id, STABLECOIN);
    let fixed = [
        engine.account_id,
        stablecoin_definition(STABLECOIN),
        surplus_holding(STABLECOIN),
    ];
    assert!(fixed[0] != fixed[1] && fixed[1] != fixed[2] && fixed[0] != fixed[2]);
    assert_ne!(engine, stablecoin_engine(TOKEN), "per program");
}

/// A liquidation on this kind declares the engine's own actors, the four host actors, the
/// auction's vault, the collateral definition and the keeper's holding, each once; the
/// position is the owner's account; only the keeper signs.
#[test]
fn an_upstream_liquidation_declares_the_stablecoin_s_actors_once_each() {
    let d = deployment();
    let args = LiquidateArgs {
        keeper: KEEPER,
        collateral_def: COLLATERAL_DEF,
        position: OWNER,
        nonce: 0,
        now_ms: 1_000,
    };
    let host = upstream_host_actors(&d, OWNER);
    let plan = plan_liquidate(&d, &args, &host).expect("liquidate plan");
    assert_eq!(plan.root, Actor::new(KEEPER, ENGINE));
    assert_eq!(plan.signers, vec![KEEPER]);
    assert_eq!(plan.signer_marks, vec![plan.root]);
    assert_eq!(plan.actors.len(), 15);
    for actor in host.into_iter().chain([
        d.host,
        d.oracle,
        d.clock,
        d.config,
        d.auction(OWNER, 0),
        d.vault(OWNER, 0),
        Actor::new(COLLATERAL_DEF, TOKEN),
        Actor::new(KEEPER, TOKEN),
    ]) {
        let times = plan.actors.iter().filter(|a| **a == actor).count();
        assert_eq!(times, 1, "{actor:?}");
    }
    let msg: EngineMsg = borsh::from_slice(&plan.message).expect("an engine message");
    assert!(matches!(msg, EngineMsg::Liquidate { position, .. } if position == OWNER));
}

/// `Init` on this kind names the stablecoin's engine actor as the host and declares it, with
/// the stablecoin's definition; the kind is the message's last byte.
#[test]
fn an_upstream_init_declares_the_stablecoin_s_engine_and_definition() {
    let args = InitArgs {
        salt: SALT,
        params: auction_engine_params::args::EngineParamsArgs::defaults_for_tests(),
        host: stablecoin_engine(STABLECOIN),
        token: TOKEN,
        stable_def: stablecoin_definition(STABLECOIN),
        oracle: oracle(),
        clock: clock(),
        slack_ms: 6_000,
        ref_oracle: None,
        protocol_genesis: None,
        ext: sdk::EngineExtArgs::legacy(),
        clock_granularity_ms: 1,
        host_kind: HostKind::UpstreamStablecoin,
    };
    let plan = plan_init(ENGINE, ADMIN, args).expect("init plan");
    assert!(plan.actors.contains(&stablecoin_engine(STABLECOIN)));
    assert!(
        plan.actors
            .contains(&Actor::new(stablecoin_definition(STABLECOIN), TOKEN))
    );
    assert!(plan.actors.contains(&oracle()));
    assert_eq!(plan.message.last(), Some(&1));
}
