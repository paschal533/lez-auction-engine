//! Plan 16 step 5, task 9: the cycles of the upstream kind's transactions, each built by the
//! SDK and simulated on the chain against the real stablecoin. A figure is the whole
//! transaction: the engine's guest, the stablecoin's, the token's, the clock's and the price
//! source's (a probe guest, except in `the_same_rows_on_the_logos_price_average`). Each row is
//! printed and must simulate and fit the gas cap; `Liquidate` and `ObserveFeed` must also fit the
//! owner's budgets (decision D4). Run with `--nocapture` to see them; `v04/CYCLES.md` records them.

use engine_core::{host::HostKind, msg::EngineMsg};
use harness::{Chain, Key};
use lee::{AccountId, Actor};
use risk_core::EngineExtArgs;
use sdk::{
    BidArgs, Deployment, InitArgs, LiquidateArgs, MAX_GAS_EXEC, Plan, StateSource, plan_bid,
    plan_check_solvency, plan_claim_leftover, plan_init, plan_liquidate, plan_observe_feed,
    plan_set_collateral,
    upstream::{stablecoin_definition, stablecoin_engine, upstream_host_actors},
};
use upstream_host_tests::{
    CLOCK_GRANULARITY_MS, Owner, RAY, SALT, SLACK_MS, Setup, T0, UpstreamWorld,
};

const COLLATERAL: u128 = 300_000;
const DEBT: u128 = 100_000;
const DAY_MS: u64 = 86_400_000;
/// About 100 % a year, the top of upstream's band.
const FEE_PER_MS: u128 = RAY + 21_965_000_000_000_000;

struct InProcess<'c>(&'c Chain);

impl StateSource for InProcess<'_> {
    fn actor_state(&self, actor: Actor) -> Option<Vec<u8>> {
        self.0.raw_state(actor)
    }

    fn account_exists(&self, account: AccountId) -> bool {
        self.0.account_exists(account)
    }
}

fn message(plan: &Plan) -> EngineMsg {
    borsh::from_slice(&plan.message).expect("an engine message")
}

/// The owner's budget for a whole `Liquidate` on the upstream kind (ADR-092, decision D4, set on
/// 2026-12-22, when the costliest case built measured 2,425,378; `v04/CYCLES.md` has the figure
/// since decision D3). A regression gate, not a limit.
const LIQUIDATE_BUDGET: u64 = 2_600_000;
/// The owner's budget for a whole `ObserveFeed` on the upstream kind (same decision; the
/// costliest case built then measured 1,409,386).
const OBSERVE_FEED_BUDGET: u64 = 1_500_000;

/// The budget of the row `name`: the two budgeted instructions by the row's first word, the gas
/// cap for every other row.
fn budget_of(name: &str) -> u64 {
    if name.starts_with("Liquidate") {
        LIQUIDATE_BUDGET
    } else if name.starts_with("ObserveFeed") {
        OBSERVE_FEED_BUDGET
    } else {
        MAX_GAS_EXEC
    }
}

/// Prints the cycles of `plan` simulated on the world's chain, signed by `keys`; it must
/// succeed and fit the gas cap.
fn row(w: &UpstreamWorld, name: &str, plan: &Plan, keys: &[&Key]) {
    let (cycles, outcome) = w
        .chain
        .cycles(plan.root, &plan.actors, keys, &message(plan));
    outcome.unwrap_or_else(|err| panic!("{name} does not simulate: {err:?}"));
    let budget = budget_of(name);
    assert!(
        cycles > 0 && cycles < budget,
        "{name}: {cycles} cycles against a budget of {budget}"
    );
    println!("CYCLES | {name} | {cycles} |");
}

/// Prints `plan`'s row, then applies it.
fn row_then_apply(w: &mut UpstreamWorld, name: &str, plan: &Plan, keys: &[&Key]) {
    row(w, name, plan, keys);
    w.chain
        .send_with_evidence(
            plan.root,
            &plan.actors,
            keys,
            &plan.evidence,
            &message(plan),
        )
        .unwrap_or_else(|err| panic!("{name} applies: {err}"));
}

