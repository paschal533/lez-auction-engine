//! From an unsafe position to a claimed leftover, every step sent from the JSON `prepare` returns
//! and every quote compared with what the chain then did.
#![expect(
    clippy::indexing_slicing,
    reason = "a member that a JSON reply lacks reads as null"
)]

mod common;

use common::{Bench, amount, kind, text};
use harness::{World, tier2::recommended_no_grace};
use risk_core::RiskArgs;
use serde_json::{Value, json};

const COLLATERAL: u128 = 500_000;
const DEBT: u128 = 600_000;
/// Collateral per coin. The position is unsafe at both prices; its collateral covers the debt and
/// the penalty at the first and not at the second, the harness's own unsafe price.
const COVERED: u128 = RAY / 2;
const SHORT: u128 = RAY / 10 * 9;
const RAY: u128 = 1_000_000_000_000_000_000_000_000_000;

struct Story {
    bench: Bench,
    position: String,
}

/// A world whose market and redemption prices are both `price`: the engine holds the market price
/// to a band around the redemption price.
fn story(price: u128) -> Story {
    let mut world = World::new_at(price);
    let position = world.open_unsafe_position(COLLATERAL, DEBT);
    let owner = world.owners[0].clone();
    // Last, as funding the bidder publishes a price of its own.
    let bidder = world.fund_bidder("bidder", 2_000_000);
    world.set_price(price);
    let spare = world.chain.key("spare").0;
    let coll = world
        .holding_key(bidder.account, world.collateral_def)
        .expect("the bidder's collateral account");
    let mut bench = Bench::new(world);
    bench.name("owner-coll", &owner.key);
    bench.name("bidder-stable", &bidder.key);
    bench.name("bidder-coll", &coll);
    bench.name("spare", &spare);
    bench.show_opening(owner.account);
    bench.scan();
    Story {
        bench,
        position: position.to_string(),
    }
}

fn balance(bench: &Bench, name: &str, kind: &str) -> u128 {
    let rows = bench.see(json!({ "view": "accounts" }));
    let row = rows
        .as_array()
        .expect("rows")
        .iter()
        .find(|row| row["label"] == name)
        .unwrap_or_else(|| panic!("no {name} in {rows}"))
        .clone();
    amount(&row[kind])
}

