//! A reference oracle that answers LEZ's standard price read (`ReadPrice`), for the protocol
//! token's price in system auctions (ADR-092, decision D7): `ref_scale` 2. The source is the
//! `price_probe` guest, which answers with exactly the bytes a test stores.
//!
//! A price of the protocol token against the stablecoin, in either order, is used within the same
//! 20 % of the admin price as our own oracle's. A reply that cannot be trusted prices at the
//! admin price. No reply, or a reply from an actor that was not asked, refuses the operation.

use auction_engine_params::{EngineError, args::EngineParamsArgs};
use engine_core::{check::fail_text, msg::EngineMsg};
use harness::{
    World, expect_revert, invariants,
    system::TAKER,
    world::{RAY, SLACK_MS},
};
use lee::{AccountId, Actor, error::LeeError};
use lee_core::program::TransactionEvent;
use risk_core::{EngineExtArgs, REF_SCALE_STANDARD, RiskArgs};

/// The chain time of the tests, ms.
const NOW: u64 = 4_000_000;
/// One, in `Q64.64`.
const Q64: u128 = 1 << 64;
/// The admin's price of the protocol token.
const ADMIN: u128 = 2 * RAY;
/// The probe's modes (`price_probe` guest).
const SILENT: u8 = 0;
const FIXED: u8 = 1;
const VIA: u8 = 2;

/// How a program that decodes its messages refuses the standard price read (its first byte is 79).
const NOT_OUR_MESSAGE: &str = "Unexpected variant tag: 79";

type Sent = Result<Vec<TransactionEvent>, LeeError>;

/// Bytes sent as they are, without a length prefix.
struct Raw(Vec<u8>);

impl borsh::BorshSerialize for Raw {
    fn serialize<W: borsh::io::Write>(&self, writer: &mut W) -> borsh::io::Result<()> {
        writer.write_all(&self.0)
    }
}

fn params() -> EngineParamsArgs {
    EngineParamsArgs {
        protocol_token_enabled: true,
        ref_oracle_enabled: true,
        ..World::engine_params()
    }
}

fn ext(ref_scale: u8) -> EngineExtArgs {
    EngineExtArgs {
        ref_scale,
        ..EngineExtArgs::legacy()
    }
}

/// The probe at `label`'s account, with nothing stored yet.
fn probe(w: &mut World, label: &str) -> Actor {
    let (_, account) = w.chain.key(label);
    if !w.chain.account_exists(account) {
        w.chain.fund(account, 1);
    }
    Actor::new(account, w.chain.program("price_probe"))
}

fn store(w: &mut World, label: &str, mode: u8, bytes: &[u8]) {
    let probe = probe(w, label);
    let (key, _) = w.chain.key(label);
    let state = [&[mode][..], bytes].concat();
    w.chain
        .send(probe, &[probe], &[&key], &Raw(state))
        .expect("the probe stores its reply");
}

/// A `PriceReply`: `price_q64` of `quote` per `base` at `timestamp_ms`, no confidence interval.
fn reply(base: AccountId, quote: AccountId, price_q64: u128, timestamp_ms: u64) -> Vec<u8> {
    [
        &base.value()[..],
        quote.value(),
        &price_q64.to_le_bytes(),
        &timestamp_ms.to_le_bytes(),
        &[9; 32],
        &0_u128.to_le_bytes(),
    ]
    .concat()
}

/// A system at `NOW` with enough in the buffer for a surplus auction, whose reference oracle is
/// the probe `"feed"`, read as `ref_scale` says.
fn world(ref_scale: u8) -> World {
    let mut w = World::bare();
    let feed = probe(&mut w, "feed");
    let args = World::collateral_args();
    w.init_system_with_ext(
        params(),
        Some(feed),
        args,
        RiskArgs::legacy(),
        ext(ref_scale),
    );
    fund_buffer(&mut w);
    w
}

fn fund_buffer(w: &mut World) {
    w.set_now_ms(NOW);
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, 1_500);
    invariants::check(w);
}

fn start(w: &mut World) -> Sent {
    let sent = w.start_surplus(0);
    invariants::check(w);
    sent
}

/// The price the engine snapshots into a surplus auction when the feed answers `bytes`.
fn price_with(bytes: impl Fn(&World) -> Vec<u8>) -> u128 {
    let mut w = world(REF_SCALE_STANDARD);
    let bytes = bytes(&w);
    store(&mut w, "feed", FIXED, &bytes);
    start(&mut w).expect("the auction starts");
    w.surplus_state(0).ref_ray
}

#[test]
fn a_standard_price_overrides_the_admin_price_within_twenty_percent() {
    let direct = |q: u128| price_with(|w| reply(w.protocol_def(), w.stable_def, q, NOW));
    let inverse = |q: u128| price_with(|w| reply(w.stable_def, w.protocol_def(), q, NOW));
    assert_eq!(direct(Q64 * 9 / 4), 9 * RAY / 4);
    assert_eq!(inverse(Q64 * 5 / 8), 16 * RAY / 10);
    assert_eq!(direct(Q64 * 3), 24 * RAY / 10, "clamped");
}

