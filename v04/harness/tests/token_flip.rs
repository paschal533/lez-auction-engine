//! Plan 16 step 3: the engine on upstream's token (ADR-089). What the flip changed on chain, each
//! as a test:
//!
//! - F1: a payment is pulled into an engine holding of the expected definition and burnt there,
//!   so a holding of a worthless token pays nothing: the token refuses the credit
//!   (`recipient holds another token`) for a bid's debt part, a bid's penalty part, a debt take
//!   and a surplus take.
//! - F2: the engine holding a payment is credited to is always declared by the transaction.
//! - F3 / D1: the protocol token's first holding signs `Init`; with no genesis it is the admin's
//!   own token actor, left an empty protocol holding.
//! - The buffer, the protocol sink, each auction vault and each surplus vault are holdings the
//!   engine initialises; a recipient the engine pays must be initialised by its owner.
//! - R9: the engine mints through the config's own token actor `(K, T)`, which keeps no state.

use engine_core::{
    msg::{EngineMsg, ProtocolGenesis},
    state::AuctionState,
};
use harness::{
    Key, World,
    bidding::Bidder,
    expect_revert, invariants,
    system::{TAKER, TAKER_GENESIS},
    world::RAY,
};
use lee::{AccountId, Actor};
use upstream_token_core::{Message, TokenHolding};

const COLLATERAL: u128 = 500_000;
const DEBT: u128 = 600_000;
const PENALTY: u128 = 60_000;
/// The keeper reward at price 0.5 is 25 (bid.rs).
const LOT: u128 = COLLATERAL - 25;
const FUNDS: u128 = 1_000_000;
const JUNK_SUPPLY: u128 = 1_000_000;
/// The chain time of every scenario, ms.
const T: u64 = 1_000_000;
/// The taker's stablecoin in the debt scenario.
const TAKER_STABLE: u128 = 1_000;
const ANOTHER_TOKEN: &str = "recipient holds another token";
const NO_HOLDING: &str = "recipient has no token holding; initialize it first";

/// bid.rs's world: 500_000 / 600_000 liquidated as auction 0 at price 0.5, and a funded bidder.
fn liquidated() -> (World, AccountId, Bidder) {
    let (mut w, position) = unsafe_world();
    w.liquidate(position, 0).expect("the keeper liquidates");
    let bidder = w.fund_bidder("bidder", FUNDS);
    invariants::check(&w);
    (w, position, bidder)
}

