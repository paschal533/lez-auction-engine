//! Plan 16 step 3, review of stage B: the engine's own holdings and the recipients it pays, on
//! upstream's token (ADR-089). `token_flip.rs` shows what the flip changed; this file is the
//! negatives around custody.
//!
//! - An engine holding named as the payer (the buffer, an auction vault, the protocol sink, a
//!   surplus vault) pays nothing: the engine lends a payer's grant only if the root holds it, and
//!   a seed never authorises a message the engine addressed as a payer's debit.
//! - The pin rule (F2): a penalty-only bid and a `CloseSurplus` that returns something both send
//!   the buffer a sync message, so leaving the buffer undeclared refuses them.
//! - A custody account that was funded with native money before the engine initialised it is
//!   still no holding: it cannot be paid, and the engine initialises it as usual.
//! - A recipient that was never initialised refuses the whole transaction (`TakeSurplus.coin_to`,
//!   `ClaimLeftover.to`, the host's `GenerateDebt.to`).
//! - A junk-token bid against a buffer that already holds penalties reverts whole.

use engine_core::{msg::EngineMsg, state::AuctionState};
use harness::{
    Key, World,
    bidding::Bidder,
    expect_revert, invariants,
    system::{TAKER, TAKER_GENESIS},
    world::RAY,
};
use lee::{AccountId, Actor};
use mock_host_core::{HostMsg, Position};
use upstream_token_core::{Message, TokenHolding};

const COLLATERAL: u128 = 500_000;
const DEBT: u128 = 600_000;
const PENALTY: u128 = 60_000;
const TARGET: u128 = DEBT + PENALTY;
/// The keeper reward at price 0.5 is 25 (bid.rs).
const LOT: u128 = COLLATERAL - 25;
const FUNDS: u128 = 1_000_000;
const JUNK_SUPPLY: u128 = 1_000_000;
/// The chain time of every scenario, ms.
const T: u64 = 1_000_000;
/// What a test puts into an engine holding so that a theft would show.
const BAIT: u128 = 200_000;
/// The protocol tokens the taker donates to the protocol sink for the same purpose.
const SINK_BAIT: u128 = 1_000;
const UNAUTHORIZED: &str = "sender holding must authorize the transfer";
const ANOTHER_TOKEN: &str = "recipient holds another token";
const NO_HOLDING: &str = "recipient has no token holding; initialize it first";

/// bid.rs's world: 500_000 / 600_000 liquidated as auction 0 at price 0.5, and a funded bidder.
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

/// The surplus and debt world: the protocol token enabled, its genesis with the taker.
fn system_world() -> World {
    let mut w = World::with_system(auction_engine_params::args::EngineParamsArgs {
        protocol_token_enabled: true,
        ..World::engine_params()
    });
    w.set_now_ms(T);
    invariants::check(&w);
    w
}

fn auction(w: &World, position: AccountId) -> AuctionState {
    w.chain
        .raw_state(w.auction(position, 0))
        .and_then(|bytes| AuctionState::decode(&bytes))
        .expect("an auction")
}

/// LEZ's refusal of a message to `actor` when the transaction does not declare it.
fn undeclared(actor: Actor) -> String {
    format!("UndeclaredActor {{ actor: {actor:?} }}")
}

/// `actors` without repeats, in order (an engine holding named as the payer is already in the
/// list as itself).
fn distinct(actors: Vec<Actor>) -> Vec<Actor> {
    let mut kept: Vec<Actor> = Vec::new();
    for actor in actors {
        if !kept.contains(&actor) {
            kept.push(actor);
        }
    }
    kept
}

/// The token states of `accounts` and the supplies of `definitions`: what a refused payment
/// must leave as it was.
fn snapshot(
    w: &World,
    accounts: &[AccountId],
    definitions: &[AccountId],
) -> (Vec<Option<TokenHolding>>, Vec<u128>) {
    (
        accounts.iter().map(|a| w.token_holding(*a)).collect(),
        definitions.iter().map(|d| w.supply(*d)).collect(),
    )
}

/// A fresh signer with an empty collateral holding in its own account: the attacker a bid from
/// an engine holding would pay.
fn collateral_holder(w: &mut World, label: &str) -> (Key, AccountId) {
    let (key, account) = w.chain.key(label);
    w.chain.fund(account, 1);
    w.ensure_holding(account, w.collateral_def);
    (key, account)
}