fn deployment(w: &UpstreamWorld) -> Deployment {
    Deployment::load(&InProcess(&w.chain), w.engine, w.config.account_id).expect("config loads")
}

fn liquidation(w: &UpstreamWorld, d: &Deployment, owner: AccountId) -> Plan {
    let args = LiquidateArgs {
        keeper: w.keeper,
        collateral_def: w.collateral_def,
        position: owner,
        nonce: 0,
        now_ms: w.now_ms,
    };
    plan_liquidate(d, &args, &upstream_host_actors(d, owner)).expect("liquidate plan")
}

fn bid(w: &UpstreamWorld, d: &Deployment, payer: &Owner, position: AccountId, max: u128) -> Plan {
    let args = BidArgs {
        bidder: payer.coins,
        collateral_to: payer.collateral,
        collateral_def: w.collateral_def,
        position,
        nonce: 0,
        max_debt_in: max,
        min_collateral_out: 1,
        now_ms: w.now_ms,
    };
    plan_bid(d, &args).expect("bid plan")
}

/// `Init`, `SetCollateral`, `ObserveFeed`, then a liquidation with no fee accrued (no fee
/// mint) on a stablecoin without a stability fee.
#[test]
fn setup_rows_and_a_liquidation_without_accrued_fees() {
    let mut w = UpstreamWorld::bare();
    let admin_key = w.admin_key.clone();
    let args = InitArgs {
        salt: SALT,
        params: UpstreamWorld::engine_params(),
        host: stablecoin_engine(w.stable.program),
        token: w.token,
        stable_def: stablecoin_definition(w.stable.program),
        oracle: w.oracle,
        clock: w.chain.clock(),
        slack_ms: SLACK_MS,
        ref_oracle: None,
        protocol_genesis: None,
        ext: EngineExtArgs::legacy(),
        clock_granularity_ms: CLOCK_GRANULARITY_MS,
        host_kind: HostKind::UpstreamStablecoin,
    };
    let init = plan_init(w.engine, w.admin, args).expect("init plan");
    row_then_apply(&mut w, "Init", &init, &[&admin_key]);
    let d = deployment(&w);
    let configure = plan_set_collateral(
        &d,
        w.collateral_def,
        UpstreamWorld::collateral_args(),
        w.now_ms,
    )
    .expect("set-collateral plan");
    row_then_apply(&mut w, "SetCollateral", &configure, &[&admin_key]);
    let observe = plan_observe_feed(&d, w.collateral_def, w.now_ms).expect("observe plan");
    row(
        &w,
        "ObserveFeed (no time since the stablecoin's last accrual)",
        &observe,
        &[],
    );

    let (stable, config) = (w.stable.clone(), w.config);
    w.bind(&stable, config).expect("the binding");
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    w.raise_ratio();
    let keeper_key = w.keeper_key.clone();
    let liquidate = liquidation(&w, &d, owner.account);
    row(
        &w,
        "Liquidate (no fee accrued, no fee mint)",
        &liquidate,
        &[&keeper_key],
    );
}

/// A liquidation after a day of stability fees (the stablecoin accrues and mints the fee
/// inside it), then a partial bid, the bid that completes the auction and the owner's claim.
#[test]
fn a_liquidation_after_a_day_of_fees_then_bids_and_the_claim() {
    after_a_day_of_fees(UpstreamWorld::new_with(Setup {
        fee_per_ms: FEE_PER_MS,
        ..Setup::default()
    }));
}

/// The same transactions with the price from upstream's averaging oracle, and what its keeper
/// sends first: an entry into the ring, then the publish. The ring always has its full size, so
/// both cost the same however long the window has been open.
#[test]
fn the_same_rows_on_the_logos_price_average() {
    let setup = Setup {
        fee_per_ms: FEE_PER_MS,
        ..Setup::default()
    };
    after_a_day_of_fees(UpstreamWorld::averaged(setup, DAY_MS));
}

