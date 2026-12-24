//! Plan 16 step 5, task 5: upstream's stablecoin with the hook patches, and upstream's oracle,
//! build inside our harness and run on its chain, and what they put on the wire is what
//! `engine_core::upstream` reads and writes. No engine actor takes part: a relay actor stands in
//! for the liquidation engine, sending the bytes the engine would send.

use borsh::BorshDeserialize;
use engine_core::{
    msg::EngineMsg,
    upstream::{self, EngineHead, OraclePrice},
};
use harness::{expect_revert, world::Forward};
use lee::{AccountId, Actor};
use lee_core::program::StateReply;
use stablecoin_core::{StablecoinState, liquidation::nominal_debt_rounded_up};
use twap_oracle_core::{
    Message as OracleMessage, PriceReply, compute_oracle_price_account_pda,
    compute_price_observations_pda,
};
use upstream_host_tests::{Q64, RAY, Setup, T0, UpstreamWorld};

const COLLATERAL: u128 = 300_000;
const DEBT: u128 = 100_000;
const DAY_MS: u64 = 86_400_000;
/// About 100 % a year, the top of upstream's band.
const FEE_PER_MS: u128 = RAY + 21_965_000_000_000_000;
/// The TWAP window of the oracle test, ms (upstream's own test window).
const WINDOW_MS: u64 = 2_048_000;

/// The relay actor on `label`'s account: it forwards a root message and keeps the last message
/// another actor sent it.
fn relay_actor(w: &mut UpstreamWorld, label: &str) -> Actor {
    let (_, account) = w.signer(label);
    Actor::new(account, w.relay)
}

/// What the relay actor was last sent.
fn inbox(w: &UpstreamWorld, relay: Actor) -> Vec<u8> {
    w.chain.raw_state(relay).unwrap_or_default()
}

/// The relay actor reads `target` with the raw `message` and returns the reply it was sent.
fn read_through(w: &mut UpstreamWorld, target: Actor, message: &[u8]) -> Vec<u8> {
    let relay = relay_actor(w, "reader");
    let forward = Forward {
        to: target,
        message: message.to_vec(),
    };
    w.chain
        .send(relay, &[relay, target], &[], &forward)
        .expect("the read is answered");
    inbox(w, relay)
}

/// A custody holding of the collateral on `label`'s account.
fn custody(w: &mut UpstreamWorld, label: &str) -> AccountId {
    let (key, account) = w.signer(label);
    w.initialize_holding(&key, w.collateral_def);
    account
}

/// The relay actor `liquidator` asks `owner`'s position for a seizure with the engine's own
/// request bytes, the report coming back to itself.
fn seize_through(
    w: &mut UpstreamWorld,
    liquidator: Actor,
    owner: AccountId,
    custody: AccountId,
    (max_debt, min_remainder): (u128, u128),
) -> upstream_host_tests::Sent {
    let position = w.stable.at(owner);
    let request = upstream::liquidate_position(custody, liquidator, max_debt, min_remainder);
    let mut actors = vec![liquidator, position, w.stable.engine()];
    actors.extend(w.stable.accrual_actors(w.chain.clock()));
    actors.push(w.at_token(w.stable.vault(owner)));
    actors.push(w.at_token(custody));
    let forward = Forward {
        to: position,
        message: request,
    };
    w.chain.send(liquidator, &actors, &[], &forward)
}

#[test]
fn the_stablecoin_initialises_and_a_position_opens_on_our_chain() {
    let mut w = UpstreamWorld::bare();
    let owner = w.open_position("owner", COLLATERAL, DEBT);

    let engine = w.stable_engine();
    assert_eq!(engine.parameters.token_program_id, w.token);
    assert_eq!(
        engine.parameters.stablecoin_definition_id,
        w.stable.definition()
    );
    assert_eq!(engine.parameters.collateral_definition_id, w.collateral_def);
    assert_eq!(engine.fee.total_normalized_debt, DEBT);
    assert_eq!(engine.pending, None);
    assert_eq!(engine.liquidation_engine, None);
    let position = w.position(owner.account).expect("a position");
    assert_eq!(
        (position.collateral_amount, position.normalized_debt_amount),
        (COLLATERAL, DEBT)
    );
    assert_eq!(w.balance(w.stable.vault(owner.account)), COLLATERAL);
    assert_eq!(w.balance(owner.coins), DEBT);
}

/// The token every other test of this workspace runs on is the one the stablecoin is built
/// against here: same program bytes, same image id (plan risk R4).
#[test]
fn the_token_is_the_one_the_main_workspace_pins() {
    assert_eq!(
        harness::image_ids::deployed_guest_image_ids()[0],
        ("token", upstream_token_methods::TOKEN_ID)
    );
}

