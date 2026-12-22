//! Plan 16 step 5, task 7: a liquidation end to end against upstream's stablecoin. The engine
//! asks the position's actor for the seizure in upstream's encoding, the stablecoin judges the
//! position, pays the auction's vault and reports back as the engine's `Seized`; bids complete
//! the auction, the owner claims the leftover, and a booked shortfall freezes new debt at the
//! stablecoin. Then what must be refused.

use auction_engine_params::EngineError;
use borsh::BorshSerialize;
use engine_core::{
    check::{Refusal, fail_text},
    msg::EngineMsg,
    state::AuctionPhase,
};
use harness::{expect_revert, world::Forward};
use lee::Actor;
use risk_core::RiskArgs;
use stablecoin_core::{Message, liquidation::nominal_debt_rounded_up};
use upstream_host_tests::{Owner, Q64, RAY, Sent, Setup, T0, UpstreamWorld};

const COLLATERAL: u128 = 300_000;
const DEBT: u128 = 100_000;
const DAY_MS: u64 = 86_400_000;
/// About 100 % a year, the top of upstream's band.
const FEE_PER_MS: u128 = RAY + 21_965_000_000_000_000;

fn refused(result: Sent, err: impl Into<Refusal>) {
    expect_revert(result, &fail_text(err));
}

fn with_fees() -> Setup {
    Setup {
        fee_per_ms: FEE_PER_MS,
        ..Setup::default()
    }
}

/// A world with a position of [`COLLATERAL`] and [`DEBT`] that the stablecoin's admin made
/// unhealthy by raising the minimum ratio.
fn unhealthy(setup: Setup) -> (UpstreamWorld, Owner) {
    let mut w = UpstreamWorld::new_with(setup);
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    w.raise_ratio();
    (w, owner)
}

/// A day passes and the price source quotes the redemption price again.
fn a_day_later(w: &mut UpstreamWorld) {
    w.set_now_ms(T0 + DAY_MS);
    w.publish_ray(RAY);
}

#[test]
fn a_healthy_position_is_not_liquidated() {
    let mut w = UpstreamWorld::new();
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    expect_revert(w.liquidate(owner.account, 0), "Position is collateralized");
    assert_eq!(w.auction_state(owner.account, 0), None);
    assert_eq!(w.balance(w.stable.vault(owner.account)), COLLATERAL);
}

/// The whole path, after a day of fees: the auction's numbers are the stablecoin's report.
#[test]
fn an_unhealthy_position_is_seized_into_an_auction() {
    let (mut w, owner) = unhealthy(with_fees());
    a_day_later(&mut w);
    w.liquidate(owner.account, 0).expect("the liquidation");

    let accumulator = w.stable_engine().fee.accumulated_rate_at_last_accrual;
    assert!(accumulator > RAY, "a day of fees accrued");
    let auction = w.auction_state(owner.account, 0).expect("an auction");
    assert_eq!(auction.phase, AuctionPhase::Auctioning);
    assert_eq!(auction.scratch, None);
    assert_eq!(auction.host, w.stable.engine());
    assert_eq!(auction.owner, owner.account);
    assert_eq!(auction.collateral_seized, COLLATERAL);
    assert_eq!(
        auction.debt_principal,
        nominal_debt_rounded_up(DEBT, accumulator)
    );
    assert!(auction.debt_principal > DEBT);
    assert!(auction.keeper_reward > 0);
    assert_eq!(w.balance(w.keeper), auction.keeper_reward);
    assert_eq!(
        w.balance(w.vault(owner.account, 0).account_id),
        COLLATERAL - auction.keeper_reward
    );
    assert_eq!(auction.collateral_left, COLLATERAL - auction.keeper_reward);
    assert_eq!(w.balance(w.stable.vault(owner.account)), 0);
    let position = w.position(owner.account).expect("the position stays");
    assert_eq!(
        (position.collateral_amount, position.normalized_debt_amount),
        (0, 0)
    );
    assert_eq!(w.stable_engine().fee.total_normalized_debt, 0);
    assert_eq!(w.collateral_state().pending, None);
}

