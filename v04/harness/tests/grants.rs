//! Signer authority by explicit grants (ADR-084, rulings R13-6, R13-6a, R13-8). On LEZ v0.4.1 the
//! root holds a grant only over each declared actor marked `Authority::Signer`, and a message
//! carries exactly the grants its sender attaches. The engine lends a payer's token actor
//! `(payer, T)` to the hops that end in its debit, and nothing else:
//!
//! - a bid or a take whose payer did not mark its token actor is refused by the token
//!   (`token: Unauthorized`) and moves nothing; marking only the token actor is enough;
//! - a bid cannot spend another signer's holding;
//! - no grant reaches the host or the oracle (`grant_probe` stand-ins panic `probe: authorized`
//!   on any delivery that carries one);
//! - a `Signer` mark on an account that does not sign is refused before execution.

use auction_engine_params::{EngineError, args::EngineParamsArgs};
use engine_core::{check::fail_text, msg::EngineMsg};
use harness::{
    Key, World,
    bidding::Bidder,
    expect_revert, invariants,
    system::{TAKER, TAKER_GENESIS},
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
const UNAUTHORIZED: &str = "token: Unauthorized";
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

/// The `"taker"` sends the take `msg` at its config, signing; its token actor marked `Signer`
/// only if `mark`.
fn take_marked(w: &mut World, msg: &EngineMsg, mark: bool) -> Sent {
    let (key, taker) = w.chain.key(TAKER);
    if !w.chain.account_exists(taker) {
        w.chain.fund(taker, 1);
    }
    let token = Actor::new(taker, w.token);
    let actors = w.system_actors(msg);
    let marked = marks(&actors, |actor| mark && actor == token);
    let root = *actors.first().expect("the root config");
    w.chain.send_marked(root, &marked, &[&key], msg)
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
    let take = EngineMsg::TakeSurplus {
        taker,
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
        taker,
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
