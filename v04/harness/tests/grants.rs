//! Signer authority by explicit grants (ADR-084, rulings R13-6, R13-6a, R13-8). On LEZ v0.4.1 the
//! root holds a grant only over each declared actor marked `Authority::Signer`, and a message
//! carries exactly the grants its sender attaches. The engine lends a payer's token actor
//! `(payer, T)` to the hops that end in its debit, and nothing else:
//!
//! - a bid or a take whose payer did not mark its token actor is refused by the token
//!   (upstream's token: `sender holding must authorize the transfer`) and moves nothing; marking only the token actor is enough;
//! - a bid cannot spend another signer's holding;
//! - no grant reaches the host or the oracle (`grant_probe` stand-ins panic `probe: authorized`
//!   on any delivery that carries one);
//! - a `Signer` mark on an account that does not sign is refused before execution;
//! - each debit at `(payer, T)` carries exactly `{(payer, T)}` even when the payer also marked its
//!   engine proxy `(payer, E)` (a `token_probe` stand-in as `T` records the grants it receives).

use auction_engine_params::{EngineError, args::EngineParamsArgs};
use engine_core::{check::fail_text, msg::EngineMsg};
use harness::{
    Key, World,
    bidding::Bidder,
    expect_revert, invariants,
    system::{TAKER, TAKER_GENESIS},
    token_probe::debits_seen,
    world::RAY,
};
use lee::{AccountId, Actor, Authority, error::LeeError};
use lee_core::program::TransactionEvent;

const COLLATERAL: u128 = 500_000;
const DEBT: u128 = 600_000;
/// The bids pay the whole target (bid.rs numbers: price 0.5, discount 2 %).
const TARGET: u128 = 660_000;
const PENALTY: u128 = TARGET - DEBT;
/// floor(660_000 × 0.5 / 0.98).
const OUT_TARGET: u128 = 336_734;
const FUNDS: u128 = 1_000_000;
/// The chain time of the liquidation, the bids and the takes, ms.
const T: u64 = 1_000_000;
/// The taker's stablecoin in the debt world, minted by the host.
const TAKER_STABLE: u128 = 1_000;
/// Upstream's token refusing the pull out of the payer's holding (ADR-089; our token said
/// `token: Unauthorized`).
const UNAUTHORIZED: &str = "sender holding must authorize the transfer";
/// S10 §3 (R13-8): the pre-execution refusal of a `Signer` mark its account does not sign for.
const UNSIGNED_MARK: &str = "carries signer authority its account does not sign for";

type Sent = Result<Vec<TransactionEvent>, LeeError>;

/// bid.rs's `liquidated_world`: 500_000 / 600_000 liquidated as auction 0 at price 0.5, at `T`.
fn liquidated() -> (World, AccountId, Bidder) {
    let mut w = World::new_at(RAY / 2);
    w.set_now_ms(T);
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.set_price(RAY / 2);
    w.liquidate(position, 0).expect("the keeper liquidates");
    let bidder = w.fund_bidder("bidder", FUNDS);
    invariants::check(&w);
    (w, position, bidder)
}

/// Each of `actors` marked `Signer` exactly when `signer` holds it.
fn marks(actors: &[Actor], signer: impl Fn(Actor) -> bool) -> Vec<(Actor, Authority)> {
    actors
        .iter()
        .map(|actor| {
            let authority = if signer(*actor) {
                Authority::Signer
            } else {
                Authority::None
            };
            (*actor, authority)
        })
        .collect()
}

/// The raw states of `actors`.
fn states(w: &World, actors: &[Actor]) -> Vec<Option<Vec<u8>>> {
    actors
        .iter()
        .map(|actor| w.chain.raw_state(*actor))
        .collect()
}

/// `bidder`'s whole-target bid on auction 0 of `position`, declaring the bid's actors and
/// `extra`, signed by `signers`, with exactly the `signed` actors marked `Signer`.
fn bid_marked(
    w: &mut World,
    (bidder, position): (AccountId, AccountId),
    extra: &[Actor],
    signers: &[&Key],
    signed: &[Actor],
) -> Sent {
    let msg = w.bid_msg(bidder, position, 0, (TARGET, OUT_TARGET), w.now_ms);
    let mut actors = w.bid_actors(bidder, position, 0);
    actors.extend_from_slice(extra);
    let marked = marks(&actors, |actor| signed.contains(&actor));
    let root = w.collateral;
    w.chain.send_marked(root, &marked, signers, &msg)
}

