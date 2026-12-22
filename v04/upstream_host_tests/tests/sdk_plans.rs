//! Plan 16 step 5, task 8: the SDK's plans on the upstream host kind, sent to the real
//! stablecoin. Each plan is built by the SDK from the deployment it loads from the chain,
//! simulated through the SDK's own simulation, applied on the chain, and checked to declare
//! every actor its run changed. The addresses the SDK derives for the stablecoin are compared
//! with upstream's own functions.
//!
//! This is the only place the plans meet the stablecoin: the `v04` workspace cannot hold it
//! (decision D1), so the SDK's own tests check the lists' shape and nothing here runs in CI.

use std::collections::BTreeSet;

use engine_core::{host::HostKind, msg::EngineMsg, state::AuctionPhase};
use harness::{Chain, Key};
use lee::{AccountId, Actor};
use risk_core::{EngineExtArgs, RiskArgs};
use sdk::{
    BidArgs, Deployment, InitArgs, LiquidateArgs, Plan, StateSource, fit_gas,
    plan_accept_host_oracle, plan_bid, plan_check_solvency, plan_claim_leftover, plan_init,
    plan_liquidate, plan_observe_feed, plan_set_collateral, simulate_with,
    upstream::{
        position_vault, stablecoin_definition, stablecoin_engine, surplus_holding,
        upstream_host_actors,
    },
};
use stablecoin_core::{
    compute_engine_pda, compute_position_vault_pda, compute_stablecoin_definition_pda,
    compute_surplus_holding_pda,
};
use upstream_host_tests::{
    CLOCK_GRANULARITY_MS, Owner, RAY, SALT, SLACK_MS, Setup, T0, UpstreamWorld,
};

const COLLATERAL: u128 = 300_000;
const DEBT: u128 = 100_000;
const DAY_MS: u64 = 86_400_000;
/// About 100 % a year, the top of upstream's band.
const FEE_PER_MS: u128 = RAY + 21_965_000_000_000_000;

/// The chain as the SDK's state source.
struct InProcess<'c>(&'c Chain);

impl StateSource for InProcess<'_> {
    fn actor_state(&self, actor: Actor) -> Option<Vec<u8>> {
        self.0.raw_state(actor)
    }

    fn account_exists(&self, account: AccountId) -> bool {
        self.0.account_exists(account)
    }
}

fn set(actors: &[Actor]) -> BTreeSet<Actor> {
    actors.iter().copied().collect()
}

/// Sends `plan` as it is, signed by `keys`.
fn send(w: &mut UpstreamWorld, plan: &Plan, keys: &[&Key]) -> upstream_host_tests::Sent {
    let msg: EngineMsg = borsh::from_slice(&plan.message).expect("an engine message");
    w.chain
        .send_with_evidence(plan.root, &plan.actors, keys, &plan.evidence, &msg)
}

/// Simulates `plan` through the SDK (it must pass and fit the gas cap), applies it signed by
/// `keys`, and checks that every actor the run changed is declared.
fn run(w: &mut UpstreamWorld, label: &str, plan: &Plan, keys: &[&Key]) {
    let cycles = simulate_with(&InProcess(&w.chain), w.chain.catalog(), plan, w.admin)
        .unwrap_or_else(|err| panic!("{label} simulates: {err}"));
    fit_gas(cycles).unwrap_or_else(|err| panic!("{label} fits the gas cap: {err}"));
    send(w, plan, keys).unwrap_or_else(|err| panic!("{label} applies: {err}"));
    let declared = set(&plan.actors);
    let changed = w.chain.changed_actors();
    assert!(!changed.is_empty(), "{label} changed nothing");
    for actor in changed {
        assert!(
            declared.contains(&actor),
            "{label}: changed {actor:?} is not declared"
        );
    }
}

/// `Init` on the upstream kind, every address taken from the SDK's own derivations.
fn init_args(w: &UpstreamWorld) -> InitArgs {
    InitArgs {
        salt: SALT,
        params: UpstreamWorld::engine_params(),
        host: stablecoin_engine(w.stable.program),
        token: w.token,
        stable_def: stablecoin_definition(w.stable.program),
        oracle: w.oracle,
        clock: w.chain.clock(),
        slack_ms: SLACK_MS,
        ref_oracle: None,
        protocol_genesis: None,
        ext: EngineExtArgs::legacy(),
        clock_granularity_ms: CLOCK_GRANULARITY_MS,
        host_kind: HostKind::UpstreamStablecoin,
    }
}

fn deployment(w: &UpstreamWorld) -> Deployment {
    Deployment::load(&InProcess(&w.chain), w.engine, w.config.account_id).expect("config loads")
}

