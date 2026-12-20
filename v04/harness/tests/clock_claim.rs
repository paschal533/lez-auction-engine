//! The time rule on LEZ v0.4.1's clock (ADR-083, rulings R13-1 to R13-5): the engine reads the
//! clock's timestamp rounded down to `clock_granularity_ms` and checks the caller's claim against
//! the reply itself. A claim outside the window, a reply that is not a timestamp and a clock
//! that never answers all refuse with 6078 (`ClockClaim`) and leave no scratch behind.

use auction_engine_params::args::EngineParamsArgs;
use engine_core::{
    check::fail_text,
    msg::{ClockReply, EngineMsg},
    state::{CollateralState, ConfigState},
};
use harness::{
    World, expect_revert, invariants,
    system::TAKER,
    world::{Forward, RAY, SLACK_MS},
};
use lee::Actor;
use risk_core::RiskError;

/// The chain time the tests start at, ms.
const T: u64 = 1_000_000;
/// The exact refusal text of `ClockClaim` (6078).
fn clock_claim() -> String {
    fail_text(RiskError::ClockClaim)
}

fn collateral_state(w: &World) -> CollateralState {
    w.chain
        .raw_state(w.collateral)
        .and_then(|bytes| CollateralState::decode(&bytes))
        .expect("a collateral state")
}

fn config_state(w: &World) -> ConfigState {
    w.chain
        .raw_state(w.config)
        .and_then(|bytes| ConfigState::decode(&bytes))
        .expect("a config state")
}

/// The world at chain time `now_ms` with a fresh publication.
fn world_at(now_ms: u64) -> World {
    let mut w = World::new();
    w.set_now_ms(now_ms);
    w.set_price(RAY);
    w
}

/// `CheckSolvency` at the world's config claiming `now_ms`, unsigned, with the buffer's evidence.
fn check_solvency_at(
    w: &mut World,
    now_ms: u64,
) -> Result<Vec<lee_core::program::TransactionEvent>, lee::error::LeeError> {
    let msg = EngineMsg::CheckSolvency {
        config: w.config.account_id,
        now_ms,
    };
    let evidence = w.buffer_evidence();
    w.send_system(&msg, "", &evidence)
}

#[test]
fn a_claim_outside_the_window_is_refused_and_leaves_no_scratch() {
    let mut w = world_at(T);
    let before = collateral_state(&w);
    for claim in [T + 1, T - SLACK_MS - 1] {
        expect_revert(w.observe_feed(claim), &clock_claim());
        assert_eq!(collateral_state(&w), before, "claim {claim}");
        assert!(w.chain.changed_actors().is_empty(), "claim {claim}");
    }
    w.observe_feed(T).expect("a claim at the clock is admitted");
    w.observe_feed(T - SLACK_MS)
        .expect("a claim a whole slack behind is admitted");
    invariants::check(&w);
}

#[test]
fn a_system_root_claim_outside_the_window_is_refused_and_leaves_no_claim() {
    let mut w = world_at(T);
    let before = config_state(&w);
    for claim in [T + 1, T - SLACK_MS - 1] {
        expect_revert(check_solvency_at(&mut w, claim), &clock_claim());
        assert_eq!(config_state(&w), before, "claim {claim}");
    }
    check_solvency_at(&mut w, T).expect("a claim at the clock is admitted");
    // Note 6 / R13-4: a committed config never holds a claim.
    assert_eq!(config_state(&w).pending_clock, None);
    check_solvency_at(&mut w, T - SLACK_MS).expect("a claim a whole slack behind is admitted");
    assert_eq!(config_state(&w).pending_clock, None);
    invariants::check(&w);
}

#[test]
fn a_coarse_granularity_accepts_the_rounded_claim() {
    let mut w = World::new();
    let (key, slack) = (w.admin_key.clone(), w.set_slack_msg(6_000, 3_000));
    w.send_engine(w.admin, &[&key], &slack)
        .expect("the admin sets a 3 s read step");
    w.set_now_ms(9_500);
    w.set_price(RAY);
    // The clock reads 9_500 rounded down to 9_000; the true clock is in 9_000..=11_999.
    let before = collateral_state(&w);
    for claim in [9_001, 5_998] {
        expect_revert(w.observe_feed(claim), &clock_claim());
        assert_eq!(collateral_state(&w), before, "claim {claim}");
    }
    w.observe_feed(9_000)
        .expect("the rounded reading is admitted");
    invariants::check(&w);
}

/// The world before `SetCollateral`, initialised with a relay actor as its clock: the relay
/// stores what it receives and answers nothing. `Init` reads the oracle and the host, not the
/// clock, so it applies.
fn silent_clock_world() -> (World, Actor) {
    let mut w = World::bare();
    let (_, account) = w.chain.key("silent-clock");
    w.chain.fund(account, 1);
    let silent = Actor::new(account, w.chain.program("relay"));
    let mut init = w.init_msg();
    let EngineMsg::Init { clock, .. } = &mut init else {
        panic!("an Init message")
    };
    *clock = silent;
    let key = w.admin_key.clone();
    w.send_engine(w.admin, &[&key], &init)
        .expect("Init does not read the clock");
    assert_eq!(config_state(&w).clock, silent);
    (w, silent)
}

/// `actors` with the system clock replaced by `clock`.
fn with_clock(w: &World, actors: Vec<Actor>, clock: Actor) -> Vec<Actor> {
    let system = w.chain.clock();
    actors
        .into_iter()
        .map(|actor| if actor == system { clock } else { actor })
        .collect()
}

