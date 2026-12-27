//! What the library refuses to trust: a config that is not the one the deployment file describes,
//! and development operations anywhere but on the chain the file recorded.
#![expect(
    clippy::indexing_slicing,
    reason = "a member that a JSON reply lacks reads as null"
)]

mod common;

use auction_ffi::id::Id;
use common::{Bench, forward, kind};
use harness::World;
use lee::AccountId;
use oracle_core::OracleMsg;
use serde_json::json;

fn overview() -> serde_json::Value {
    json!({ "view": "overview" })
}

#[test]
fn the_config_must_be_the_one_the_file_describes() {
    let bench = Bench::new(World::new());
    bench.view(overview()).expect("the file is right");
    let stranger = Id(AccountId::new([0xaa; 32]));
    for field in 0..5 {
        let mut file = bench.file.clone();
        match field {
            0 => file.engine.account = stranger,
            1 => file.host.account = stranger,
            2 => file.token.account = stranger,
            3 => file.engine_admin = Some(stranger),
            _ => file.config = Some(stranger),
        }
        let refused = auction_ffi::view::dispatch(&bench.ctx_with(&file), &overview());
        assert_eq!(kind(refused), "mismatch", "field {field}");
    }
    let mut none = bench.file.clone();
    none.config = None;
    let refused = auction_ffi::view::dispatch(&bench.ctx_with(&none), &overview());
    assert_eq!(kind(refused), "deployment");
}

/// A program's owner can replace its code, so a pinned image id is checked on every call.
#[test]
fn a_program_whose_code_changed_is_refused() {
    let bench = Bench::new(World::new());
    let mut file = bench.file.clone();
    file.engine.image_id = Some("ab".repeat(32));
    let refused = auction_ffi::view::dispatch(&bench.ctx_with(&file), &overview());
    assert_eq!(kind(refused), "mismatch");
}

#[test]
fn development_operations_need_the_network_s_name_and_the_recorded_chain() {
    let mut bench = Bench::new(World::new());
    bench
        .world
        .borrow_mut()
        .open_unsafe_position(500_000, 600_000);
    let price = 700_000_000_000_000_000_000_000_000_u128;
    let publish = json!({
        "action": "oracle_publish", "price": price.to_string(), "caller": "keeper-coll",
    });
    let step = bench.prepare(&publish).expect("prepares")["steps"][0].clone();
    let (oracle, now) = {
        let w = bench.world.borrow();
        (w.oracle, w.now_ms)
    };
    let expected = OracleMsg::Publish {
        price_ray: price,
        timestamp_ms: now,
        confidence: 0,
    };
    assert_eq!(step["message"], hex::encode(forward(oracle, &expected)));
    bench.send(&step).expect("publishes");
    assert_eq!(bench.world.borrow().oracle_state().price_ray, price);

    let mut named = bench.file.clone();
    named.network = "testnet".into();
    let mut another = bench.file.clone();
    another.chain_anchor = Some("00".repeat(32));
    let mut unrecorded = bench.file.clone();
    unrecorded.chain_anchor = None;
    for file in [named, another, unrecorded] {
        let ctx = bench.ctx_with(&file);
        assert_eq!(
            kind(auction_ffi::prepare::handle(&ctx, &publish)),
            "refused"
        );
        let seen = auction_ffi::view::dispatch(&ctx, &json!({ "view": "deployment" }));
        assert_eq!(seen.expect("answers")["dev"], false);
    }
    let seen = bench.see(json!({ "view": "deployment" }));
    assert_eq!(
        (&seen["dev"], &seen["chain_ok"]),
        (&json!(true), &json!(true))
    );
}

#[test]
fn a_price_the_engine_would_refuse_is_not_published() {
    let bench = Bench::new(World::new());
    bench
        .world
        .borrow_mut()
        .open_unsafe_position(500_000, 600_000);
    let publish = |price: &str| json!({ "action": "oracle_publish", "price": price, "caller": "keeper-coll" });
    assert_eq!(kind(bench.prepare(&publish("1"))), "engine");
    let quote = bench.see(json!({ "view": "quote_price", "price": "1" }));
    assert_eq!(quote["valid"], false);
    assert!(quote["reason"].is_string());
}

#[test]
fn malformed_requests_are_named() {
    let bench = Bench::new(World::new());
    for req in [
        json!({}),
        json!({ "view": "nothing" }),
        json!({ "view": "scan" }),
        json!({ "view": "scan", "max_blocks": 501 }),
        json!({ "view": "auction" }),
        json!({ "view": "auction", "id": "1".repeat(45) }),
        json!({ "view": "quote_bid", "auction": "x", "coin_in_max": "1" }),
    ] {
        assert_eq!(kind(bench.view(req.clone())), "bad_request", "{req}");
    }
    let missing = AccountId::new([5; 32]).to_string();
    let nowhere = bench.view(json!({ "view": "auction", "id": missing }));
    assert_eq!(kind(nowhere), "missing");
}