fn after_a_day_of_fees(mut w: UpstreamWorld) {
    let d = deployment(&w);
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    let lender = w.open_position("lender", 4 * COLLATERAL, 2 * DEBT);
    w.raise_ratio();
    w.set_now_ms(T0 + DAY_MS);
    if let Some(average) = w.average {
        for (name, step) in [
            ("oracle: RecordTick", average.record()),
            ("oracle: PublishPrice", average.publish()),
        ] {
            let (cycles, outcome) = w.chain.cycles(step.root, &step.actors, &[], &step.message);
            outcome.unwrap_or_else(|err| panic!("{name} does not simulate: {err:?}"));
            println!("CYCLES | {name} | {cycles} |");
            w.oracle_step(&step).expect("it applies");
        }
    } else {
        w.publish_ray(RAY);
    }
    let keeper_key = w.keeper_key.clone();
    let observe = plan_observe_feed(&d, w.collateral_def, w.now_ms).expect("observe plan");
    row(
        &w,
        "ObserveFeed (a day after the stablecoin's last accrual)",
        &observe,
        &[],
    );
    let liquidate = liquidation(&w, &d, owner.account);
    row_then_apply(
        &mut w,
        "Liquidate (a day of fees accrued and minted)",
        &liquidate,
        &[&keeper_key],
    );
    let to_raise = w
        .auction_state(owner.account, 0)
        .expect("an auction")
        .amount_to_raise;
    let partial = bid(&w, &d, &lender, owner.account, 50_000);
    row_then_apply(&mut w, "Bid (partial)", &partial, &[&lender.coins_key]);
    let last = bid(&w, &d, &lender, owner.account, to_raise);
    row_then_apply(&mut w, "Bid (final)", &last, &[&lender.coins_key]);
    let claim = plan_claim_leftover(&d, (owner.account, owner.collateral), owner.account, 0)
        .expect("claim plan");
    row(&w, "ClaimLeftover", &claim, &[&owner.key]);
}

/// Decision D4 as ruled (measure before a budget is set): `ObserveFeed` and `Liquidate` after
/// longer gaps since the stablecoin's last accrual, each in a fresh world with the stability fee
/// at the top of upstream's band. The stablecoin compounds by repeated squaring over the
/// elapsed milliseconds, clamped to a seven-day window, so its share of a `Liquidate` follows the
/// bits of the elapsed time and stands still past the window. The gap here is the time the world's
/// clock moves; the elapsed time compounded differs from it by the setup's milliseconds. The
/// redemption rate is one in every row, which skips that compounding on both sides, so
/// `ObserveFeed` costs the same in all of them. The test
/// after this one builds the costliest elapsed times exactly, with the rate moving.
#[test]
fn observe_and_liquidate_after_longer_gaps_without_an_accrual() {
    const WORST_BITS_MS: u64 = (1 << 29) - 1;
    for (gap, gap_ms) in [
        ("3 days", 3 * DAY_MS),
        ("2^29 - 1 ms, 6.2 days", WORST_BITS_MS),
        ("7 days", 7 * DAY_MS),
        ("30 days", 30 * DAY_MS),
    ] {
        let mut w = UpstreamWorld::new_with(Setup {
            fee_per_ms: FEE_PER_MS,
            ..Setup::default()
        });
        let d = deployment(&w);
        let owner = w.open_position("owner", COLLATERAL, DEBT);
        w.raise_ratio();
        w.set_now_ms(T0 + gap_ms);
        w.publish_ray(RAY);
        let keeper_key = w.keeper_key.clone();
        let observe = plan_observe_feed(&d, w.collateral_def, w.now_ms).expect("observe plan");
        row(
            &w,
            &format!("ObserveFeed ({gap} after the stablecoin's last accrual)"),
            &observe,
            &[],
        );
        let liquidate = liquidation(&w, &d, owner.account);
        row_then_apply(
            &mut w,
            &format!("Liquidate ({gap} of fees accrued and minted)"),
            &liquidate,
            &[&keeper_key],
        );
        assert!(
            w.auction_state(owner.account, 0).is_some(),
            "{gap}: the liquidation opened an auction"
        );
    }
}