/// A bare world brought up through the SDK's `Init` and `SetCollateral` plans and bound by
/// the stablecoin's admin, with an unhealthy position, a day of fees later.
fn sdk_world() -> (UpstreamWorld, Deployment, Owner) {
    let mut w = UpstreamWorld::bare_with(Setup {
        fee_per_ms: FEE_PER_MS,
        ..Setup::default()
    });
    let admin_key = w.admin_key.clone();
    let init = plan_init(w.engine, w.admin, init_args(&w)).expect("init plan");
    assert_eq!(init.message, borsh::to_vec(&w.init_msg()).expect("encodes"));
    run(&mut w, "Init", &init, &[&admin_key]);
    let d = deployment(&w);
    assert_eq!(d.host_kind, HostKind::UpstreamStablecoin);
    assert_eq!(d.host, w.stable.engine());
    assert_eq!(d.stable_def, w.stable.definition());
    let configure = plan_set_collateral(
        &d,
        w.collateral_def,
        UpstreamWorld::collateral_args(),
        w.now_ms,
    )
    .expect("set-collateral plan");
    run(&mut w, "SetCollateral", &configure, &[&admin_key]);
    assert_eq!(w.collateral_state().ext.risk, RiskArgs::legacy());
    let (stable, config) = (w.stable.clone(), w.config);
    w.bind(&stable, config).expect("the binding");
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    w.raise_ratio();
    w.set_now_ms(T0 + DAY_MS);
    w.publish_ray(RAY);
    (w, d, owner)
}

fn liquidation(w: &UpstreamWorld, d: &Deployment, owner: AccountId, host: &[Actor]) -> Plan {
    let args = LiquidateArgs {
        keeper: w.keeper,
        collateral_def: w.collateral_def,
        position: owner,
        nonce: 0,
        now_ms: w.now_ms,
    };
    plan_liquidate(d, &args, host).expect("liquidate plan")
}

#[test]
fn the_sdk_s_addresses_are_the_stablecoin_s() {
    let w = UpstreamWorld::bare();
    let owners = [w.admin, w.keeper, AccountId::new([7; 32])];
    for program in [w.stable.program, w.other.program, AccountId::new([9; 32])] {
        assert_eq!(
            stablecoin_engine(program),
            Actor::new(compute_engine_pda(program), program)
        );
        assert_eq!(
            stablecoin_definition(program),
            compute_stablecoin_definition_pda(program)
        );
        assert_eq!(
            surplus_holding(program),
            compute_surplus_holding_pda(program)
        );
        for owner in owners {
            assert_eq!(
                position_vault(program, owner),
                compute_position_vault_pda(program, owner)
            );
        }
    }
    assert_eq!(stablecoin_engine(w.stable.program), w.stable.engine());
}

/// `Init`, `SetCollateral`, `Liquidate`, `ObserveFeed`, a partial and a final `Bid` and
/// `ClaimLeftover`, each built by the SDK and run against the real stablecoin after a day of
/// fees. The liquidation declares exactly the actors the world's own list names.
#[test]
fn the_sdk_s_plans_run_a_liquidation_against_the_real_stablecoin() {
    let (mut w, d, owner) = sdk_world();
    let keeper_key = w.keeper_key.clone();

    let host = upstream_host_actors(&d, owner.account);
    let liquidate = liquidation(&w, &d, owner.account, &host);
    let mut expected = vec![Actor::new(w.keeper, w.engine)];
    expected.extend(w.liquidate_actors(owner.account, 0));
    assert_eq!(set(&liquidate.actors), set(&expected));
    assert_eq!(liquidate.actors.len(), expected.len(), "no actor twice");
    assert_eq!(liquidate.signers, vec![w.keeper]);
    run(&mut w, "Liquidate", &liquidate, &[&keeper_key]);
    let opened = w.auction_state(owner.account, 0).expect("an auction");
    assert_eq!(opened.phase, AuctionPhase::Auctioning);
    assert!(opened.debt_principal > DEBT, "a day of fees was accrued");
    assert!(
        w.balance(w.stable.surplus()) > 0,
        "the fee was minted to the surplus holding"
    );

    // A later publication, so that the observation has something new to record.
    w.set_now_ms(T0 + DAY_MS + 1_000);
    w.publish_ray(RAY);
    let observe = plan_observe_feed(&d, w.collateral_def, w.now_ms).expect("observe plan");
    run(&mut w, "ObserveFeed", &observe, &[]);

    let lender = w.open_position("lender", 4 * COLLATERAL, 2 * DEBT);
    let bidder = lender.coins_key.clone();
    for (label, max_debt_in) in [
        ("partial Bid", 50_000),
        ("final Bid", opened.amount_to_raise),
    ] {
        let args = BidArgs {
            bidder: lender.coins,
            collateral_to: lender.collateral,
            collateral_def: w.collateral_def,
            position: owner.account,
            nonce: 0,
            max_debt_in,
            min_collateral_out: 1,
            now_ms: w.now_ms,
        };
        let bid = plan_bid(&d, &args).expect("bid plan");
        run(&mut w, label, &bid, &[&bidder]);
    }
    let settled = w.auction_state(owner.account, 0).expect("an auction");
    assert_eq!(settled.phase, AuctionPhase::Settled);
    assert!(settled.leftover_claimable > 0);

    let had = w.balance(owner.collateral);
    let claim = plan_claim_leftover(&d, (owner.account, owner.collateral), owner.account, 0)
        .expect("claim plan");
    run(&mut w, "ClaimLeftover", &claim, &[&owner.key]);
    assert_eq!(
        w.balance(owner.collateral),
        had + settled.leftover_claimable
    );
}