fn only(list: &Value) -> Value {
    let items = list["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "{list}");
    assert_eq!(list["skipped"], json!([]));
    items[0].clone()
}

#[test]
fn a_position_is_found_at_the_host_before_anyone_liquidates_it() {
    let Story { bench, position } = story(COVERED);
    let row = only(&bench.see(json!({ "view": "at_risk" })));
    assert_eq!(row["position"], json!(position));
    assert_eq!(row["liquidatable"], true);
    assert_eq!(amount(&row["collateral"]), COLLATERAL);
    assert_eq!(amount(&row["nominal_debt"]), DEBT);
    assert!(row["cr_bps"].as_u64() < row["min_cr_bps"].as_u64(), "{row}");
    let overview = bench.see(json!({ "view": "overview" }));
    assert_eq!(
        overview["counts"],
        json!({ "live": 0, "at_risk": 1, "settled": 0 })
    );
    assert_eq!(overview["host"]["engine_bound"], true);
}

/// Liquidates and bids twice, each quote against what the chain then holds, and returns the ended
/// auction.
fn sell(bench: &mut Bench, position: &str) -> Value {
    let q = bench.see(json!({ "view": "quote_liquidation", "position": position }));
    let before = balance(bench, "keeper", "coll_balance");
    let done = bench.act(json!({
        "action": "liquidate", "position": position, "keeper": "keeper-coll",
    }));
    assert_eq!(done["steps"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        balance(bench, "keeper", "coll_balance"),
        before.saturating_add(amount(&q["keeper_reward"]))
    );
    bench.scan();
    let row = only(&bench.see(json!({ "view": "live" })));
    assert_eq!(row["id"], q["auction"]);
    assert_eq!(row["lot"], q["lot"]);
    assert_eq!(row["target"], q["amount_to_raise"]);
    assert_eq!(row["reserved"], q["reserve"]);
    assert_eq!(row["discount_ray"], q["start_discount_ray"]);
    assert_eq!((&row["bids"], &row["paused"]), (&json!(0), &Value::Null));

    let auction = text(&row["id"]);
    let bid = |coin: u128| {
        json!({
            "action": "bid", "view": "quote_bid", "auction": auction,
            "coin_in_max": coin.to_string(),
            "bidder_stable": "bidder-stable", "bidder_collateral": "bidder-coll",
        })
    };
    let target = amount(&row["target"]);
    for (coin, bids) in [(target / 3, 1), (target, 2)] {
        // Past the auction's start, so the discount has moved.
        bench.advance(1_000);
        let q = bench.see(bid(coin));
        let (stable, coll) = (
            balance(bench, "bidder", "stable_balance"),
            balance(bench, "bidder", "coll_balance"),
        );
        bench.act(bid(coin));
        assert_eq!(
            balance(bench, "bidder", "stable_balance"),
            stable.saturating_sub(amount(&q["charged"]))
        );
        assert_eq!(
            balance(bench, "bidder", "coll_balance"),
            coll.saturating_add(amount(&q["collateral_out"]))
        );
        assert_eq!(q["ends_auction"], json!(bids == 2));
        bench.scan();
        let after = bench.see(json!({ "view": "auction", "id": auction }));
        assert_eq!(after["bids"], json!(bids));
    }
    only(&bench.see(json!({ "view": "settled" })))
}

/// The owner claims what `auction` left over, once.
fn claim(bench: &mut Bench, auction: &Value) {
    assert_eq!(auction["raised"], auction["target"], "{auction}");
    assert_eq!(amount(&auction["shortfall"]), 0);
    let left = amount(&auction["leftover"]);
    assert!(left > 0);
    let before = balance(bench, "owner", "coll_balance");
    let claim = json!({
        "action": "claim_leftover", "owner": "owner-coll", "owner_holding": "owner-coll",
        "auction": auction["id"],
    });
    bench.act(claim.clone());
    assert_eq!(
        balance(bench, "owner", "coll_balance"),
        before.saturating_add(left)
    );
    assert_eq!(kind(bench.prepare(&claim)), "engine", "paid once");
}

#[test]
fn every_quote_is_what_the_chain_does() {
    let Story {
        mut bench,
        position,
    } = story(COVERED);
    let ended = sell(&mut bench, &position);
    claim(&mut bench, &ended);
}

#[test]
fn a_lot_worth_less_than_the_debt_ends_sold_out_and_shows_what_is_missing() {
    let Story {
        mut bench,
        position,
    } = story(SHORT);
    let ended = sell(&mut bench, &position);
    assert_eq!(ended["sold"], ended["lot"]);
    assert_eq!(amount(&ended["leftover"]), 0);
    let missing = amount(&ended["shortfall"]);
    assert_eq!(missing, DEBT - amount(&ended["debt_repaid"]));
    let overview = bench.see(json!({ "view": "overview" }));
    assert_eq!(amount(&overview["accounting"]["unbacked_debt"]), missing);
}

/// The settings a real deployment would use: partial liquidations, the averaged price, the
/// deviation breaker and the health cap.
#[test]
fn every_quote_is_what_the_chain_does_under_the_recommended_settings() {
    let mut world = World::new_tier2_live(recommended_no_grace());
    world.open_unsafe_position(COLLATERAL, DEBT);
    let spacing = RiskArgs::recommended().twap_min_spacing_ms;
    world.warm_twap(COVERED, 6, spacing);
    let owner = world.owners[0].clone();
    let bidder = world.fund_bidder("bidder", 2_000_000);
    let coll = world
        .holding_key(bidder.account, world.collateral_def)
        .expect("the bidder's collateral account");
    let mut bench = Bench::new(world);
    bench.name("owner-coll", &owner.key);
    bench.name("bidder-stable", &bidder.key);
    bench.name("bidder-coll", &coll);
    bench.show_opening(owner.account);
    bench.scan();
    let ended = sell(&mut bench, &owner.position.to_string());
    claim(&mut bench, &ended);
}

#[test]
fn a_new_account_is_opened_before_it_is_paid() {
    let Story {
        mut bench,
        position,
    } = story(COVERED);
    bench.act(json!({ "action": "liquidate", "position": position, "keeper": "keeper-coll" }));
    bench.scan();
    let auction = only(&bench.see(json!({ "view": "live" })))["id"].clone();
    let bid = json!({
        "action": "bid", "auction": auction, "coin_in_max": "100000",
        "bidder_stable": "bidder-stable", "bidder_collateral": "spare",
    });
    let done = bench.act(bid.clone());
    let what = |i: usize| done["steps"][i]["what"].clone();
    assert_eq!((what(0), what(1)), (json!("open_holding"), json!("bid")));
    let again = bench.prepare(&bid).expect("prepares");
    assert_eq!(again["steps"].as_array().map(Vec::len), Some(1), "once");
}

#[test]
fn a_safe_position_is_an_answer_and_its_liquidation_a_refusal() {
    let Story { bench, position } = story(COVERED);
    bench.world.borrow_mut().set_price(1);
    let row = bench.see(json!({ "view": "position", "id": position }));
    assert_eq!(
        (&row["quote"], &row["liquidatable"]),
        (&Value::Null, &json!(false))
    );
    assert!(!text(&row["refused"]).is_empty());
    let liquidate = json!({ "action": "liquidate", "position": position, "keeper": "keeper-coll" });
    assert!(["engine", "host_reject"].contains(&kind(bench.prepare(&liquidate))));
}

#[test]
fn what_would_revert_is_refused_before_anything_is_signed() {
    let Story {
        mut bench,
        position,
    } = story(COVERED);
    bench.act(json!({ "action": "liquidate", "position": position, "keeper": "keeper-coll" }));
    bench.scan();
    let auction = only(&bench.see(json!({ "view": "live" })))["id"].clone();
    let bid = |changes: Value| {
        let mut req = json!({
            "action": "bid", "auction": auction, "coin_in_max": "100000",
            "bidder_stable": "bidder-stable", "bidder_collateral": "bidder-coll",
        });
        for (key, value) in changes.as_object().expect("changes") {
            req[key] = value.clone();
        }
        req
    };
    for (changes, expected) in [
        (json!({ "min_out": "99999999" }), "engine"),
        (json!({ "coin_in_max": "1" }), "engine"),
        (json!({ "coin_in_max": 100_000 }), "bad_request"),
        (json!({ "slippage_bps": 10_000 }), "bad_request"),
        (json!({ "bidder_collateral": "nobody" }), "bad_request"),
        // An account that holds the stablecoin can't be paid collateral.
        (json!({ "bidder_collateral": "bidder-stable" }), "refused"),
        (json!({ "auction": position }), "missing"),
    ] {
        assert_eq!(
            kind(bench.prepare(&bid(changes.clone()))),
            expected,
            "{changes}"
        );
    }
    let claim = json!({
        "action": "claim_leftover", "owner": "owner-coll", "owner_holding": "owner-coll",
        "auction": auction,
    });
    assert_eq!(
        kind(bench.prepare(&claim)),
        "engine",
        "nothing to claim yet"
    );
    let not_owner = json!({
        "action": "claim_leftover", "owner": "keeper-coll", "owner_holding": "owner-coll",
        "auction": auction,
    });
    assert_eq!(kind(bench.prepare(&not_owner)), "refused");
    let settle = json!({ "action": "settle_empty", "caller": "keeper-coll", "auction": auction });
    assert_eq!(kind(bench.prepare(&settle)), "engine", "a lot is left");
}
