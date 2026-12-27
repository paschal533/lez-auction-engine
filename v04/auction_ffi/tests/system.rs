//! The engine's own operations, each prepared, sent and compared with its quote.
#![expect(
    clippy::indexing_slicing,
    reason = "a member that a JSON reply lacks reads as null"
)]

mod common;

use auction_engine_params::args::EngineParamsArgs;
use common::{Bench, amount, kind};
use harness::World;
use serde_json::json;

/// The demo's settings: one lot of debt is worth an auction, and is also the freeze threshold.
fn settings() -> EngineParamsArgs {
    EngineParamsArgs {
        debt_lot: 5_000,
        bad_debt_freeze_threshold: 5_000,
        freeze_on_bad_debt: true,
        ..EngineParamsArgs::defaults_for_tests()
    }
}

/// A world with more unbacked debt than one lot and a taker who holds stablecoin.
fn in_debt() -> (Bench, u128) {
    let mut world = World::with_system(settings());
    let shortfall = world.book_shortfall();
    let taker = world.fund_bidder("payer", 5_000_000);
    let receiver = world.chain.key("receiver").0;
    let mut bench = Bench::new(world);
    bench.name("payer-stable", &taker.key);
    bench.name("receiver", &receiver);
    (bench, shortfall)
}

#[test]
fn a_debt_auction_runs_from_start_to_take() {
    let (mut bench, shortfall) = in_debt();
    let books = |bench: &Bench| bench.see(json!({ "view": "overview" }))["accounting"].clone();
    assert_eq!(amount(&books(&bench)["unbacked_debt"]), shortfall);
    let start = json!({ "action": "start_debt", "caller": "keeper-coll" });
    bench.act(start.clone());
    assert_eq!(kind(bench.prepare(&start)), "refused", "one is live");
    let after = books(&bench);
    assert_eq!(after["debt_live"], true);
    let lot = amount(&after["debt_lot_left"]);
    let take = json!({
        "view": "quote_take_debt", "action": "take_debt", "amount": lot.to_string(),
        "payer": "payer-stable", "receiver": "receiver",
    });
    let q = bench.see(take.clone());
    assert_eq!(amount(&q["filled"]), lot);
    let done = bench.act(take);
    assert_eq!(done["steps"][0]["what"], "open_holding");
    let receiver = bench.labels["receiver"].0;
    let held = bench.world.borrow().token_holding(receiver).expect("paid");
    assert_eq!(held.balance, amount(&q["tokens"]));
    assert_eq!(books(&bench)["debt_live"], false);
    // More than one lot was missing, and a lot that sold out needs no pause before the next.
    bench.act(start);
    assert_eq!(books(&bench)["debt_live"], true);
}

#[test]
fn a_debt_auction_nobody_takes_is_closed_once_its_time_is_up() {
    let (mut bench, _) = in_debt();
    let start = json!({ "action": "start_debt", "caller": "keeper-coll" });
    bench.act(start.clone());
    let ttl = bench.world.borrow().config_state().system.system_ttl_ms;
    bench.advance(ttl);
    bench.act(json!({ "action": "close_debt", "caller": "keeper-coll" }));
    let books = bench.see(json!({ "view": "overview" }))["accounting"].clone();
    assert_eq!(books["debt_live"], false);
    let earliest = books["earliest_debt_start_ms"].as_u64().expect("a time");
    assert_eq!(kind(bench.prepare(&start)), "refused", "the relist delay");
    let now = bench.world.borrow().now_ms;
    bench.advance(earliest.saturating_sub(now));
    bench.act(start);
}

#[test]
fn settling_burns_what_the_quote_says() {
    let (mut bench, shortfall) = in_debt();
    let buffer = bench.world.borrow().buffer().account_id;
    bench
        .world
        .borrow_mut()
        .donate_stable(buffer, shortfall / 2);
    let settle = json!({ "view": "quote_settle_debt", "action": "settle_debt", "caller": "admin" });
    let q = bench.see(settle.clone());
    assert!(amount(&q["amount"]) >= shortfall / 2);
    bench.act(settle);
    let books = bench.see(json!({ "view": "overview" }))["accounting"].clone();
    assert_eq!(books["unbacked_debt"], q["unbacked_after"]);
    assert_eq!(books["buffer"], q["buffer_after"]);
}

#[test]
fn a_surplus_auction_runs_from_start_to_take() {
    let mut world = World::with_system(settings());
    let system = world.config_state().system;
    let buffer = world.buffer().account_id;
    world.donate_stable(
        buffer,
        system
            .surplus_buffer_target
            .saturating_add(system.surplus_lot),
    );
    let taker = world.chain.key(harness::system::TAKER).0;
    let receiver = world.chain.key("receiver").0;
    world.set_now_ms(world.now_ms.saturating_add(system.surplus_delay_ms));
    let mut bench = Bench::new(world);
    bench.name("payer-protocol", &taker);
    bench.name("receiver", &receiver);
    bench.act(json!({ "action": "start_surplus", "caller": "keeper-coll" }));
    let take = json!({
        "view": "quote_take_surplus", "action": "take_surplus",
        "amount": system.surplus_lot.to_string(),
        "payer": "payer-protocol", "receiver": "receiver",
    });
    let q = bench.see(take.clone());
    assert_eq!(amount(&q["filled"]), system.surplus_lot);
    bench.act(take);
    let receiver = bench.labels["receiver"].0;
    let held = bench.world.borrow().token_holding(receiver).expect("paid");
    assert_eq!(held.balance, system.surplus_lot);
}

#[test]
fn the_feed_and_the_solvency_check_can_be_run_by_anyone() {
    let (mut bench, _) = in_debt();
    for action in ["observe_feed", "check_solvency"] {
        bench.act(json!({ "action": action, "caller": "keeper-coll" }));
    }
}

/// The demo's freeze: no protocol token to sell, more bad debt than the threshold.
#[test]
fn without_its_protocol_token_the_engine_freezes_the_host() {
    let (mut bench, _) = in_debt();
    let disable = json!({ "action": "disable_protocol_token", "admin": "keeper-coll" });
    assert_eq!(kind(bench.prepare(&disable)), "refused", "not the admin");
    bench.act(json!({ "action": "disable_protocol_token", "admin": "admin" }));
    let host = |bench: &Bench| bench.see(json!({ "view": "overview" }))["host"]["frozen"].clone();
    assert_eq!(host(&bench), false);
    bench.act(json!({ "action": "check_solvency", "caller": "keeper-coll" }));
    assert_eq!(host(&bench), true);
}