/// `ReadState` at the stablecoin's engine actor answers with a `StateReply` whose state our
/// mirror reads as upstream's own decode does, field by field.
#[test]
fn the_engine_state_read_decodes_as_upstream_decodes_it() {
    let mut w = UpstreamWorld::bare_with(Setup {
        fee_per_ms: FEE_PER_MS,
        ..Setup::default()
    });
    w.open_position("owner", COLLATERAL, DEBT);
    let host = w.stable.engine();
    let reply = read_through(&mut w, host, &upstream::READ_STATE);
    let reply = StateReply::try_from_slice(&reply).expect("a StateReply");

    let ours = EngineHead::decode(reply.state.as_ref()).expect("the head decodes");
    let Some(StablecoinState::Engine(theirs)) = StablecoinState::decode(reply.state.as_ref())
    else {
        panic!("upstream reads an engine state")
    };
    assert_eq!(theirs, w.stable_engine(), "the reply is the stored state");
    let (p, q) = (&ours.parameters, &theirs.parameters);
    assert_eq!(p.token_program_id, q.token_program_id);
    assert_eq!(p.stablecoin_definition_id, q.stablecoin_definition_id);
    assert_eq!(p.collateral_definition_id, q.collateral_definition_id);
    assert_eq!(p.market_price_oracle_id, w.oracle.account_id);
    assert_eq!(
        p.market_price_oracle_program_id,
        w.oracle.program_account_id
    );
    assert_eq!(p.stability_fee_per_millisecond, FEE_PER_MS);
    assert_eq!(
        p.minimum_collateralization_ratio,
        q.minimum_collateralization_ratio
    );
    assert_eq!(ours.fee.total_normalized_debt, DEBT);
    assert_eq!(ours.fee.last_accrued_at, theirs.fee.last_accrued_at);
    assert_eq!(
        ours.redemption.redemption_price_at_last_update,
        theirs.redemption.redemption_price_at_last_update
    );
    assert_eq!(
        ours.redemption.last_updated_at,
        theirs.redemption.last_updated_at
    );
}

/// A position's actor answers the same read with a position, which is not a host state.
#[test]
fn a_position_read_is_not_an_engine_state() {
    let mut w = UpstreamWorld::bare();
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    let position = w.stable.at(owner.account);
    let reply = read_through(&mut w, position, &upstream::READ_STATE);
    let reply = StateReply::try_from_slice(&reply).expect("a StateReply");
    assert_eq!(EngineHead::decode(reply.state.as_ref()), None);
}

/// The price source answers `ReadPrice` with exactly a `PriceReply`, which our mirror reads.
#[test]
fn the_price_source_answers_the_standard_read() {
    let mut w = UpstreamWorld::bare();
    let quote = w.quote(Q64 * 3 / 2);
    w.publish(quote.clone());
    let oracle = w.oracle;
    let reply = read_through(&mut w, oracle, &upstream::READ_PRICE);
    assert_eq!(reply.len(), 136);
    let ours = OraclePrice::decode(&reply).expect("a price");
    assert_eq!(
        (
            ours.base_asset,
            ours.quote_asset,
            ours.price,
            ours.timestamp
        ),
        (
            quote.base_asset,
            quote.quote_asset,
            quote.price,
            quote.timestamp
        )
    );
}

/// The real TWAP oracle, with a key as its price source: straight after the price actor is
/// created its `PriceReply` decodes with our mirror as with upstream's type (plan risk R11).
#[test]
fn the_real_twap_oracle_answers_with_a_price_our_mirror_reads() {
    let mut w = UpstreamWorld::bare();
    let twap = w.chain.program("twap_oracle");
    let (source_key, source) = w.signer("price-source");
    let tick = Actor::new(source, twap);
    let create = OracleMessage::CreateCurrentTickAccount {
        initial_price: Q64 * 2,
    };
    w.chain
        .send(tick, &[tick], &[&source_key], &create)
        .expect("the current-tick actor is created");
    let price = Actor::new(
        compute_oracle_price_account_pda(twap, source, WINDOW_MS),
        twap,
    );
    let observations = Actor::new(
        compute_price_observations_pda(twap, source, WINDOW_MS),
        twap,
    );
    let open = OracleMessage::CreatePriceAccounts {
        window_duration: WINDOW_MS,
        base_asset: w.stable.definition(),
        quote_asset: w.collateral_def,
    };
    let actors = [tick, w.chain.clock(), observations, price];
    w.chain
        .send(tick, &actors, &[&source_key], &open)
        .expect("the window opens");

    let reply = read_through(&mut w, price, &upstream::READ_PRICE);
    let theirs = PriceReply::try_from_slice(&reply)
        .expect("upstream's reply")
        .price;
    let ours = OraclePrice::decode(&reply).expect("our mirror reads it");
    assert_eq!(ours.base_asset, w.stable.definition());
    assert_eq!(ours.quote_asset, w.collateral_def);
    assert_eq!(ours.price, theirs.price);
    assert_eq!(ours.timestamp, T0);
    assert_eq!(ours.source_id, theirs.source_id);
    assert_eq!(ours.confidence_interval, 0);
    // The oracle quantises to ticks of 0.01 %: 2.0 comes back within one tick.
    let reading = upstream::reading(&ours, w.stable.definition(), w.collateral_def)
        .expect("the pair is the stablecoin's");
    assert!(reading.price_raw.abs_diff(2 * RAY) <= 2 * RAY / 10_000);
}

