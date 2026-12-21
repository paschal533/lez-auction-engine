//! The SDK's plans and simulation against the in-process harness (no sequencer): every plan
//! declares the actors World declares and every actor its run changed; gas fitting; and a plan
//! missing its payer, the buffer or an initialised recipient is caught by the SDK's simulation
//! path, while a recipient that is merely not declared is refused only at settlement (the token's
//! credit is an async message, which simulation does not bind). The system plans declare exactly
//! the actors their runs touch (leave-one-out) and never carry evidence for the buffer, which is
//! a holding from `Init` on (Plan 16, upstream's token).

use std::collections::BTreeSet;

use engine_core::msg::EngineMsg;
use harness::Key;
use harness::{
    Chain, World,
    bidding::Bidder,
    world::{CLOCK_GRANULARITY_MS, RAY, SALT, SLACK_MS},
};
use lee::{AccountId, Actor};
use sdk::{
    BidArgs, Deployment, HostKind, InitArgs, LiquidateArgs, Plan, SdkError, StateSource, fit_gas,
    plan_bid, plan_claim_leftover, plan_init, plan_liquidate, plan_set_collateral,
    plan_settle_empty, simulate_with,
};

mod system;

const COLLATERAL: u128 = 500_000;
const DEBT: u128 = 600_000;
const TARGET: u128 = 660_000;
const FUNDS: u128 = 1_000_000;
const T: u64 = 1_000_000;

/// The harness chain as the SDK's state source.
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

fn simulate(w: &World, plan: &Plan) -> Result<u64, SdkError> {
    simulate_with(&InProcess(&w.chain), w.chain.catalog(), plan, w.admin)
}

fn deployment(w: &World) -> Deployment {
    Deployment::load(&InProcess(&w.chain), w.engine, w.config.account_id).expect("config loads")
}

/// Simulates `plan` (it must pass), applies it in-process signed by `keys`, and checks every
/// actor the run changed is declared. (LEZ itself only lets declared actors change, so the
/// subset check guards that contract; what pins the plan to the harness is the set equality with
/// World's own actor lists asserted before each `run`, plus the plan simulating and applying.)
fn run(w: &mut World, label: &str, plan: &Plan, keys: &[&Key]) {
    let cycles = simulate(w, plan).unwrap_or_else(|err| panic!("{label} simulates: {err}"));
    assert!(cycles > 0, "{label}: no cycles");
    fit_gas(cycles).unwrap_or_else(|err| panic!("{label} fits the gas cap: {err}"));
    let msg: EngineMsg = borsh::from_slice(&plan.message).expect("an engine message");
    w.chain
        .send_with_evidence(plan.root, &plan.actors, keys, &plan.evidence, &msg)
        .unwrap_or_else(|err| panic!("{label} applies: {err}"));
    let changed = w.chain.changed_actors();
    assert!(!changed.is_empty(), "{label} changed nothing");
    let declared = set(&plan.actors);
    for actor in changed {
        assert!(
            declared.contains(&actor),
            "{label}: changed {actor:?} is not declared"
        );
    }
}

/// Plan 16 step 5: `plan_init` carries the host kind it is given as `Init`'s last field, and a
/// loaded deployment reports the kind its config recorded.
#[test]
fn the_host_kind_goes_into_init_and_comes_back_from_the_config() {
    let mut w = World::bare_at(RAY / 2);
    let admin_key = w.admin_key.clone();
    let args = |host_kind| InitArgs {
        salt: SALT,
        params: World::engine_params(),
        host: w.params,
        token: w.token,
        stable_def: w.stable_def,
        oracle: w.oracle,
        clock: w.chain.clock(),
        slack_ms: SLACK_MS,
        ref_oracle: None,
        protocol_genesis: None,
        ext: risk_core::EngineExtArgs::legacy(),
        clock_granularity_ms: CLOCK_GRANULARITY_MS,
        host_kind,
    };
    for (kind, byte) in [(HostKind::Mock, 0_u8), (HostKind::UpstreamStablecoin, 1)] {
        let plan = plan_init(w.engine, w.admin, args(kind)).expect("init plan");
        assert_eq!(plan.message.last(), Some(&byte), "{kind:?}");
        let msg: EngineMsg = borsh::from_slice(&plan.message).expect("an engine message");
        assert!(
            matches!(msg, EngineMsg::Init { host_kind, .. } if host_kind == kind),
            "{kind:?}"
        );
    }
    let init = plan_init(w.engine, w.admin, args(HostKind::Mock)).expect("init plan");
    run(&mut w, "init", &init, &[&admin_key]);
    assert_eq!(deployment(&w).host_kind, HostKind::Mock);
}