#[test]
fn a_stablecoin_that_has_not_bound_the_engine_refuses_the_seizure() {
    let mut w = UpstreamWorld::bare();
    w.init().expect("Init");
    w.set_collateral(UpstreamWorld::collateral_args(), RiskArgs::legacy())
        .expect("SetCollateral");
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    w.raise_ratio();
    expect_revert(
        w.liquidate(owner.account, 0),
        "no liquidation engine is bound",
    );
    // Bound to an actor that is not this config.
    let stable = w.stable.clone();
    let (_, stranger) = w.signer("stranger");
    w.bind(&stable, Actor::new(stranger, w.engine))
        .expect("the admin binds another actor");
    expect_revert(
        w.liquidate(owner.account, 0),
        "only the bound liquidation engine may liquidate",
    );
    assert_eq!(w.auction_state(owner.account, 0), None);
    let config = w.config;
    w.bind(&stable, config).expect("the admin binds the config");
    w.liquidate(owner.account, 0).expect("the liquidation");
}

/// Plan A6: the stablecoin's accrual mints the fee to its surplus holding, so a liquidation
/// that does not declare the definition and that holding fails once fees accrued.
#[test]
fn a_liquidation_must_declare_the_fee_mint_s_actors() {
    let (mut w, owner) = unhealthy(with_fees());
    a_day_later(&mut w);
    let msg = w.liquidate_msg(owner.account, 0, w.now_ms);
    let short = w.liquidate_actors_without_mint(owner.account, 0);
    assert!(w.send_liquidate(&msg, &short).is_err());
    assert_eq!(w.auction_state(owner.account, 0), None);
    let full = w.liquidate_actors(owner.account, 0);
    w.send_liquidate(&msg, &full).expect("the liquidation");
}

/// D3: with the accumulator above one, a chunk limit in debt units is converted so that each
/// seizure's nominal debt, as the stablecoin rounds it, is at most the chunk; the position is
/// taken in chunks under increasing nonces.
#[test]
fn chunks_stay_within_the_limit_when_the_accumulator_is_above_one() {
    const CHUNK: u128 = 40_000;
    let mut w = UpstreamWorld::bare_with(with_fees());
    w.init().expect("Init");
    let risk = RiskArgs {
        max_liquidation_debt: CHUNK,
        ..RiskArgs::legacy()
    };
    w.set_collateral(UpstreamWorld::collateral_args(), risk)
        .expect("SetCollateral");
    let (stable, config) = (w.stable.clone(), w.config);
    w.bind(&stable, config).expect("the binding");
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    w.raise_ratio();
    a_day_later(&mut w);

    let mut normalized_left = DEBT;
    for nonce in 0..2 {
        w.liquidate(owner.account, nonce).expect("a chunk");
        let auction = w.auction_state(owner.account, nonce).expect("an auction");
        let accumulator = w.stable_engine().fee.accumulated_rate_at_last_accrual;
        assert!(accumulator > RAY);
        assert!(auction.debt_principal <= CHUNK, "at most the chunk");
        assert!(auction.debt_principal > CHUNK - 10, "and close to it");
        let position = w.position(owner.account).expect("a position");
        let seized = normalized_left - position.normalized_debt_amount;
        assert_eq!(
            auction.debt_principal,
            nominal_debt_rounded_up(seized, accumulator)
        );
        assert!(seized < CHUNK, "fewer normalized units than debt units");
        normalized_left = position.normalized_debt_amount;
    }
    assert!(normalized_left > 0, "a third chunk is left");
}

/// The relay actor on `label`'s account sends `msg` to `to`.
fn send_as(w: &mut UpstreamWorld, from: Actor, to: Actor, msg: &impl BorshSerialize) -> Sent {
    let forward = Forward::new(to, msg);
    w.chain.send(from, &[from, to], &[], &forward)
}