fn unsafe_world() -> (World, AccountId) {
    let mut w = World::new_at(RAY / 2);
    w.set_now_ms(T);
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.set_price(RAY / 2);
    (w, position)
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

/// A worthless token whose whole supply is in the account of the fresh signer `label`: the
/// signer's key, its account (the junk holding) and the junk definition.
fn junk_holder(w: &mut World, label: &str) -> (Key, AccountId, AccountId) {
    let (def_key, definition) = w.chain.key(&format!("{label}-junk-definition"));
    let (key, account) = w.chain.key(label);
    w.chain.fund(definition, 1);
    w.chain.fund(account, 1);
    let at = Actor::new(definition, w.token);
    let create = Message::NewDefinition {
        name: "junk".to_owned(),
        total_supply: JUNK_SUPPLY,
        mint_authority: None,
        holding: account,
    };
    w.chain
        .send(
            at,
            &[at, Actor::new(account, w.token)],
            &[&def_key, &key],
            &create,
        )
        .expect("the junk token is created");
    (key, account, definition)
}

fn auction(w: &World, position: AccountId) -> AuctionState {
    w.chain
        .raw_state(w.auction(position, 0))
        .and_then(|bytes| AuctionState::decode(&bytes))
        .expect("an auction")
}

fn holding(w: &World, account: AccountId) -> Option<TokenHolding> {
    w.token_holding(account)
}

/// A bid of up to `max_debt_in` on auction 0 of `position`, paid from the junk holding and
/// asking for the collateral in the real bidder's collateral holding. Asserts it is refused by
/// the token and that nothing moved.
fn assert_junk_bid_is_refused(w: &mut World, position: AccountId, bidder: &Bidder, max: u128) {
    let (junk_key, junk, junk_def) = junk_holder(w, "junk-bidder");
    let (sdef, cdef) = (w.stable_def, w.collateral_def);
    let vault = w.vault(position, 0).account_id;
    let before = (
        auction(w, position),
        w.supply(sdef),
        w.supply(junk_def),
        w.balance(vault, cdef),
        w.stable_balance(w.buffer().account_id),
        w.collateral_balance(bidder.account),
    );
    let msg = w.bid_msg_to((junk, bidder.account), position, 0, (max, 0), T);
    let mut actors = w.bid_actors_to((junk, bidder.account), position, 0);
    actors.push(Actor::new(junk_def, w.token));
    let root = w.collateral;

    expect_revert(
        w.chain.send(root, &actors, &[&junk_key], &msg),
        ANOTHER_TOKEN,
    );

    let after = (
        auction(w, position),
        w.supply(sdef),
        w.supply(junk_def),
        w.balance(vault, cdef),
        w.stable_balance(w.buffer().account_id),
        w.collateral_balance(bidder.account),
    );
    assert_eq!(after, before, "a refused bid moves nothing");
    assert_eq!(w.balance(junk, junk_def), JUNK_SUPPLY);
    invariants::check(w);
}

/// Case 1 (F1): the debt part of a bid cannot be paid in another token.
#[test]
fn a_bid_paid_from_a_holding_of_another_token_is_refused() {
    let (mut w, position, bidder) = liquidated();
    assert_junk_bid_is_refused(&mut w, position, &bidder, 100_000);
}

/// Case 2 (F1, F2): nor can the penalty part, once the debt is raised and nothing is burnt. The
/// buffer's pin is then the engine's `InitializeHolding`.
#[test]
fn a_penalty_only_bid_paid_from_a_holding_of_another_token_is_refused() {
    let (mut w, position, bidder) = liquidated();
    w.bid(&bidder, position, 0, (DEBT, 0))
        .expect("the debt is raised");
    let a = auction(&w, position);
    assert_eq!((a.debt_raised, a.penalty_raised), (DEBT, 0));

    assert_junk_bid_is_refused(&mut w, position, &bidder, PENALTY);

    // Control: the same penalty-only bid in stablecoin settles the auction.
    w.bid(&bidder, position, 0, (PENALTY, 0))
        .expect("the penalty is paid in stablecoin");
    assert_eq!(auction(&w, position).penalty_raised, PENALTY);
    assert_eq!(w.stable_balance(w.buffer().account_id), PENALTY);
    invariants::check(&w);
}

/// Case 3 (F1): a debt take paid from a holding of another token is refused; nothing is booked
/// and nothing is minted.
#[test]
fn a_debt_take_paid_from_a_holding_of_another_token_is_refused() {
    let mut w = system_world();
    let unbacked = w.book_shortfall();
    w.start_debt(0).expect("the debt auction starts");
    let (junk_key, junk, junk_def) = junk_holder(&mut w, "junk-taker");
    let (pdef, taker) = (w.protocol_def(), w.chain.key(TAKER).1);
    let msg = EngineMsg::TakeDebt {
        taker: junk,
        protocol_to: taker,
        config: w.config.account_id,
        nonce: 0,
        amount_coin: 500,
        min_protocol_out: 0,
        now_ms: T,
    };
    let mut actors = w.system_actors(&msg);
    actors.push(Actor::new(junk_def, w.token));
    let root = w.config;

    expect_revert(
        w.chain.send(root, &actors, &[&junk_key], &msg),
        ANOTHER_TOKEN,
    );

    assert_eq!(w.accounting_state().unbacked_debt, unbacked);
    assert_eq!(w.supply(pdef), TAKER_GENESIS, "nothing is minted");
    assert_eq!(w.supply(junk_def), JUNK_SUPPLY, "nothing is burnt");
    assert_eq!(w.balance(junk, junk_def), JUNK_SUPPLY);
    assert_eq!(w.debt_state(0).lot_left, 500);
    invariants::check(&w);
}

/// Case 4 (F1): a surplus take is paid in the protocol token. A holding of another token, or of
/// the stablecoin itself, buys nothing: the protocol sink refuses the credit.
#[test]
fn a_surplus_take_paid_from_a_holding_of_another_token_is_refused() {
    let mut w = system_world();
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, 1_500);
    w.start_surplus(0).expect("the surplus auction starts");
    let (junk_key, junk, junk_def) = junk_holder(&mut w, "junk-taker");
    let rich = w.fund_bidder("stable-taker", FUNDS);
    let (pdef, sdef) = (w.protocol_def(), w.stable_def);
    let vault = w.surplus_vault(0).account_id;
    let taker = w.chain.key(TAKER).1;
    let coin_to = w.holding_account(taker, sdef);
    let stable_supply = w.supply(sdef);

    for (payer, key, definition) in [(junk, &junk_key, junk_def), (rich.account, &rich.key, sdef)] {
        let msg = EngineMsg::TakeSurplus {
            taker: payer,
            coin_to,
            config: w.config.account_id,
            nonce: 0,
            amount_coin: 500,
            max_protocol_in: u128::MAX,
            now_ms: T,
        };
        let mut actors = w.system_actors(&msg);
        actors.push(Actor::new(definition, w.token));
        let root = w.config;

        expect_revert(w.chain.send(root, &actors, &[key], &msg), ANOTHER_TOKEN);

        assert_eq!(w.stable_balance(vault), 500, "the lot stays in the vault");
        assert_eq!(w.surplus_state(0).lot_left, 500);
        assert_eq!(w.supply(pdef), TAKER_GENESIS);
        assert_eq!(w.balance(coin_to, sdef), 0);
        invariants::check(&w);
    }
    assert_eq!(w.supply(junk_def), JUNK_SUPPLY);
    assert_eq!(w.supply(sdef), stable_supply);
    assert_eq!(w.stable_balance(rich.account), FUNDS);
}