/// A bid of `max_debt_in` on auction 0 of `position` that names the engine holding `payer` as
/// the bidder and the attacker as the recipient, signed by the attacker. It must be refused by
/// the token, and nothing may move.
fn assert_bid_from_engine_holding_is_refused(
    w: &mut World,
    position: AccountId,
    payer: AccountId,
    max_debt_in: u128,
) {
    let (key, attacker) = collateral_holder(w, "attacker");
    let (sdef, cdef) = (w.stable_def, w.collateral_def);
    let watched = [
        w.buffer().account_id,
        w.vault(position, 0).account_id,
        attacker,
    ];
    let before = (auction(w, position), snapshot(w, &watched, &[sdef, cdef]));
    let msg = w.bid_msg_to((payer, attacker), position, 0, (max_debt_in, 0), T);
    let actors = distinct(w.bid_actors_to((payer, attacker), position, 0));
    let root = w.collateral;

    expect_revert(w.chain.send(root, &actors, &[&key], &msg), UNAUTHORIZED);

    let after = (auction(w, position), snapshot(w, &watched, &[sdef, cdef]));
    assert_eq!(after, before, "a refused bid moves nothing");
    invariants::check(w);
}

/// Item 1: the buffer named as the bidder, with a debt part. The buffer holds stablecoin and the
/// engine debits and burns it under its own seed, but only on the messages it addresses to the
/// buffer as the buffer: the payer's debit carries the payer's grant, which the root does not
/// hold.
#[test]
fn a_bid_that_names_the_buffer_as_its_bidder_is_refused() {
    let (mut w, position, _) = liquidated();
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, BAIT);

    assert_bid_from_engine_holding_is_refused(&mut w, position, buffer, 100_000);
}

/// Item 1: the same once only the penalty is left, where the engine first sends the buffer its
/// seeded `InitializeHolding` (the pin). That seed does not authorise the debit that follows.
#[test]
fn a_penalty_only_bid_that_names_the_buffer_as_its_bidder_is_refused() {
    let (mut w, position, bidder) = liquidated();
    w.bid(&bidder, position, 0, (DEBT, 0))
        .expect("the debt is raised");
    let a = auction(&w, position);
    assert_eq!((a.debt_raised, a.penalty_raised), (DEBT, 0));
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, PENALTY);

    assert_bid_from_engine_holding_is_refused(&mut w, position, buffer, PENALTY);
}

/// Item 1: the auction's own vault named as the bidder.
#[test]
fn a_bid_that_names_the_auction_vault_as_its_bidder_is_refused() {
    let (mut w, position, _) = liquidated();
    let vault = w.vault(position, 0).account_id;

    assert_bid_from_engine_holding_is_refused(&mut w, position, vault, 100_000);
}

/// Item 1: the buffer named as the taker of a debt auction, signed by the real taker, who would
/// be minted the protocol tokens.
#[test]
fn a_debt_take_that_names_the_buffer_as_its_taker_is_refused() {
    let mut w = system_world();
    let unbacked = w.book_shortfall();
    w.start_debt(0).expect("the debt auction starts");
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, BAIT);
    let (key, taker) = w.chain.key(TAKER);
    let (sdef, pdef) = (w.stable_def, w.protocol_def());
    let before = snapshot(&w, &[buffer, taker], &[sdef, pdef]);
    let msg = EngineMsg::TakeDebt {
        taker: buffer,
        protocol_to: taker,
        config: w.config.account_id,
        nonce: 0,
        amount_coin: 500,
        min_protocol_out: 0,
        now_ms: T,
    };
    let actors = distinct(w.system_actors(&msg));
    let root = w.config;

    expect_revert(w.chain.send(root, &actors, &[&key], &msg), UNAUTHORIZED);

    assert_eq!(snapshot(&w, &[buffer, taker], &[sdef, pdef]), before);
    assert_eq!(w.accounting_state().unbacked_debt, unbacked);
    assert_eq!(w.debt_state(0).lot_left, 500);
    invariants::check(&w);
}

/// A live surplus auction of 500 and the accounts a surplus take touches: the protocol sink,
/// the surplus vault, the taker's stablecoin holding.
fn surplus_world() -> (World, [AccountId; 3]) {
    let mut w = system_world();
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, 1_500);
    w.start_surplus(0).expect("the surplus auction starts");
    let taker = w.chain.key(TAKER).1;
    let accounts = [
        w.protocol_sink().account_id,
        w.surplus_vault(0).account_id,
        w.holding_account(taker, w.stable_def),
    ];
    (w, accounts)
}