/// Asserts `sent` reverted with `needle` and left every one of `actors` as `before`.
fn refused(w: &World, sent: Sent, needle: &str, actors: &[Actor], before: &[Option<Vec<u8>>]) {
    expect_revert(sent, needle);
    assert!(w.chain.changed_actors().is_empty());
    assert_eq!(states(w, actors), before, "nothing moves");
}

/// Asserts the whole-target fill moved exactly bid.rs's amounts from `bidder`'s balances
/// `(stable, collateral, buffer)` before.
fn settled(w: &World, bidder: AccountId, (stable, collateral, buffer): (u128, u128, u128)) {
    let paid = (
        stable.checked_sub(TARGET),
        collateral.checked_add(OUT_TARGET),
        buffer.checked_add(PENALTY),
    );
    let now = (
        w.stable_balance(bidder),
        w.collateral_balance(bidder),
        w.stable_balance(w.buffer().account_id),
    );
    assert_eq!((Some(now.0), Some(now.1), Some(now.2)), paid);
    invariants::check(w);
}

fn balances(w: &World, bidder: AccountId) -> (u128, u128, u128) {
    (
        w.stable_balance(bidder),
        w.collateral_balance(bidder),
        w.stable_balance(w.buffer().account_id),
    )
}

#[test]
fn a_bid_without_the_bidders_token_grant_moves_nothing() {
    let (mut w, position, bidder) = liquidated();
    let actors = w.bid_actors(bidder.account, position, 0);
    let before = states(&w, &actors);
    let sent = bid_marked(&mut w, (bidder.account, position), &[], &[&bidder.key], &[]);
    refused(&w, sent, UNAUTHORIZED, &actors, &before);
}

#[test]
fn a_bid_with_only_the_token_grant_settles() {
    let (mut w, position, bidder) = liquidated();
    let (proxy, token) = (
        Actor::new(bidder.account, w.engine),
        Actor::new(bidder.account, w.token),
    );
    let before = balances(&w, bidder.account);
    let sent = bid_marked(
        &mut w,
        (bidder.account, position),
        &[proxy],
        &[&bidder.key],
        &[token],
    );
    sent.expect("the token grant alone pays");
    settled(&w, bidder.account, before);
}

/// R13-6a: what the engine lends is the payer's token actor. The engine proxy `(bidder, E)` marked
/// `Signer` does not pay on its own (refused by the token), and with both marked the bid settles
/// exactly as with the token grant alone. No fixture observes the grant set the token actor
/// receives without a token stand-in, so this is the weaker property: the proxy's grant is not
/// what authorises the debit.
#[test]
fn the_token_debit_carries_only_the_payers_token_grant() {
    let (mut w, position, bidder) = liquidated();
    let (proxy, token) = (
        Actor::new(bidder.account, w.engine),
        Actor::new(bidder.account, w.token),
    );
    let mut declared = w.bid_actors(bidder.account, position, 0);
    declared.push(proxy);
    let before = states(&w, &declared);
    let key = bidder.key.clone();
    let sent = bid_marked(
        &mut w,
        (bidder.account, position),
        &[proxy],
        &[&key],
        &[proxy],
    );
    refused(&w, sent, UNAUTHORIZED, &declared, &before);

    let before = balances(&w, bidder.account);
    let sent = bid_marked(
        &mut w,
        (bidder.account, position),
        &[proxy],
        &[&key],
        &[proxy, token],
    );
    sent.expect("the proxy and token grants both marked");
    settled(&w, bidder.account, before);
}

#[test]
fn a_bid_cannot_spend_another_signers_holding() {
    let (mut w, position, a) = liquidated();
    let b = w.fund_bidder("bidder-b", FUNDS);
    let a_token = Actor::new(a.account, w.token);
    let mut declared = w.bid_actors(b.account, position, 0);
    declared.extend([
        a_token,
        w.holding(a.account, w.stable_def),
        w.holding(a.account, w.collateral_def),
    ]);
    let before = states(&w, &declared);
    let sent = bid_marked(
        &mut w,
        (b.account, position),
        &[a_token],
        &[&a.key, &b.key],
        &[a_token],
    );
    refused(&w, sent, UNAUTHORIZED, &declared, &before);
}

/// R13-8: a `Signer` mark on the bidder's token actor without the bidder's signature is refused
/// before execution.
#[test]
fn a_signer_mark_on_an_account_that_does_not_sign_is_refused() {
    let (mut w, position, bidder) = liquidated();
    let token = Actor::new(bidder.account, w.token);
    let actors = w.bid_actors(bidder.account, position, 0);
    let before = states(&w, &actors);
    let sent = bid_marked(&mut w, (bidder.account, position), &[], &[], &[token]);
    refused(&w, sent, UNSIGNED_MARK, &actors, &before);
}