/// Each of the four host actors is needed once fees accrued: the plan without any one of
/// them is refused by the chain and opens nothing; the whole plan then goes through.
#[test]
fn a_liquidation_plan_needs_each_of_the_four_host_actors() {
    let (mut w, d, owner) = sdk_world();
    let keeper_key = w.keeper_key.clone();
    let host = upstream_host_actors(&d, owner.account);
    for left_out in host {
        let rest: Vec<Actor> = host.iter().copied().filter(|a| *a != left_out).collect();
        let short = liquidation(&w, &d, owner.account, &rest);
        assert!(
            send(&mut w, &short, &[&keeper_key]).is_err(),
            "without {left_out:?}"
        );
        assert_eq!(w.auction_state(owner.account, 0), None);
    }
    let whole = liquidation(&w, &d, owner.account, &host);
    run(&mut w, "Liquidate", &whole, &[&keeper_key]);
}

/// `CheckSolvency` built by the SDK reaches the stablecoin with the freeze (the scenario of
/// `a_booked_shortfall_freezes_new_debt_at_the_stablecoin`).
#[test]
fn the_sdk_s_check_solvency_freezes_the_real_stablecoin() {
    const BIG_DEBT: u128 = 1_000_000;
    const BIG_COLLATERAL: u128 = 1_100_000;
    let mut w = UpstreamWorld::new_with(Setup {
        min_ratio_ray: RAY * 11 / 10,
        ..Setup::default()
    });
    let d = deployment(&w);
    let owner = w.open_position("owner", BIG_COLLATERAL, BIG_DEBT);
    w.raise_ratio();
    w.publish_ray(RAY * 11 / 10);
    let keeper_key = w.keeper_key.clone();
    let host = upstream_host_actors(&d, owner.account);
    let liquidate = liquidation(&w, &d, owner.account, &host);
    run(&mut w, "Liquidate", &liquidate, &[&keeper_key]);
    let bid = plan_bid(
        &d,
        &BidArgs {
            bidder: owner.coins,
            collateral_to: owner.collateral,
            collateral_def: w.collateral_def,
            position: owner.account,
            nonce: 0,
            max_debt_in: BIG_DEBT,
            min_collateral_out: 1,
            now_ms: w.now_ms,
        },
    )
    .expect("bid plan");
    run(&mut w, "Bid", &bid, &[&owner.coins_key]);

    assert!(!w.stable_engine().parameters.is_frozen);
    let check = plan_check_solvency(&InProcess(&w.chain), &d, w.now_ms).expect("solvency plan");
    assert!(check.actors.contains(&w.stable.engine()));
    run(&mut w, "CheckSolvency", &check, &[]);
    assert!(
        w.stable_engine().parameters.is_frozen,
        "the freeze reached the stablecoin"
    );
}

/// `AcceptHostOracle` built by the SDK: after the stablecoin's admin names another oracle the
/// plan simulates, applies and declares all it changes; a deployment loaded afterwards names the
/// new oracle and its `ObserveFeed` plan applies.
#[test]
fn the_sdk_s_acceptance_plan_follows_the_real_stablecoin_s_new_oracle() {
    let mut w = UpstreamWorld::new();
    let d = deployment(&w);
    let quote = w.quote(upstream_host_tests::Q64);
    let other = w.second_source("oracle-2", quote);
    let stable = w.stable.clone();
    let message = stablecoin_core::Message::SetMarketPriceOracle {
        oracle_account_id: other.account_id,
        oracle_program_id: other.program_account_id,
    };
    w.stable_admin(&stable, &message)
        .expect("the stablecoin's admin changes the oracle");

    let admin_key = w.admin_key.clone();
    let accept = plan_accept_host_oracle(&InProcess(&w.chain), &d, w.admin, other)
        .expect("accept-host-oracle plan");
    assert_eq!(accept.signers, vec![w.admin]);
    run(&mut w, "AcceptHostOracle", &accept, &[&admin_key]);

    let after = deployment(&w);
    assert_eq!(after.oracle, other);
    let observe = plan_observe_feed(&after, w.collateral_def, w.now_ms).expect("observe plan");
    // A valid observation writes nothing new, so it is sent and not checked for changes.
    send(&mut w, &observe, &[]).expect("ObserveFeed at the accepted oracle");
}