/// The report is taken only from `(owner, S)`: the same bytes from the owner's account under
/// another program, or from the stablecoin's own account under another program, are refused.
#[test]
fn a_seizure_report_from_any_other_actor_is_refused() {
    let (mut w, owner) = unhealthy(Setup::default());
    w.liquidate(owner.account, 0).expect("the liquidation");
    let before = w.auction_state(owner.account, 0).expect("an auction");
    let auction = w.auction(owner.account, 0);
    let forged = EngineMsg::Seized {
        position: owner.account,
        owner: owner.account,
        collateral: 1,
        normalized_debt: 1,
        nominal_debt: 1,
    };
    let host_account = w.stable.engine().account_id;
    for account in [owner.account, host_account] {
        let from = Actor::new(account, w.relay);
        refused(
            send_as(&mut w, from, auction, &forged),
            EngineError::HostMismatch,
        );
    }
    assert_eq!(w.auction_state(owner.account, 0), Some(before));
}

/// A position of another instance of the same stablecoin program is out of reach: the engine
/// asks `(owner, S)` of the stablecoin its config names, where that owner has no position.
#[test]
fn a_position_of_another_stablecoin_instance_is_not_liquidated() {
    let mut w = UpstreamWorld::new();
    let other = w.other.clone();
    w.initialize_stable(&other, Setup::default())
        .expect("the second stablecoin is initialised");
    let config = w.config;
    w.bind(&other, config)
        .expect("even bound to the same config");
    let owner = w.owner_in(&other, "owner", COLLATERAL);
    w.open_in(&other, &owner, COLLATERAL).expect("opens there");
    w.generate_in(&other, &owner, DEBT, owner.coins)
        .expect("borrows there");
    w.stable_admin(
        &other,
        &Message::SetMinimumCollateralizationRatio { new_ratio: 4 * RAY },
    )
    .expect("unhealthy there");

    expect_revert(
        w.liquidate(owner.account, 0),
        "this account has no position",
    );
    // Declaring the other instance's actors does not redirect the request.
    let msg = w.liquidate_msg(owner.account, 0, w.now_ms);
    let mut actors = w.liquidate_actors(owner.account, 0);
    actors.extend([
        other.at(owner.account),
        other.engine(),
        w.at_token(other.vault(owner.account)),
    ]);
    expect_revert(
        w.send_liquidate(&msg, &actors),
        "this account has no position",
    );
    assert_eq!(w.balance(other.vault(owner.account)), COLLATERAL);
}

#[test]
fn a_liquidation_on_a_price_of_another_pair_is_refused() {
    let (mut w, owner) = unhealthy(Setup::default());
    let (_, stranger) = w.signer("another-asset");
    let price = twap_oracle_core::OraclePrice {
        quote_asset: stranger,
        ..w.quote(Q64)
    };
    w.publish(price);
    refused(w.liquidate(owner.account, 0), EngineError::OracleMismatch);
    assert_eq!(w.auction_state(owner.account, 0), None);
}

#[test]
fn a_liquidation_on_a_stale_price_is_refused() {
    let (mut w, owner) = unhealthy(Setup::default());
    let max_age = UpstreamWorld::collateral_args().max_oracle_age_ms;
    w.set_now_ms(T0 + max_age + 1);
    refused(w.liquidate(owner.account, 0), EngineError::PriceFeedStale);
    assert_eq!(w.auction_state(owner.account, 0), None);
    w.publish_ray(RAY);
    w.liquidate(owner.account, 0)
        .expect("on a fresh price it goes through");
}