#[test]
fn a_standard_price_that_cannot_be_trusted_is_the_admin_price() {
    let good = Q64 * 9 / 4;
    let max_age = World::engine_params().ref_oracle_max_age_ms;
    let oldest = NOW - (max_age - SLACK_MS);
    let at = |time| price_with(|w| reply(w.protocol_def(), w.stable_def, good, time));
    assert_eq!(at(oldest), 9 * RAY / 4, "the oldest reading still taken");
    assert_eq!(at(oldest - 1), ADMIN, "stale");
    let of = |q: u128| price_with(|w| reply(w.protocol_def(), w.stable_def, q, NOW));
    assert_eq!(of(0), ADMIN, "zero");
    assert_eq!(of(u128::MAX), ADMIN, "absurd");
    assert_eq!(of(good * 1_000_000), ADMIN, "six decimals too many");
    assert_eq!(of(good / 1_000_000), ADMIN, "six decimals too few");
    let wrong_token = price_with(|w| reply(w.collateral_def, w.stable_def, good, NOW));
    assert_eq!(wrong_token, ADMIN, "the price of another token");
    let not_a_price = price_with(|_| b"NOT A PRICE".to_vec());
    assert_eq!(not_a_price, ADMIN);
}

/// Only the actor the config names is heard, and it must answer.
#[test]
fn a_silent_feed_or_a_reply_from_another_actor_refuses_the_operation() {
    let mut w = world(REF_SCALE_STANDARD);
    store(&mut w, "feed", SILENT, &[]);
    let no_reply = fail_text(EngineError::WrongAccount("ref_oracle"));
    expect_revert(start(&mut w), &no_reply);

    let price = reply(w.protocol_def(), w.stable_def, Q64 * 9 / 4, NOW);
    store(&mut w, "other", FIXED, &price);
    let other = borsh::to_vec(&probe(&mut w, "other")).expect("encodes");
    store(&mut w, "feed", VIA, &[other, price].concat());
    let start = EngineMsg::StartSurplus {
        config: w.config.account_id,
        nonce: 0,
        now_ms: NOW,
    };
    let mut actors = w.system_actors(&start);
    actors.push(probe(&mut w, "other"));
    let sent = w.chain.send(w.config, &actors, &[], &start);
    invariants::check(&w);
    expect_revert(sent, "engine: BadMessage");
}

/// The feed is an actor: an account and its program. A price stored at the right account under
/// another program than the one the config names is never read.
#[test]
fn a_price_under_another_program_at_the_feed_s_account_is_not_read() {
    let mut w = World::bare();
    let feed = probe(&mut w, "feed");
    let named = Actor::new(feed.account_id, w.oracle.program_account_id);
    let args = World::collateral_args();
    let standard = ext(REF_SCALE_STANDARD);
    w.init_system_with_ext(params(), Some(named), args, RiskArgs::legacy(), standard);
    fund_buffer(&mut w);
    let price = reply(w.protocol_def(), w.stable_def, Q64 * 9 / 4, NOW);
    store(&mut w, "feed", FIXED, &price);
    expect_revert(start(&mut w), NOT_OUR_MESSAGE);
}

/// Each source is asked in one format. A feed named with the other's refuses the read, so the
/// operation fails instead of taking a number at the wrong scale; the admin's `SetEngineParams`
/// moves the config from one source and format to the other.
#[test]
fn a_feed_can_be_switched_between_the_two_formats() {
    let set = |w: &mut World, oracle, scale| {
        let msg = w.set_engine_params_msg_ext(params(), ext(scale), Some(oracle));
        let key = w.admin_key.clone();
        w.send_engine(w.admin, &[&key], &msg)
            .expect("the admin changes the feed");
        invariants::check(w);
    };
    let mut w = world(0);
    let price = reply(w.protocol_def(), w.stable_def, Q64 * 9 / 4, NOW);
    store(&mut w, "feed", FIXED, &price);
    expect_revert(start(&mut w), "price_probe: BadMessage");

    let feed = probe(&mut w, "feed");
    let own = w.new_ref_oracle("own-feed");
    set(&mut w, own, REF_SCALE_STANDARD);
    w.set_ref_price(19 * RAY / 10, NOW);
    expect_revert(start(&mut w), NOT_OUR_MESSAGE);

    set(&mut w, own, 0);
    start(&mut w).expect("our own oracle in its own format");
    assert_eq!(w.surplus_state(0).ref_ray, 19 * RAY / 10);
    w.take_surplus(0, 1_000, u128::MAX).expect("sold out");
    invariants::check(&w);
    assert!(!w.accounting_state().surplus_live, "{TAKER} took the lot");

    set(&mut w, feed, REF_SCALE_STANDARD);
    let later = NOW + World::engine_params().surplus_delay_ms + SLACK_MS;
    w.set_now_ms(later);
    let price = reply(w.protocol_def(), w.stable_def, Q64 * 9 / 4, later);
    store(&mut w, "feed", FIXED, &price);
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, 1_500);
    w.start_surplus(1).expect("the standard feed in its format");
    invariants::check(&w);
    assert_eq!(w.surplus_state(1).ref_ray, 9 * RAY / 4);
}