/// Case 5 (F2): the buffer is sent a sync message by every bid that pays it, so a transaction
/// that does not declare it cannot apply, and the payer is not debited.
#[test]
fn a_bid_that_does_not_declare_the_buffer_is_refused() {
    let (mut w, position, bidder) = liquidated();
    let supply = w.supply(w.stable_def);
    let before = auction(&w, position);
    let msg = w.bid_msg(bidder.account, position, 0, (100_000, 0), T);
    let buffer = w.buffer();
    let actors: Vec<Actor> = w
        .bid_actors(bidder.account, position, 0)
        .into_iter()
        .filter(|actor| *actor != buffer)
        .collect();
    let root = w.collateral;

    expect_revert(
        w.chain.send(root, &actors, &[&bidder.key], &msg),
        &format!("UndeclaredActor {{ actor: {buffer:?} }}"),
    );

    assert_eq!(auction(&w, position), before);
    assert_eq!(w.stable_balance(bidder.account), FUNDS);
    assert_eq!(w.supply(w.stable_def), supply);
    invariants::check(&w);
}

/// Case 6 (F3): the token writes the protocol token's first holding only if that holding
/// authorises, and the engine cannot authorise an account it merely names: a genesis recipient
/// that did not sign `Init` refuses it.
#[test]
fn init_whose_genesis_recipient_did_not_sign_is_refused() {
    let mut w = World::bare();
    let (_, recipient) = w.chain.key("genesis-recipient");
    w.chain.fund(recipient, 1);
    let genesis = ProtocolGenesis {
        to: recipient,
        supply: TAKER_GENESIS,
    };
    let init = w.init_msg_full(World::engine_params(), None, Some(genesis));
    let actors = w.proxy_actors(w.admin, &init);
    let root = Actor::new(w.admin, w.engine);
    let admin_key = w.admin_key.clone();

    expect_revert(
        w.chain.send(root, &actors, &[&admin_key], &init),
        "holding account must authorize its initialization",
    );

    assert_eq!(w.chain.raw_state(w.config), None, "no config");
    assert_eq!(w.try_supply(w.protocol_def()), None, "no protocol token");
    assert_eq!(holding(&w, recipient), None);

    // Control: the same `Init` signed by the recipient too applies.
    w.send_engine(w.admin, &[&admin_key], &init)
        .expect("the recipient signs");
    assert_eq!(
        holding(&w, recipient),
        Some(TokenHolding {
            definition_id: w.protocol_def(),
            balance: TAKER_GENESIS,
        })
    );
}