/// D2: while the stablecoin names another oracle than the one fixed at `Init`, liquidations
/// and bids stop; they resume when it points back.
#[test]
fn an_oracle_changed_by_the_stablecoin_s_admin_stops_liquidations_and_bids() {
    let mut w = UpstreamWorld::new();
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    let second = w.open_position("second", COLLATERAL, DEBT);
    w.raise_ratio();
    w.liquidate(owner.account, 0).expect("the liquidation");
    let quote = w.quote(Q64);
    let other = w.second_source("oracle-2", quote);
    let stable = w.stable.clone();
    let point_at = |oracle: Actor| Message::SetMarketPriceOracle {
        oracle_account_id: oracle.account_id,
        oracle_program_id: oracle.program_account_id,
    };
    w.stable_admin(&stable, &point_at(other))
        .expect("the admin changes the oracle");

    refused(w.liquidate(second.account, 0), EngineError::OracleMismatch);
    let bidder = owner.coins_key.clone();
    let bid =
        |w: &mut UpstreamWorld| w.bid(&bidder, owner.collateral, (owner.account, 0), (1_000, 0));
    refused(bid(&mut w), EngineError::OracleMismatch);

    let ours = w.oracle;
    w.stable_admin(&stable, &point_at(ours))
        .expect("the admin points back");
    bid(&mut w).expect("the bid");
    w.liquidate(second.account, 0).expect("the liquidation");
}

/// A partial bid, the bid that completes the auction, and the owner's claim of the leftover.
#[test]
fn bids_complete_the_auction_and_the_owner_claims_the_leftover() {
    let (mut w, owner) = unhealthy(Setup::default());
    w.liquidate(owner.account, 0).expect("the liquidation");
    let opened = w.auction_state(owner.account, 0).expect("an auction");
    let to_raise = opened.amount_to_raise;
    assert!(to_raise > DEBT, "the debt and the penalty");
    // The bidder borrows from a second position; its coins sit on its own account.
    let lender = w.open_position("lender", 4 * COLLATERAL, 2 * DEBT);
    let (bidder, bidder_collateral) = (lender.coins_key.clone(), lender.collateral);
    let had = w.balance(bidder_collateral);

    w.bid(&bidder, bidder_collateral, (owner.account, 0), (50_000, 1))
        .expect("a partial bid");
    let partial = w.auction_state(owner.account, 0).expect("an auction");
    assert_eq!(partial.phase, AuctionPhase::Auctioning);
    assert_eq!(partial.debt_raised + partial.penalty_raised, 50_000);
    // The debt part is burnt at the buffer; the penalty part stays there.
    assert_eq!(w.balance(w.buffer().account_id), partial.penalty_raised);
    assert_eq!(w.balance(lender.coins), 2 * DEBT - 50_000);

    w.bid(
        &bidder,
        bidder_collateral,
        (owner.account, 0),
        (to_raise, 1),
    )
    .expect("the final bid");
    let settled = w.auction_state(owner.account, 0).expect("an auction");
    assert_eq!(settled.phase, AuctionPhase::Settled);
    assert_eq!(settled.debt_raised + settled.penalty_raised, to_raise);
    assert_eq!(w.balance(w.buffer().account_id), settled.penalty_raised);
    assert!(settled.penalty_raised > 0);
    assert_eq!(w.balance(lender.coins), 2 * DEBT - to_raise);
    assert_eq!(w.balance(bidder_collateral), had + settled.collateral_sold);
    assert!(settled.leftover_claimable > 0);
    assert_eq!(w.collateral_state().type_reserved, 0);

    let (_, stranger) = w.signer("stranger");
    let stranger_key = harness::Chain::label_key("stranger");
    assert!(
        w.claim(&stranger_key, owner.account, 0, stranger).is_err(),
        "only the owner claims"
    );
    let owner_had = w.balance(owner.collateral);
    w.claim(&owner.key, owner.account, 0, owner.collateral)
        .expect("the owner claims");
    assert_eq!(
        w.balance(owner.collateral),
        owner_had + settled.leftover_claimable
    );
    assert_eq!(w.balance(w.vault(owner.account, 0).account_id), 0);
}