/// The costliest gaps by the rule above, built on purpose. Each compounding is a run of
/// multiply-and-divide steps: one per bit of the elapsed time after the first, and one more per
/// one-bit. Under the seven-day window the most is 57 steps, at `2^29 - 1` ms. When the
/// redemption rate is not one, a `Liquidate` compounds three times: the redemption price from the
/// last rate update, in the engine and in the stablecoin, and the fee accumulator from the last
/// accrual, in the stablecoin. Here the rate update and the last accrual are both `2^29 - 1` ms
/// old, so each of the three takes 57 steps. The test checks those elapsed times against the
/// stablecoin's state before it measures.
#[test]
fn observe_and_liquidate_at_the_costliest_gaps_with_a_moving_redemption_rate() {
    const WORST_BITS_MS: u64 = (1 << 29) - 1;
    let gain = i128::try_from(RAY).expect("fits");
    let mut w = UpstreamWorld::new_with(Setup {
        fee_per_ms: FEE_PER_MS,
        proportional_gain: gain,
        ..Setup::default()
    });
    let d = deployment(&w);
    // The controller drives the rate to its clamp above one: the market at half the redemption
    // price.
    let updated_at = T0 + 1_000;
    w.set_now_ms(updated_at);
    w.publish_ray(RAY / 2);
    w.update_redemption_rate()
        .expect("the redemption rate is updated");
    w.publish_ray(RAY);
    let owner = w.open_position("owner", COLLATERAL, DEBT);
    w.raise_ratio();
    w.set_now_ms(updated_at + WORST_BITS_MS);
    w.publish_ray(RAY);

    let stable = w.stable_engine();
    assert_ne!(stable.redemption.redemption_rate_per_millisecond, RAY);
    assert_eq!(
        w.now_ms - stable.redemption.last_updated_at,
        WORST_BITS_MS,
        "the rate update is 2^29 - 1 ms old"
    );
    assert_eq!(
        w.now_ms - stable.fee.last_accrued_at,
        WORST_BITS_MS,
        "and so is the last accrual"
    );

    let keeper_key = w.keeper_key.clone();
    let observe = plan_observe_feed(&d, w.collateral_def, w.now_ms).expect("observe plan");
    row(
        &w,
        "ObserveFeed (costliest gaps, redemption rate above one)",
        &observe,
        &[],
    );
    let liquidate = liquidation(&w, &d, owner.account);
    row_then_apply(
        &mut w,
        "Liquidate (costliest gaps, redemption rate above one)",
        &liquidate,
        &[&keeper_key],
    );
    assert!(w.auction_state(owner.account, 0).is_some());
}

/// `CheckSolvency` that freezes new debt at the stablecoin (the scenario of
/// `a_booked_shortfall_freezes_new_debt_at_the_stablecoin`), and one that finds nothing to do.
#[test]
fn check_solvency_with_and_without_a_freeze() {
    const BIG_DEBT: u128 = 1_000_000;
    const BIG_COLLATERAL: u128 = 1_100_000;
    let mut w = UpstreamWorld::new_with(Setup {
        min_ratio_ray: RAY * 11 / 10,
        ..Setup::default()
    });
    let d = deployment(&w);
    let quiet = plan_check_solvency(&InProcess(&w.chain), &d, w.now_ms).expect("solvency plan");
    row(&w, "CheckSolvency (nothing to do)", &quiet, &[]);
    let owner = w.open_position("owner", BIG_COLLATERAL, BIG_DEBT);
    w.raise_ratio();
    w.publish_ray(RAY * 11 / 10);
    w.liquidate(owner.account, 0).expect("the liquidation");
    let takes_the_lot = bid(&w, &d, &owner, owner.account, BIG_DEBT);
    row_then_apply(
        &mut w,
        "Bid (final, books a shortfall)",
        &takes_the_lot,
        &[&owner.coins_key],
    );
    let check = plan_check_solvency(&InProcess(&w.chain), &d, w.now_ms).expect("solvency plan");
    row_then_apply(&mut w, "CheckSolvency (Freeze)", &check, &[]);
    assert!(
        w.stable_engine().parameters.is_frozen,
        "the freeze reached the stablecoin"
    );
}