/// Hook 2 through LEZ as this workspace builds it: the bound actor's request, in the engine's
/// own bytes, seizes a part of an unhealthy position into custody, and the report it receives
/// is the engine's `Seized` message with the nominal debt at the accumulator, rounded up.
#[test]
fn the_bound_actor_seizes_with_the_engine_s_request_bytes_and_is_sent_seized() {
    let mut w = UpstreamWorld::bare_with(Setup {
        fee_per_ms: FEE_PER_MS,
        ..Setup::default()
    });
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    let liquidator = relay_actor(&mut w, "liquidator");
    let custody = custody(&mut w, "custody");
    let stable = w.stable.clone();

    w.raise_ratio();
    expect_revert(
        seize_through(&mut w, liquidator, owner.account, custody, (40_000, 1)),
        "no liquidation engine is bound",
    );
    w.bind(&stable, liquidator).expect("the admin binds");
    w.set_now_ms(T0 + DAY_MS);
    seize_through(&mut w, liquidator, owner.account, custody, (40_000, 1))
        .expect("the part is seized");

    let accumulator = w.stable_engine().fee.accumulated_rate_at_last_accrual;
    assert!(accumulator > RAY, "a day of fees accrued");
    // The limit counts the fees, so the part is fewer units of normalized debt.
    let seized = stablecoin_core::math::mul_div(40_000, RAY, accumulator);
    let nominal = nominal_debt_rounded_up(seized, accumulator);
    assert!(seized < 40_000 && nominal <= 40_000);
    assert_eq!(w.balance(custody), 3 * seized);
    let left = w.position(owner.account).expect("a position");
    assert_eq!(
        (left.collateral_amount, left.normalized_debt_amount),
        (COLLATERAL - 3 * seized, DEBT - seized)
    );
    let report = EngineMsg::try_from_slice(&inbox(&w, liquidator)).expect("an engine message");
    assert_eq!(
        report,
        EngineMsg::Seized {
            position: owner.account,
            owner: owner.account,
            collateral: 3 * seized,
            normalized_debt: seized,
            nominal_debt: nominal,
        }
    );
    assert!(w.balance(w.stable.surplus()) > 0, "the fee was minted");
}

/// The relay actor `from` sends the engine's freeze bytes to the stablecoin's engine actor.
fn freeze_from(w: &mut UpstreamWorld, from: Actor) -> upstream_host_tests::Sent {
    let host = w.stable.engine();
    let forward = Forward {
        to: host,
        message: upstream::FREEZE.to_vec(),
    };
    w.chain.send(from, &[from, host], &[], &forward)
}

/// Hook 3 in the engine's own bytes: only the bound actor freezes new debt.
#[test]
fn the_bound_actor_freezes_with_the_engine_s_bytes() {
    let mut w = UpstreamWorld::bare();
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    let liquidator = relay_actor(&mut w, "liquidator");
    let outsider = relay_actor(&mut w, "outsider");
    let stable = w.stable.clone();
    w.bind(&stable, liquidator).expect("the admin binds");
    expect_revert(
        freeze_from(&mut w, outsider),
        "only the bound liquidation engine may freeze",
    );
    assert!(!w.stable_engine().parameters.is_frozen);
    freeze_from(&mut w, liquidator).expect("the bound actor freezes");
    assert!(w.stable_engine().parameters.is_frozen);
    assert!(
        w.generate_in(&stable, &owner, 1, owner.coins).is_err(),
        "a frozen stablecoin mints no new debt"
    );
}