/// A surplus take of the whole lot that names the engine holding `payer` as the taker, signed
/// by the real taker, whose stablecoin holding would be paid. Refused; nothing moves.
fn assert_surplus_take_from_engine_holding_is_refused(
    w: &mut World,
    watched: [AccountId; 3],
    payer: AccountId,
) {
    let (key, _) = w.chain.key(TAKER);
    let (sdef, pdef) = (w.stable_def, w.protocol_def());
    let before = snapshot(w, &watched, &[sdef, pdef]);
    let msg = EngineMsg::TakeSurplus {
        taker: payer,
        coin_to: watched[2],
        config: w.config.account_id,
        nonce: 0,
        amount_coin: 500,
        max_protocol_in: u128::MAX,
        now_ms: T,
    };
    let actors = distinct(w.system_actors(&msg));
    let root = w.config;

    expect_revert(w.chain.send(root, &actors, &[&key], &msg), UNAUTHORIZED);

    assert_eq!(snapshot(w, &watched, &[sdef, pdef]), before);
    assert_eq!(w.surplus_state(0).lot_left, 500);
    invariants::check(w);
}

/// Item 1: the protocol sink named as the taker of a surplus auction. The sink is normally
/// empty; the taker first donates to it so that there is something to take.
#[test]
fn a_surplus_take_that_names_the_protocol_sink_as_its_taker_is_refused() {
    let (mut w, watched) = surplus_world();
    let taker = w.chain.key(TAKER).1;
    let pdef = w.protocol_def();
    w.transfer(taker, pdef, watched[0], SINK_BAIT)
        .expect("the taker donates to the sink");

    assert_surplus_take_from_engine_holding_is_refused(&mut w, watched, watched[0]);
}

/// Item 1: the surplus auction's own vault named as its taker.
#[test]
fn a_surplus_take_that_names_the_surplus_vault_as_its_taker_is_refused() {
    let (mut w, watched) = surplus_world();

    assert_surplus_take_from_engine_holding_is_refused(&mut w, watched, watched[1]);
}

/// Item 2 (F2): a penalty-only bid burns nothing, so the buffer's pin is the engine's seeded
/// `InitializeHolding`; a transaction that does not declare the buffer is refused naming it.
#[test]
fn a_penalty_only_bid_that_does_not_declare_the_buffer_is_refused() {
    let (mut w, position, bidder) = liquidated();
    w.bid(&bidder, position, 0, (DEBT, 0))
        .expect("the debt is raised");
    let before = auction(&w, position);
    assert_eq!((before.debt_raised, before.penalty_raised), (DEBT, 0));
    let (paid, supply) = (w.stable_balance(bidder.account), w.supply(w.stable_def));
    let msg = w.bid_msg(bidder.account, position, 0, (PENALTY, 0), T);
    let buffer = w.buffer();
    let actors: Vec<Actor> = w
        .bid_actors(bidder.account, position, 0)
        .into_iter()
        .filter(|actor| *actor != buffer)
        .collect();
    let root = w.collateral;

    expect_revert(
        w.chain.send(root, &actors, &[&bidder.key], &msg),
        &undeclared(buffer),
    );

    assert_eq!(auction(&w, position), before);
    assert_eq!(w.stable_balance(bidder.account), paid);
    assert_eq!(w.supply(w.stable_def), supply);
    invariants::check(&w);
}

/// Item 2 (F2): a `CloseSurplus` that returns something sends the buffer its pin before the
/// transfer back; without the buffer declared it is refused naming it and the lot stays.
#[test]
fn a_close_surplus_that_does_not_declare_the_buffer_is_refused() {
    /// `EngineParamsArgs::defaults_for_tests().system_ttl_ms`.
    const TTL: u64 = 14_400_000;
    let (mut w, watched) = surplus_world();
    w.set_now_ms(T + TTL);
    let msg = EngineMsg::CloseSurplus {
        config: w.config.account_id,
        nonce: 0,
        now_ms: T + TTL,
    };
    let buffer = w.buffer();
    let buffer_before = w.stable_balance(buffer.account_id);
    let actors: Vec<Actor> = w
        .system_actors(&msg)
        .into_iter()
        .filter(|actor| *actor != buffer)
        .collect();
    let root = w.config;

    expect_revert(w.chain.send(root, &actors, &[], &msg), &undeclared(buffer));

    assert_eq!(w.stable_balance(watched[1]), 500, "the lot stays");
    assert_eq!(w.stable_balance(buffer.account_id), buffer_before);
    invariants::check(&w);

    // Control: with the buffer declared the same close returns the lot.
    w.close_surplus(0).expect("the close returns the lot");
    assert_eq!(w.stable_balance(watched[1]), 0);
    assert_eq!(w.stable_balance(buffer.account_id), buffer_before + 500);
    invariants::check(&w);
}