/// Case 7 (D1): with no genesis the admin's own token actor is the first holding, left empty.
#[test]
fn init_without_a_genesis_leaves_the_admin_an_empty_protocol_holding() {
    let w = World::new();
    let pdef = w.protocol_def();

    assert_eq!(
        holding(&w, w.admin),
        Some(TokenHolding {
            definition_id: pdef,
            balance: 0,
        })
    );
    assert_eq!(w.supply(pdef), 0);
    assert_eq!(w.mint_authority(pdef), Some(w.config.account_id));
    invariants::check(&w);
}

/// The consequence of D1: an admin whose own account already holds another token under `T`
/// cannot `Init` without a genesis, since one account holds one token.
#[test]
fn init_without_a_genesis_is_refused_for_an_admin_that_holds_another_token() {
    let mut w = World::bare();
    let (admin, cdef) = (w.admin, w.collateral_def);
    w.ensure_holding(admin, cdef);
    let (key, init) = (w.admin_key.clone(), w.init_msg());

    expect_revert(
        w.send_engine(admin, &[&key], &init),
        "holding account must be empty",
    );

    assert_eq!(w.chain.raw_state(w.config), None, "no config");
    assert_eq!(w.try_supply(w.protocol_def()), None, "no protocol token");
    assert_eq!(
        holding(&w, admin).map(|held| held.definition_id),
        Some(cdef)
    );
}

/// Case 8: `Init` initialises the buffer for the stablecoin and the protocol sink for the
/// protocol token; the mint authority `(K, T)` is only ever spoken through and has no state.
#[test]
fn init_initialises_the_buffer_and_the_protocol_sink() {
    let w = World::new();
    let (sdef, pdef) = (w.stable_def, w.protocol_def());

    assert_eq!(
        holding(&w, w.buffer().account_id),
        Some(TokenHolding {
            definition_id: sdef,
            balance: 0,
        })
    );
    assert_eq!(
        holding(&w, w.protocol_sink().account_id),
        Some(TokenHolding {
            definition_id: pdef,
            balance: 0,
        })
    );
    let mint_authority = Actor::new(w.config.account_id, w.token);
    assert_eq!(w.chain.raw_state(mint_authority), None);
}

/// Case 9: `Liquidate` initialises the auction vault as a collateral holding before the host
/// pays it; it then holds exactly the booked lot.
#[test]
fn liquidate_initialises_the_vault_with_the_booked_lot() {
    let (mut w, position) = unsafe_world();
    let vault = w.vault(position, 0).account_id;
    assert_eq!(holding(&w, vault), None, "no vault before the auction");

    w.liquidate(position, 0).expect("the keeper liquidates");

    assert_eq!(
        holding(&w, vault),
        Some(TokenHolding {
            definition_id: w.collateral_def,
            balance: LOT,
        })
    );
    assert_eq!(w.collateral_balance(w.keeper), 25, "the reward");
    invariants::check(&w);
}

/// Case 10 (F4): the keeper is the account that signs, and its reward is paid to its own token
/// actor, which must be a collateral holding already.
#[test]
fn liquidate_by_a_signer_with_no_collateral_holding_is_refused() {
    let (mut w, position) = unsafe_world();
    let (key, stranger) = w.chain.key("stranger");
    w.chain.fund(stranger, 1);
    let msg = w.liquidate_msg(position, 0, T);
    let (keeper_holding, own) = (
        w.holding(w.keeper, w.collateral_def),
        Actor::new(stranger, w.token),
    );
    let root = Actor::new(stranger, w.engine);
    let actors: Vec<Actor> = std::iter::once(root)
        .chain(w.liquidate_actors(position, 0))
        .map(|actor| if actor == keeper_holding { own } else { actor })
        .collect();
    let host_vault = w.host_vault(position).account_id;

    expect_revert(w.chain.send(root, &actors, &[&key], &msg), NO_HOLDING);

    assert_eq!(
        w.chain.raw_state(w.auction(position, 0)),
        None,
        "no auction"
    );
    assert_eq!(holding(&w, w.vault(position, 0).account_id), None);
    assert_eq!(w.collateral_balance(host_vault), COLLATERAL);
    invariants::check(&w);

    // Control: once the signer has initialised a collateral holding the same message applies.
    w.ensure_holding(stranger, w.collateral_def);
    w.chain
        .send(root, &actors, &[&key], &msg)
        .expect("a keeper with a collateral holding liquidates");
    assert_eq!(w.collateral_balance(stranger), 25);
}