/// R-P3: each instruction of the slice, built by the SDK from `engine_core::actors` and state,
/// declares exactly World's actor list and evidence, and a superset of what its run changed.
#[test]
fn plans_declare_every_touched_actor() {
    let mut w = World::bare_at(RAY / 2);
    let (admin_key, keeper_key) = (w.admin_key.clone(), w.keeper_key.clone());

    let init = plan_init(
        w.engine,
        w.admin,
        InitArgs {
            salt: SALT,
            params: World::engine_params(),
            host: w.params,
            token: w.token,
            stable_def: w.stable_def,
            oracle: w.oracle,
            clock: w.chain.clock(),
            slack_ms: SLACK_MS,
            ref_oracle: None,
            protocol_genesis: None,
            ext: risk_core::EngineExtArgs::legacy(),
            clock_granularity_ms: CLOCK_GRANULARITY_MS,
            host_kind: sdk::HostKind::Mock,
        },
    )
    .expect("init plan");
    assert_eq!(init.message, borsh::to_vec(&w.init_msg()).expect("encodes"));
    assert_eq!(init.root, Actor::new(w.admin, w.engine));
    assert_eq!(init.signers, vec![w.admin]);
    assert!(init.evidence.is_empty());
    assert_eq!(
        set(&init.actors),
        set(&w.proxy_actors(w.admin, &w.init_msg()))
    );
    run(&mut w, "init", &init, &[&admin_key]);

    let d = deployment(&w);
    assert_eq!(d.config, w.config);
    let set_msg = w.set_collateral_msg(World::collateral_args());
    let setc = plan_set_collateral(&d, w.collateral_def, World::collateral_args(), w.now_ms)
        .expect("set-collateral plan");
    assert_eq!(setc.message, borsh::to_vec(&set_msg).expect("encodes"));
    assert_eq!(setc.root, Actor::new(w.admin, w.engine));
    assert_eq!(setc.signers, vec![w.admin]);
    assert!(setc.evidence.is_empty());
    assert_eq!(set(&setc.actors), set(&w.proxy_actors(w.admin, &set_msg)));
    run(&mut w, "set_collateral", &setc, &[&admin_key]);
    w.bind_host().expect("the host binds the config actor");

    w.set_now_ms(T);
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.set_price(RAY / 2);
    let host_vault = w.host_vault(position);
    let host_actors = [Actor::new(position, w.host_prog), host_vault];
    let liq = plan_liquidate(
        &d,
        &LiquidateArgs {
            keeper: w.keeper,
            collateral_def: w.collateral_def,
            position,
            nonce: 0,
            now_ms: T,
        },
        &host_actors,
    )
    .expect("liquidate plan");
    let liq_msg = w.liquidate_msg(position, 0, T);
    assert_eq!(liq.message, borsh::to_vec(&liq_msg).expect("encodes"));
    assert_eq!(liq.root, Actor::new(w.keeper, w.engine));
    assert_eq!(liq.signers, vec![w.keeper]);
    assert!(
        liq.evidence.is_empty(),
        "the engine's seed admits the fresh vault"
    );
    assert_eq!(set(&liq.actors), set(&w.proxy_actors(w.keeper, &liq_msg)));
    run(&mut w, "liquidate", &liq, &[&keeper_key]);

    let bidder: Bidder = w.fund_bidder("bidder", FUNDS);
    // The bidder's own account is its stablecoin holding; its collateral is another account.
    let collateral_to = w.holding_account(bidder.account, w.collateral_def);
    for (label, max_debt_in) in [("partial bid", 100_000), ("final bid", TARGET)] {
        let args = BidArgs {
            bidder: bidder.account,
            collateral_to,
            collateral_def: w.collateral_def,
            position,
            nonce: 0,
            max_debt_in,
            min_collateral_out: 0,
            now_ms: T,
        };
        let bid = plan_bid(&d, &args).expect("bid plan");
        let bid_msg = w.bid_msg(bidder.account, position, 0, (max_debt_in, 0), T);
        assert_eq!(bid.message, borsh::to_vec(&bid_msg).expect("encodes"));
        assert_eq!(bid.root, w.collateral);
        assert_eq!(bid.signers, vec![bidder.account]);
        assert!(bid.evidence.is_empty(), "{label}");
        assert_eq!(
            set(&bid.actors),
            set(&w.bid_actors(bidder.account, position, 0))
        );
        run(&mut w, label, &bid, &[&bidder.key]);
    }

    let owner = w.owner_of(position);
    let (owner_account, owner_key) = (owner.account, owner.key.clone());
    let claim =
        plan_claim_leftover(&d, (owner_account, owner_account), position, 0).expect("claim plan");
    let claim_msg = w.claim_msg(position, 0);
    assert_eq!(claim.message, borsh::to_vec(&claim_msg).expect("encodes"));
    assert_eq!(claim.root, Actor::new(owner_account, w.engine));
    assert_eq!(claim.signers, vec![owner_account]);
    assert!(claim.evidence.is_empty());
    assert_eq!(
        set(&claim.actors),
        set(&w.proxy_actors(owner_account, &claim_msg))
    );
    run(&mut w, "claim_leftover", &claim, &[&owner_key]);

    // An empty-lot auction (ruling R-9a numbers): only SettleEmpty settles it.
    let empty = w.open_unsafe_position(3, 10_000);
    w.set_price(RAY / 2);
    w.liquidate(empty, 0).expect("the reward takes the lot");
    let settle = plan_settle_empty(&d, w.collateral_def, empty, 0).expect("settle plan");
    assert_eq!(
        settle.message,
        borsh::to_vec(&w.settle_empty_msg(empty, 0)).expect("encodes")
    );
    assert_eq!(settle.root, w.config);
    assert!(settle.signers.is_empty());
    assert!(settle.evidence.is_empty());
    assert_eq!(set(&settle.actors), set(&w.settle_empty_actors(empty, 0)));
    run(&mut w, "settle_empty", &settle, &[]);
}