/// Item 4: the predictable surplus vault of nonce 0, given native money before the auction
/// starts. The account then exists, so the transaction is admitted, but it is still no holding:
/// the token refuses the stablecoin. The start initialises it and moves exactly the lot.
#[test]
fn a_funded_future_surplus_vault_cannot_be_paid_and_is_initialised_by_the_start() {
    let mut w = system_world();
    let (vault, sdef) = (w.surplus_vault(0), w.stable_def);
    w.chain.fund(vault.account_id, 1);
    let donor = w.fund_bidder("early-donor", 7);

    let sent = w.transfer(donor.account, sdef, vault.account_id, 7);
    expect_revert(sent, NO_HOLDING);

    assert_eq!(w.chain.raw_state(vault), None, "still no holding");
    assert_eq!(w.stable_balance(donor.account), 7);
    invariants::check(&w);
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, 1_500);
    w.start_surplus(0).expect("the surplus auction starts");
    assert_eq!(
        w.token_holding(vault.account_id),
        Some(TokenHolding {
            definition_id: sdef,
            balance: 500,
        }),
        "the lot only"
    );
    invariants::check(&w);
}

/// Item 4: the same for an auction vault funded before `Liquidate`.
#[test]
fn a_funded_future_auction_vault_cannot_be_paid_and_is_initialised_by_the_liquidation() {
    let mut w = World::new_at(RAY / 2);
    w.set_now_ms(T);
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.set_price(RAY / 2);
    let (vault, cdef) = (w.vault(position, 0), w.collateral_def);
    w.chain.fund(vault.account_id, 1);
    let whale_before = w.collateral_balance(w.whale);

    let sent = w.transfer(w.whale, cdef, vault.account_id, 7);
    expect_revert(sent, NO_HOLDING);

    assert_eq!(w.chain.raw_state(vault), None, "still no holding");
    assert_eq!(w.collateral_balance(w.whale), whale_before);
    w.liquidate(position, 0).expect("the keeper liquidates");
    assert_eq!(
        w.token_holding(vault.account_id),
        Some(TokenHolding {
            definition_id: cdef,
            balance: LOT,
        }),
        "the booked lot only"
    );
    invariants::check(&w);
}

/// Item 5: a surplus take whose `coin_to` was never initialised is refused whole: the taker's
/// protocol tokens are not burnt and the lot stays.
#[test]
fn a_surplus_take_to_an_uninitialised_holding_is_refused() {
    let (mut w, watched) = surplus_world();
    let (_, stranger) = w.chain.key("stranger");
    w.chain.fund(stranger, 1);
    let taker = w.chain.key(TAKER).1;
    let pdef = w.protocol_def();
    let before = snapshot(&w, &watched, &[w.stable_def, pdef]);

    expect_revert(w.take_surplus_to(stranger, 0, 500, 263), NO_HOLDING);

    assert_eq!(snapshot(&w, &watched, &[w.stable_def, pdef]), before);
    assert_eq!(w.balance(taker, pdef), TAKER_GENESIS, "nothing was paid");
    assert_eq!(w.token_holding(stranger), None);
    assert_eq!(w.surplus_state(0).lot_left, 500);
    invariants::check(&w);
}

/// Item 5: a leftover claimed for a holding that was never initialised is refused and stays in
/// the vault, claimable.
#[test]
fn a_claim_to_an_uninitialised_holding_is_refused() {
    let (mut w, position, bidder) = liquidated();
    w.bid(&bidder, position, 0, (TARGET, 0))
        .expect("the bid settles the auction");
    let vault = w.vault(position, 0).account_id;
    let leftover = w.collateral_balance(vault);
    assert!(leftover > 0, "a leftover to claim");
    let (_, stranger) = w.chain.key("stranger");
    w.chain.fund(stranger, 1);
    let before = auction(&w, position);

    expect_revert(w.claim_to(position, 0, stranger), NO_HOLDING);

    assert_eq!(auction(&w, position), before);
    assert_eq!(w.collateral_balance(vault), leftover);
    assert_eq!(w.token_holding(stranger), None);
    invariants::check(&w);

    // Control: the owner's own holding is paid the same leftover.
    let owner = w.owner_of(position).account;
    let owned = w.collateral_balance(owner);
    w.claim(position, 0).expect("the owner claims");
    assert_eq!(w.collateral_balance(owner), owned + leftover);
    assert_eq!(w.collateral_balance(vault), 0);
}