/// The world's engine parameters with the protocol token enabled, at `T`.
fn system_world() -> World {
    let mut w = World::with_system(EngineParamsArgs {
        protocol_token_enabled: true,
        ..World::engine_params()
    });
    w.set_now_ms(T);
    w
}

/// The `"taker"` sends the take `msg` at its config, signing (its paying holding signs too when
/// it is a derived account); the paying holding's token actor marked `Signer` only if `mark`.
fn take_marked(w: &mut World, msg: &EngineMsg, mark: bool) -> Sent {
    let taker = w.chain.key(TAKER).1;
    if !w.chain.account_exists(taker) {
        w.chain.fund(taker, 1);
    }
    let (EngineMsg::TakeSurplus { taker: payer, .. } | EngineMsg::TakeDebt { taker: payer, .. }) =
        msg
    else {
        panic!("a take");
    };
    let token = Actor::new(*payer, w.token);
    let actors = w.system_actors(msg);
    assert!(actors.contains(&token), "the payer's holding is declared");
    let marked = marks(&actors, |actor| mark && actor == token);
    let root = *actors.first().expect("the root config");
    let keys = w.system_signers(msg, TAKER);
    let signers: Vec<&Key> = keys.iter().collect();
    w.chain.send_marked(root, &marked, &signers, msg)
}

/// A take refused without the taker's token grant, then settled with it.
fn take_twice(w: &mut World, msg: &EngineMsg) {
    let actors = w.system_actors(msg);
    let before = states(w, &actors);
    let sent = take_marked(w, msg, false);
    refused(w, sent, UNAUTHORIZED, &actors, &before);
    let sent = take_marked(w, msg, true);
    sent.expect("the taker's token grant pays");
    invariants::check(w);
}

#[test]
fn a_taker_pays_only_with_its_own_grant() {
    // Surplus (surplus.rs numbers): a 500 lot for ceil(525 / 2) = 263 protocol tokens.
    let mut w = system_world();
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, 1_500);
    w.start_surplus(0).expect("starts");
    let taker = w.chain.key(TAKER).1;
    // The taker's account is its protocol holding; its stablecoin is in a derived account.
    let take = EngineMsg::TakeSurplus {
        taker,
        coin_to: w.holding_account(taker, w.stable_def),
        config: w.config.account_id,
        nonce: 0,
        amount_coin: 500,
        max_protocol_in: 263,
        now_ms: T,
    };
    take_twice(&mut w, &take);
    assert_eq!(w.balance(taker, w.protocol_def()), TAKER_GENESIS - 263);
    assert_eq!(w.stable_balance(taker), 500);

    // Debt (debt.rs numbers): the 500 lot for 250 protocol tokens, burning 500 stablecoin.
    let mut w = system_world();
    w.book_shortfall();
    w.fund_bidder(TAKER, TAKER_STABLE);
    w.start_debt(0).expect("starts");
    let take = EngineMsg::TakeDebt {
        taker: w.holding_account(taker, w.stable_def),
        protocol_to: taker,
        config: w.config.account_id,
        nonce: 0,
        amount_coin: 500,
        min_protocol_out: 250,
        now_ms: T,
    };
    take_twice(&mut w, &take);
    assert_eq!(w.balance(taker, w.protocol_def()), TAKER_GENESIS + 250);
    assert_eq!(w.stable_balance(taker), TAKER_STABLE - 500);
}

/// Every actor of `account` the probe tests declare beyond a message's own: its engine proxy, its
/// token actor and its actor at the probe program, so a signer marks all of them.
fn all_of(w: &World, account: AccountId) -> [Actor; 3] {
    [
        Actor::new(account, w.engine),
        Actor::new(account, w.token),
        Actor::new(account, w.chain.program("grant_probe")),
    ]
}

/// `actors` and `extra`, without duplicates.
fn with_extra(mut actors: Vec<Actor>, extra: &[Actor]) -> Vec<Actor> {
    for actor in extra {
        if !actors.contains(actor) {
            actors.push(*actor);
        }
    }
    actors
}