/// A stablecoin whose minimum ratio is 1.1, and a market at 1.1 collateral per coin, the top of
/// the band: the lot of a position opened at the ratio, sold at the opening discount, raises
/// less than its debt, the final bid books a
/// shortfall past the threshold, and `CheckSolvency` freezes new debt at the stablecoin (hook
/// 3). A liquidation still goes through on a frozen stablecoin.
#[test]
fn a_booked_shortfall_freezes_new_debt_at_the_stablecoin() {
    const BIG_DEBT: u128 = 1_000_000;
    const BIG_COLLATERAL: u128 = 1_100_000;
    let mut w = UpstreamWorld::new_with(Setup {
        min_ratio_ray: RAY * 11 / 10,
        ..Setup::default()
    });
    let owner = w.open_position("owner", BIG_COLLATERAL, BIG_DEBT);
    let second = w.open_position("second", COLLATERAL, DEBT);
    let stable = w.stable.clone();
    w.raise_ratio();
    w.publish_ray(RAY * 11 / 10);
    w.liquidate(owner.account, 0).expect("the liquidation");
    let bidder = owner.coins_key.clone();
    w.bid(&bidder, owner.collateral, (owner.account, 0), (BIG_DEBT, 1))
        .expect("the bid takes the lot");
    let settled = w.auction_state(owner.account, 0).expect("an auction");
    assert_eq!(settled.phase, AuctionPhase::Settled);
    assert_eq!(settled.collateral_left, 0);
    assert!(settled.debt_raised < settled.debt_principal, "a shortfall");

    assert!(!w.stable_engine().parameters.is_frozen);
    w.check_solvency().expect("CheckSolvency");
    assert!(
        w.stable_engine().parameters.is_frozen,
        "the freeze reached the stablecoin"
    );
    assert!(
        w.generate_in(&stable, &second, 1, second.coins).is_err(),
        "no new debt"
    );
    w.liquidate(second.account, 0)
        .expect("a liquidation still goes through");
}

/// Decision D4: the cycles of the upstream kind's transactions, measured and printed; no budget
/// is asserted. Run with `--nocapture` to see the rows.
#[test]
fn cycles_of_the_upstream_kind() {
    let row = |name: &str, (cycles, outcome): (u64, Result<(), lee::error::LeeError>)| {
        outcome.unwrap_or_else(|err| panic!("{name} does not simulate: {err:?}"));
        println!("CYCLES | {name} | {cycles} |");
    };
    let (mut w, owner) = unhealthy(with_fees());
    a_day_later(&mut w);
    let keeper = w.keeper_key.clone();
    let root = Actor::new(w.keeper, w.engine);
    let mut actors = vec![root];
    actors.extend(w.liquidate_actors(owner.account, 0));
    let msg = w.liquidate_msg(owner.account, 0, w.now_ms);
    row(
        "Liquidate, upstream kind, a day of fees",
        w.chain.cycles(root, &actors, &[&keeper], &msg),
    );
    let observe = EngineMsg::ObserveFeed {
        config: w.config.account_id,
        collateral_def: w.collateral_def,
        now_ms: w.now_ms,
    };
    let observers = [w.collateral, w.stable.engine(), w.oracle, w.chain.clock()];
    row(
        "ObserveFeed, upstream kind",
        w.chain.cycles(w.collateral, &observers, &[], &observe),
    );
    w.liquidate(owner.account, 0).expect("the liquidation");
    let check = EngineMsg::CheckSolvency {
        config: w.config.account_id,
        now_ms: w.now_ms,
    };
    let solvency = [
        w.config,
        w.accounting,
        w.buffer(),
        w.at_token(w.stable.definition()),
        w.chain.clock(),
        w.stable.engine(),
    ];
    row(
        "CheckSolvency, upstream kind, no freeze",
        w.chain.cycles(w.config, &solvency, &[], &check),
    );
}