/// Case 11: the collateral a bid buys goes to the holding the bid names, which its owner must
/// have initialised; otherwise the whole bid is refused and the bidder is not debited.
#[test]
fn a_bid_to_an_uninitialised_collateral_holding_is_refused() {
    let (mut w, position, bidder) = liquidated();
    let (_, stranger) = w.chain.key("stranger");
    w.chain.fund(stranger, 1);
    let supply = w.supply(w.stable_def);
    let before = auction(&w, position);

    expect_revert(
        w.bid_to(&bidder, stranger, position, 0, (100_000, 0)),
        NO_HOLDING,
    );

    assert_eq!(auction(&w, position), before);
    assert_eq!(w.stable_balance(bidder.account), FUNDS, "not debited");
    assert_eq!(w.supply(w.stable_def), supply, "nothing is burnt");
    assert_eq!(w.collateral_balance(w.vault(position, 0).account_id), LOT);
    invariants::check(&w);
}

/// Case 12 (R9): a debt take pulls the stablecoin into the buffer and burns it there, then mints
/// through `(K, T)` under the config's seed; that actor still has no state afterwards.
#[test]
fn a_debt_take_burns_in_the_buffer_and_mints_through_the_configs_token_actor() {
    let mut w = system_world();
    w.book_shortfall();
    w.fund_bidder(TAKER, TAKER_STABLE);
    w.start_debt(0).expect("the debt auction starts");
    let (sdef, pdef) = (w.stable_def, w.protocol_def());
    let taker = w.chain.key(TAKER).1;
    let buffer = w.buffer().account_id;
    let (stable_supply, buffer_before) = (w.supply(sdef), w.stable_balance(buffer));

    w.take_debt(0, 500, 250).expect("the taker takes the lot");

    assert_eq!(w.supply(sdef), stable_supply - 500, "the coin is burnt");
    assert_eq!(w.stable_balance(buffer), buffer_before, "none stays");
    assert_eq!(w.stable_balance(taker), TAKER_STABLE - 500);
    assert_eq!(w.supply(pdef), TAKER_GENESIS + 250);
    assert_eq!(w.balance(taker, pdef), TAKER_GENESIS + 250);
    let mint_authority = Actor::new(w.config.account_id, w.token);
    assert_eq!(w.chain.raw_state(mint_authority), None);
    invariants::check(&w);
}

/// Case 13: a surplus take pulls the protocol tokens into the protocol sink and burns them
/// there; the sink is empty again and the supply is down by what was paid.
#[test]
fn a_surplus_take_burns_in_the_protocol_sink() {
    let mut w = system_world();
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, 1_500);
    w.start_surplus(0).expect("the surplus auction starts");
    let (sdef, pdef) = (w.stable_def, w.protocol_def());
    let taker = w.chain.key(TAKER).1;
    let sink = w.protocol_sink().account_id;

    // ceil(ceil(500 x 1.05) / 2) = 263 tokens for the 500-coin lot (surplus.rs).
    w.take_surplus(0, 500, 263)
        .expect("the taker takes the lot");

    assert_eq!(
        holding(&w, sink),
        Some(TokenHolding {
            definition_id: pdef,
            balance: 0,
        })
    );
    assert_eq!(w.supply(pdef), TAKER_GENESIS - 263);
    assert_eq!(w.balance(taker, pdef), TAKER_GENESIS - 263);
    assert_eq!(
        w.balance(taker, sdef),
        500,
        "the coin, in the taker's stablecoin holding"
    );
    assert_eq!(w.stable_balance(w.surplus_vault(0).account_id), 0);
    invariants::check(&w);
}