#[test]
fn no_grant_reaches_the_host_or_the_oracle() {
    // The oracle is a probe; the real host reads it too (ADR-028). The keeper and the bidder sign
    // and mark every one of their actors `Signer`; both conversations apply.
    let mut w = World::with_probe_oracle(RAY / 2);
    w.set_now_ms(T);
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.set_probe_price(RAY / 2);
    let liquidate = w.liquidate_msg(position, 0, T);
    let keeper = (w.keeper, w.keeper_key.clone());
    let actors = with_extra(w.proxy_actors(keeper.0, &liquidate), &all_of(&w, keeper.0));
    let root = Actor::new(keeper.0, w.engine);
    w.chain
        .send(root, &actors, &[&keeper.1], &liquidate)
        .expect("the liquidation reads the probe oracle without a grant");
    let bidder = w.fund_bidder("bidder", FUNDS);
    let before = balances(&w, bidder.account);
    let bid = w.bid_msg(bidder.account, position, 0, (TARGET, OUT_TARGET), T);
    let actors = with_extra(
        w.bid_actors(bidder.account, position, 0),
        &all_of(&w, bidder.account),
    );
    let root = w.collateral;
    w.chain
        .send(root, &actors, &[&bidder.key], &bid)
        .expect("the bid reads the probe oracle without a grant");
    settled(&w, bidder.account, before);

    // The host is a probe that never seizes: each conversation ends with the engine's own
    // refusal after the host's deliveries, not with `probe: authorized`.
    let (mut w, probe) = World::with_probe_host();
    let position = AccountId::new([7; 32]);
    let liquidate = w.liquidate_msg(position, 0, w.now_ms);
    let actors = with_extra(
        vec![
            root_of(&w, w.keeper),
            w.collateral,
            probe.host,
            w.oracle,
            w.chain.clock(),
            w.config,
            w.record(position),
            w.auction(position, 0),
            // The config initialises the vault (asking the collateral definition) before it
            // messages the host.
            w.vault_of(w.config.account_id, position),
            Actor::new(w.collateral_def, w.token),
            probe.target,
        ],
        &all_of(&w, w.keeper),
    );
    let keeper_key = w.keeper_key.clone();
    let root = root_of(&w, w.keeper);
    expect_revert(
        w.chain.send(root, &actors, &[&keeper_key], &liquidate),
        &fail_text(EngineError::NotAuctioning),
    );
    let (bidder_key, bidder) = w.chain.key("bidder");
    w.chain.fund(bidder, 1);
    let bid = w.bid_msg(bidder, position, 0, (TARGET, OUT_TARGET), w.now_ms);
    let actors = with_extra(
        vec![
            w.collateral,
            probe.host,
            w.oracle,
            w.chain.clock(),
            w.auction(position, 0),
        ],
        &all_of(&w, bidder),
    );
    let root = w.collateral;
    expect_revert(
        w.chain.send(root, &actors, &[&bidder_key], &bid),
        &fail_text(EngineError::WrongAccount("auction")),
    );
}

/// The engine proxy `(account, E)`.
fn root_of(w: &World, account: AccountId) -> Actor {
    Actor::new(account, w.engine)
}

/// Engine parameters with the protocol token enabled.
fn protocol_params() -> EngineParamsArgs {
    EngineParamsArgs {
        protocol_token_enabled: true,
        ..World::engine_params()
    }
}

/// A token-stand-in world (`World::bare_token_probe`) initialised with `params`, at `T`.
fn probe_world(redemption_price_ray: u128, params: EngineParamsArgs) -> World {
    let mut w = World::bare_token_probe(redemption_price_ray);
    w.init_token_probe(params);
    w.set_now_ms(T);
    w
}

/// The keeper liquidates `position` as auction 0 at `T` (missing accounts funded).
fn probe_liquidate(w: &mut World, position: AccountId) {
    let liquidate = w.liquidate_msg(position, 0, T);
    let actors = w.proxy_actors(w.keeper, &liquidate);
    let (root, key) = (root_of(w, w.keeper), w.keeper_key.clone());
    w.send_funded(root, &actors, &[&key], &liquidate)
        .expect("the keeper liquidates against the token stand-in");
}

/// The `"taker"` signs the system root `msg`, declaring its engine proxy too, so the root holds
/// grants over both `(taker, E)` and `(taker, T)`. Returns the taker's token actor.
fn probe_take(w: &mut World, msg: &EngineMsg) -> Actor {
    let (key, taker) = w.chain.key(TAKER);
    let actors = with_extra(w.system_actors(msg), &[root_of(w, taker)]);
    let root = w.config;
    w.send_funded(root, &actors, &[&key], msg)
        .expect("the take applies against the token stand-in");
    Actor::new(taker, w.token)
}