/// `plan` without the actor `left_out`.
fn without(plan: &Plan, left_out: Actor) -> Plan {
    Plan {
        actors: plan
            .actors
            .iter()
            .copied()
            .filter(|actor| *actor != left_out)
            .collect(),
        ..plan.clone()
    }
}

/// Review Focus 4 on upstream's token (Plan 16): what the SDK's simulation path catches of a bid
/// plan whose actors are wrong, and what only settlement refuses.
///
/// - Without the bidder's holding (the payer of the charge) or the buffer (the charge is pulled
///   into it and burnt there): `WouldRevert` naming the undeclared actor, without a panic.
/// - With a recipient that is declared but was never initialised: `WouldRevert` with the token's
///   own text, since upstream's token does not create a holding on its first credit.
/// - Without the recipient's holding: the credit is an async message, which LEZ binds at
///   settlement and not in simulation (plan risk R2). The simulation passes; the send is refused
///   `UnboundAsyncDestination` and moves nothing. [`plan_bid`] always declares the recipient.
///
/// The plan as built carries no evidence and simulates.
#[test]
fn undeclared_fresh_recipient_is_caught_in_simulation() {
    let mut w = World::new_at(RAY / 2);
    w.set_now_ms(T);
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.set_price(RAY / 2);
    w.liquidate(position, 0).expect("the keeper liquidates");
    let bidder = w.fund_bidder("bidder", FUNDS);
    let d = deployment(&w);
    let recipient = w.holding(bidder.account, w.collateral_def);
    let args = BidArgs {
        bidder: bidder.account,
        collateral_to: recipient.account_id,
        collateral_def: w.collateral_def,
        position,
        nonce: 0,
        max_debt_in: TARGET,
        min_collateral_out: 0,
        now_ms: T,
    };
    let plan = plan_bid(&d, &args).expect("bid plan");
    assert_eq!(
        w.token_holding(w.buffer().account_id).map(|h| h.balance),
        Some(0),
        "the buffer is an empty holding from Init on"
    );
    assert!(plan.evidence.is_empty(), "no holding needs evidence");

    for (label, left_out) in [
        ("bidder's holding", Actor::new(bidder.account, w.token)),
        ("buffer", w.buffer()),
    ] {
        match simulate(&w, &without(&plan, left_out)) {
            Err(SdkError::WouldRevert(reason)) => {
                println!("undeclared {label}: {reason}");
                assert!(
                    reason.contains("UndeclaredActor")
                        && reason.contains(&left_out.account_id.to_string()),
                    "the revert names the undeclared {label}: {reason}"
                );
            }
            other => panic!("expected WouldRevert for the undeclared {label}, got {other:?}"),
        }
    }

    // A recipient that exists but holds nothing: declared, and refused by the token.
    let (_, stranger) = w.chain.key("stranger");
    w.chain.fund(stranger, 1);
    let to_stranger = BidArgs {
        collateral_to: stranger,
        ..args
    };
    let uninitialised = plan_bid(&d, &to_stranger).expect("bid plan");
    match simulate(&w, &uninitialised) {
        Err(SdkError::WouldRevert(reason)) => assert!(
            reason.contains("recipient has no token holding; initialize it first"),
            "the token refuses the uninitialised recipient: {reason}"
        ),
        other => panic!("a bid to an uninitialised recipient: {other:?}"),
    }

    // The recipient left out: simulation does not see it, settlement refuses it.
    let unbound = without(&plan, recipient);
    simulate(&w, &unbound).expect("simulation does not bind the async credit (R2)");
    let msg: EngineMsg = borsh::from_slice(&plan.message).expect("an engine message");
    harness::expect_revert(
        w.chain
            .send(unbound.root, &unbound.actors, &[&bidder.key], &msg),
        "UnboundAsyncDestination",
    );
    assert_eq!(w.stable_balance(bidder.account), FUNDS, "nothing was paid");
    assert_eq!(w.collateral_balance(bidder.account), 0);

    let cycles = simulate(&w, &plan).expect("the plan as built simulates");
    assert!(cycles > 0);
}