/// R13-4: an observation never completes on a claim the clock did not answer. With a silent
/// clock the collateral actor's first observation, `SetCollateral`'s, refuses at `Proceed`, so no
/// collateral actor is ever created (and no `ObserveFeed` can reach one).
#[test]
fn a_silent_clock_fails_the_observation() {
    let (mut w, silent) = silent_clock_world();
    let set = w.set_collateral_msg(World::collateral_args());
    let actors = with_clock(&w, w.proxy_actors(w.admin, &set), silent);
    assert!(actors.contains(&silent));
    let (root, key) = (Actor::new(w.admin, w.engine), w.admin_key.clone());
    expect_revert(w.chain.send(root, &actors, &[&key], &set), &clock_claim());
    assert_eq!(w.chain.raw_state(w.collateral), None);
    assert_eq!(config_state(&w).collateral_def, None);
}

/// R13-4: a system root's claim is never left unchecked. `SettleDebt` claims no time, so the
/// time-claiming `CheckSolvency` is the root under test; `SettleDebt` still applies.
#[test]
fn a_silent_clock_fails_a_system_root() {
    let (mut w, silent) = silent_clock_world();
    let before = config_state(&w);
    let msg = w.check_solvency_msg();
    let actors = with_clock(&w, w.system_actors(&msg), silent);
    assert!(actors.contains(&silent));
    let evidence = w.buffer_evidence();
    let root = w.config;
    expect_revert(
        w.chain
            .send_with_evidence(root, &actors, &[], &evidence, &msg),
        &clock_claim(),
    );
    assert_eq!(config_state(&w), before);

    let settle = w.settle_debt_msg(0);
    let actors = w.system_actors(&settle);
    assert!(!actors.contains(&silent), "SettleDebt reads no clock");
    w.chain
        .send_with_evidence(root, &actors, &[], &evidence, &settle)
        .expect("SettleDebt claims no time");
    assert_eq!(config_state(&w), before);
}

/// A clock reply nobody awaits is not an engine message: at an idle collateral actor or config,
/// sent as a root or from another actor (the relay), it is refused as `BadMessage` and changes
/// nothing.
#[test]
fn a_clock_reply_outside_an_observation_is_not_a_message() {
    let mut w = world_at(T);
    let (coll_before, config_before) = (collateral_state(&w), config_state(&w));
    let reply = ClockReply::Timestamp(T);
    let relay = w.publisher;
    for to in [w.collateral, w.config] {
        expect_revert(w.chain.send(to, &[to], &[], &reply), "BadMessage");
        let forward = Forward::new(to, &reply);
        expect_revert(
            w.chain.send(relay, &[relay, to], &[], &forward),
            "BadMessage",
        );
    }
    assert_eq!(collateral_state(&w), coll_before);
    assert_eq!(config_state(&w), config_before);
}

/// The system world (protocol token enabled) at chain time `T`.
fn system_world() -> World {
    let mut w = World::with_system(EngineParamsArgs {
        protocol_token_enabled: true,
        ..World::engine_params()
    });
    w.set_now_ms(T);
    w
}

/// R13-4 on the take path: a `TakeSurplus` claiming `T + 1` at clock `T` (granularity 1) is
/// refused and leaves the auction and the config as they were; the same take claiming `T`
/// applies.
#[test]
fn a_take_surplus_claim_outside_the_window_is_refused() {
    let mut w = system_world();
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, 1_500);
    w.start_surplus(0).expect("starts");
    let taker = w.chain.key(TAKER).1;
    let take = |now_ms| EngineMsg::TakeSurplus {
        taker,
        coin_to: taker,
        config: w.config.account_id,
        nonce: 0,
        amount_coin: 500,
        max_protocol_in: 263,
        now_ms,
    };
    let (late, on_time) = (take(T + 1), take(T));
    let (auction, config) = (w.surplus_state(0), config_state(&w));
    expect_revert(w.send_system(&late, TAKER, &[]), &clock_claim());
    assert_eq!(w.surplus_state(0), auction);
    assert_eq!(config_state(&w), config);
    w.send_system(&on_time, TAKER, &[])
        .expect("a claim at the clock is admitted");
    assert_eq!(config_state(&w).pending_clock, None);
    invariants::check(&w);
}

/// R13-4 on the close path: a `CloseDebt` claiming one past the clock after the TTL is refused
/// and leaves the auction and the config as they were; the same close claiming the clock
/// applies.
#[test]
fn a_close_debt_claim_outside_the_window_is_refused() {
    let mut w = system_world();
    w.book_shortfall();
    w.start_debt(0).expect("starts");
    let at = T + World::engine_params().system_ttl_ms;
    w.set_now_ms(at);
    let close = |now_ms| EngineMsg::CloseDebt {
        config: w.config.account_id,
        nonce: 0,
        now_ms,
    };
    let (late, on_time) = (close(at + 1), close(at));
    let (auction, config) = (w.debt_state(0), config_state(&w));
    expect_revert(w.send_system(&late, "", &[]), &clock_claim());
    assert_eq!(w.debt_state(0), auction);
    assert_eq!(config_state(&w), config);
    w.send_system(&on_time, "", &[])
        .expect("a claim at the clock is admitted");
    assert_eq!(config_state(&w).pending_clock, None);
    invariants::check(&w);
}