/// R13-6a at the bid's debits, on upstream's token (ADR-089): with the bidder's proxy and token
/// actor both marked, the one `Transfer` at `(bidder, T)` (the whole payment, into the buffer)
/// carries exactly `{(bidder, T)}`, and the `Burn` of the debt part is at the buffer, carrying
/// exactly the buffer's own grant (its seed), never the bidder's. The collateral actor lends both
/// grants on (`lend`); the auction must narrow (`lend_actor`).
#[test]
fn a_bids_debits_carry_only_the_bidders_token_grant() {
    let mut w = probe_world(RAY / 2, World::engine_params());
    let position = w.open_probe_position("owner", COLLATERAL, DEBT);
    w.set_price(RAY / 2);
    let vault = w.vault(position, 0).account_id;
    let cdef = w.collateral_def;
    w.seed_holding(vault, cdef, COLLATERAL);
    probe_liquidate(&mut w, position);
    let (bidder_key, bidder) = w.chain.key("bidder");
    let actors = with_extra(w.bid_actors(bidder, position, 0), &[root_of(&w, bidder)]);
    let bid = w.bid_msg(bidder, position, 0, (TARGET, OUT_TARGET), T);
    let root = w.collateral;
    w.send_funded(root, &actors, &[&bidder_key], &bid)
        .expect("the bid applies against the token stand-in");
    let token = Actor::new(bidder, w.token);
    assert_eq!(
        debits_seen(&w, token),
        vec![vec![token]],
        "the payment Transfer carries exactly the bidder's token grant"
    );
    let buffer = w.buffer();
    assert_eq!(
        debits_seen(&w, buffer),
        vec![vec![buffer]],
        "the Burn is at the buffer, under the buffer's own grant only"
    );
}

/// R13-6a at the surplus take's payment (surplus.rs numbers: a 500 lot for 263 tokens): the
/// taker's `Transfer` into the protocol sink carries the taker's grant; the `Burn` is the sink's.
#[test]
fn a_surplus_takes_payment_carries_only_the_takers_token_grant() {
    let mut w = probe_world(RAY, protocol_params());
    let (buffer, sdef) = (w.buffer().account_id, w.stable_def);
    w.seed_holding(buffer, sdef, 1_500);
    let config = w.config.account_id;
    let start = EngineMsg::StartSurplus {
        config,
        nonce: 0,
        now_ms: T,
    };
    let actors = w.system_actors(&start);
    let root = w.config;
    w.send_funded(root, &actors, &[], &start)
        .expect("the surplus auction starts");
    let take = EngineMsg::TakeSurplus {
        taker: w.chain.key(TAKER).1,
        coin_to: w.chain.key(TAKER).1,
        config,
        nonce: 0,
        amount_coin: 500,
        max_protocol_in: 263,
        now_ms: T,
    };
    let token = probe_take(&mut w, &take);
    assert_eq!(debits_seen(&w, token), vec![vec![token]]);
    // The burn is at the protocol sink, under the sink's own grant only.
    let sink = w.protocol_sink();
    assert!(
        debits_seen(&w, sink)
            .iter()
            .all(|grants| grants == &vec![sink])
    );
    assert_eq!(debits_seen(&w, sink).len(), 1);
}

/// R13-6a at the debt take's payment (debt.rs numbers: Plan 5's lot-3 shortfall, a 500 lot for
/// 250 tokens): the taker's `Transfer` into the buffer carries the taker's grant; the `Burn` is at
/// the buffer, under the buffer's own grant only.
#[test]
fn a_debt_takes_payment_carries_only_the_takers_token_grant() {
    let mut w = probe_world(RAY, protocol_params());
    let position = w.open_probe_position("short", 3, 10_000);
    w.set_price(RAY);
    probe_liquidate(&mut w, position);
    let settle = w.settle_empty_msg(position, 0);
    let actors = w.settle_empty_actors(position, 0);
    let root = w.config;
    w.send_funded(root, &actors, &[], &settle)
        .expect("the empty lot settles as a shortfall");
    let config = w.config.account_id;
    let start = EngineMsg::StartDebt {
        config,
        nonce: 0,
        now_ms: T,
    };
    let actors = w.system_actors(&start);
    w.send_funded(root, &actors, &[], &start)
        .expect("the debt auction starts");
    let take = EngineMsg::TakeDebt {
        taker: w.chain.key(TAKER).1,
        protocol_to: w.chain.key(TAKER).1,
        config,
        nonce: 0,
        amount_coin: 500,
        min_protocol_out: 250,
        now_ms: T,
    };
    let token = probe_take(&mut w, &take);
    assert_eq!(debits_seen(&w, token), vec![vec![token]]);
    let buffer = w.buffer();
    assert_eq!(
        debits_seen(&w, buffer),
        vec![vec![buffer]],
        "the Burn is at the buffer, under the buffer's own grant only"
    );
}