/// Item 5: the mock host mints generated debt to the holding the message names; one that was
/// never initialised refuses the whole message, and the position's debt does not grow.
#[test]
fn generated_debt_for_an_uninitialised_holding_is_refused() {
    let mut w = World::new();
    w.set_now_ms(T);
    let (key, owner, position) = w.open_position("owner", 10_000, 1_000);
    let (_, stranger) = w.chain.key("stranger");
    w.chain.fund(stranger, 1);
    let debt = |w: &World| {
        w.chain
            .raw_state(Actor::new(position, w.host_prog))
            .and_then(|bytes| Position::decode(&bytes))
            .expect("a position")
            .normalized_debt
    };
    let (debt_before, supply) = (debt(&w), w.supply(w.stable_def));
    let generate = HostMsg::Proxy {
        params: w.params.account_id,
        message: Box::new(HostMsg::GenerateDebt {
            normalized_debt: 10,
            to: stranger,
        }),
    };
    let proxy = Actor::new(owner, w.host_prog);
    let actors = [
        proxy,
        w.params,
        Actor::new(position, w.host_prog),
        w.mint_authority_actor(),
        Actor::new(w.stable_def, w.token),
        Actor::new(stranger, w.token),
    ];

    expect_revert(w.chain.send(proxy, &actors, &[&key], &generate), NO_HOLDING);

    assert_eq!(debt(&w), debt_before, "no debt was added");
    assert_eq!(w.supply(w.stable_def), supply, "nothing was minted");
    assert_eq!(w.token_holding(stranger), None);
}

/// Item 5: a debt take of nothing is refused by the engine before any token moves.
#[test]
fn a_zero_debt_take_is_refused() {
    let mut w = system_world();
    let unbacked = w.book_shortfall();
    w.fund_bidder(TAKER, 1_000);
    w.start_debt(0).expect("the debt auction starts");
    let taker = w.chain.key(TAKER).1;
    let (sdef, pdef) = (w.stable_def, w.protocol_def());
    let paying = w.holding_account(taker, sdef);
    let before = snapshot(&w, &[paying, taker], &[sdef, pdef]);

    expect_revert(
        w.take_debt(0, 0, 0),
        &engine_core::check::fail_text(auction_engine_params::EngineError::ZeroFill),
    );

    assert_eq!(snapshot(&w, &[paying, taker], &[sdef, pdef]), before);
    assert_eq!(w.accounting_state().unbacked_debt, unbacked);
    assert_eq!(w.debt_state(0).lot_left, 500);
    invariants::check(&w);
}

/// Item 6: a bid with a debt part, paid in a worthless token, against a buffer that already
/// holds penalties. The engine would burn the debt part from the buffer right after the pull;
/// the pull's credit is refused (the buffer holds the stablecoin), so the whole bid reverts and
/// the penalties are not burnt in the junk's place.
#[test]
fn a_junk_bid_against_a_buffer_that_holds_penalties_burns_none_of_them() {
    let (mut w, first, bidder) = liquidated();
    w.bid(&bidder, first, 0, (TARGET, 0))
        .expect("the first auction settles");
    let buffer = w.buffer().account_id;
    assert_eq!(
        w.stable_balance(buffer),
        PENALTY,
        "the buffer holds penalties"
    );
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.set_price(RAY / 2);
    w.liquidate(position, 0).expect("the keeper liquidates");

    let (def_key, junk_def) = w.chain.key("junk-definition");
    let (junk_key, junk) = w.chain.key("junk-bidder");
    w.chain.fund(junk_def, 1);
    w.chain.fund(junk, 1);
    let at = Actor::new(junk_def, w.token);
    let create = Message::NewDefinition {
        name: "junk".to_owned(),
        total_supply: JUNK_SUPPLY,
        mint_authority: None,
        holding: junk,
    };
    w.chain
        .send(
            at,
            &[at, Actor::new(junk, w.token)],
            &[&def_key, &junk_key],
            &create,
        )
        .expect("the junk token is created");
    let (sdef, cdef) = (w.stable_def, w.collateral_def);
    let recipient = w.holding_account(bidder.account, cdef);
    let watched = [buffer, w.vault(position, 0).account_id, junk, recipient];
    let before = (
        auction(&w, position),
        snapshot(&w, &watched, &[sdef, cdef, junk_def]),
    );
    let msg = w.bid_msg_to((junk, bidder.account), position, 0, (100_000, 0), T);
    let mut actors = w.bid_actors_to((junk, bidder.account), position, 0);
    actors.push(at);
    let root = w.collateral;

    expect_revert(
        w.chain.send(root, &actors, &[&junk_key], &msg),
        ANOTHER_TOKEN,
    );

    let after = (
        auction(&w, position),
        snapshot(&w, &watched, &[sdef, cdef, junk_def]),
    );
    assert_eq!(after, before, "the refused bid moves and burns nothing");
    assert_eq!(w.stable_balance(buffer), PENALTY);
    invariants::check(&w);
}
