//! Cycles of the Plan 12 instructions (spec §3.7, §3.8 and §4; ADR-080, ADR-081): a queued
//! `SetEngineParams` and a queued (lowering) `SetPauseLevel`, `ApplyPending` of each of the three
//! slot kinds, `CancelPending`, and `TakeDebt` with the mint bucket on. Each row is asserted
//! against its budget (`--nocapture` prints the table; it is also written to
//! `target/cycles-v04-plan12.md`, see `v04/CYCLES.md`).
//!
//! The queue, apply and cancel rows run in a Tier 2 world (`tier2_collateral_args`,
//! `RiskArgs::recommended()`) whose engine extension is `EngineExtArgs::recommended_for(5_000)`
//! with a `loosen_delay_ms` of one day, at chain time [`T0`]. `TakeDebt` runs in the lot-3
//! shortfall world of `mint_bucket.rs` (legacy risk: the row does not touch the collateral
//! actor) with the same extension, so the bucket is on.
//!
//! The shortfall path of `Release` (the ledger becoming `Some`) is the `SettleEmpty` row of
//! `cycles.rs`; it has no budget here.
//!
//! Budgets follow the R9-10 / Plan 13 margin rule: the measured figure plus 40_000, rounded up
//! to the next 10_000.

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use engine_core::{msg::EngineMsg, pending::PendingTarget};
use harness::{
    World,
    cycles::{GAS_CAP, Row, measured, proxied, table, write_table},
    system::TAKER,
    tier2::tier2_collateral_args,
    world::RAY,
};
use lee::{AccountId, Actor};
use risk_core::{EngineExtArgs, RiskArgs, TWAP_CAPACITY};

/// The chain time every row runs at, ms. A fresh mint bucket (level 0, stamped 0) is full only
/// once the clock has passed one period since 0 (`mint_bucket.rs`).
const T0: u64 = 2_000_000_000;
/// The world's `loosen_delay_ms`, ms.
const DELAY: u64 = 86_400_000;
/// The most one auction may mint, for `EngineExtArgs::recommended_for`.
const MAX_MINT_PER_AUCTION: u128 = 5_000;
/// The taker's stablecoin.
const TAKER_STABLE: u128 = 1_000;

/// Budgets (spec §4, the margin rule above).
const SET_ENGINE_PARAMS_QUEUED_BUDGET: u64 = 270_000;
const SET_PAUSE_LEVEL_LOWER_BUDGET: u64 = 230_000;
const APPLY_PENDING_ENGINE_BUDGET: u64 = 260_000;
const APPLY_PENDING_LEVEL_BUDGET: u64 = 390_000;
const APPLY_PENDING_COLLATERAL_BUDGET: u64 = 420_000;
const CANCEL_PENDING_BUDGET: u64 = 160_000;
const TAKE_DEBT_BUCKET_BUDGET: u64 = 420_000;

/// Executions, counted from the as-built message sequences as in `cycles.rs`.
const SET_ENGINE_PARAMS_QUEUED_EXECUTIONS: u32 = 6;
const SET_PAUSE_LEVEL_LOWER_EXECUTIONS: u32 = 6;
const APPLY_PENDING_ENGINE_EXECUTIONS: u32 = 6;
const APPLY_PENDING_LEVEL_EXECUTIONS: u32 = 11;
const APPLY_PENDING_COLLATERAL_EXECUTIONS: u32 = 11;
const CANCEL_PENDING_EXECUTIONS: u32 = 3;
const TAKE_DEBT_BUCKET_EXECUTIONS: u32 = 13;

const BUDGETS: [(&str, u64); 7] = [
    ("SetEngineParams (queued)", SET_ENGINE_PARAMS_QUEUED_BUDGET),
    (
        "SetPauseLevel (lower, queued)",
        SET_PAUSE_LEVEL_LOWER_BUDGET,
    ),
    ("ApplyPending (engine)", APPLY_PENDING_ENGINE_BUDGET),
    ("ApplyPending (pause level)", APPLY_PENDING_LEVEL_BUDGET),
    ("ApplyPending (collateral)", APPLY_PENDING_COLLATERAL_BUDGET),
    ("CancelPending (config)", CANCEL_PENDING_BUDGET),
    ("TakeDebt (bucket on)", TAKE_DEBT_BUCKET_BUDGET),
];

/// The engine extension of every world: the recommended preset with the bucket on and a delay.
fn ext() -> EngineExtArgs {
    EngineExtArgs {
        loosen_delay_ms: DELAY,
        ..EngineExtArgs::recommended_for(MAX_MINT_PER_AUCTION)
    }
}

/// The Tier 2 world under the recommended preset and [`ext`], with a fresh price at [`T0`].
fn delayed_world() -> World {
    let mut w = World::bare_at(RAY / 2);
    w.init_system_with_ext(
        World::engine_params(),
        None,
        tier2_collateral_args(),
        RiskArgs::recommended(),
        ext(),
    );
    w.set_now_ms(T0);
    w.set_price(RAY / 2);
    w
}

/// The world's engine parameters (protocol token on) with `global_cap` one higher: a loosening.
fn raised_params() -> EngineParamsArgs {
    let p = EngineParamsArgs {
        protocol_token_enabled: true,
        ..World::engine_params()
    };
    let global_cap = p.global_cap.checked_add(1).expect("the cap fits");
    EngineParamsArgs { global_cap, ..p }
}

/// The admin's queued `SetEngineParams` (a raised global cap), claiming the world's time.
fn queue_msg(w: &World) -> EngineMsg {
    let c = w.config_state();
    w.set_engine_params_msg_at(
        raised_params(),
        c.ext.engine,
        c.protocol_token_oracle,
        w.now_ms,
    )
}

/// The collateral arguments with `max_oracle_age_ms` one longer: always a loosening.
fn older_age() -> CollateralArgs {
    let args = tier2_collateral_args();
    CollateralArgs {
        max_oracle_age_ms: args.max_oracle_age_ms.checked_add(1).expect("fits"),
        ..args
    }
}

/// `msg` through the admin's proxy, sent.
fn send_admin(w: &mut World, msg: &EngineMsg) {
    let key = w.admin_key.clone();
    w.send_engine(w.admin, &[&key], msg)
        .expect("the admin's message applies");
}

/// Cycles of `ApplyPending` of `target` at the config, claiming the world's time.
fn apply_cycles(w: &World, target: PendingTarget) -> (u64, Result<(), lee::error::LeeError>) {
    let msg = w.apply_pending_msg(target, w.now_ms);
    let actors = w.apply_pending_actors();
    w.chain.cycles(w.config, &actors, &[], &msg)
}

/// The queue rows, `CancelPending`, and the three `ApplyPending` rows.
fn pending_rows(rows: &mut Vec<Row>) {
    // SetEngineParams (queued), then ApplyPending (engine), CancelPending (config).
    let mut w = delayed_world();
    let (admin, admin_key) = (w.admin, w.admin_key.clone());
    let queue = queue_msg(&w);
    rows.push(measured(
        "SetEngineParams (queued)",
        SET_ENGINE_PARAMS_QUEUED_EXECUTIONS,
        proxied(&w, admin, &admin_key, &queue),
    ));
    send_admin(&mut w, &queue);
    assert!(w.config_state().ext.pending_change.is_some(), "queued");
    let cancel = w.cancel_pending_msg(PendingTarget::Config);
    rows.push(measured(
        "CancelPending (config)",
        CANCEL_PENDING_EXECUTIONS,
        proxied(&w, admin, &admin_key, &cancel),
    ));
    w.set_now_ms(T0 + DELAY);
    rows.push(measured(
        "ApplyPending (engine)",
        APPLY_PENDING_ENGINE_EXECUTIONS,
        apply_cycles(&w, PendingTarget::Config),
    ));
    w.apply_pending(PendingTarget::Config)
        .expect("the engine change applies");

    // SetPauseLevel (lower, queued), then ApplyPending (pause level).
    let mut w = delayed_world();
    let raise = w.set_pause_level_msg(1);
    send_admin(&mut w, &raise);
    let lower = w.set_pause_level_msg(0);
    rows.push(measured(
        "SetPauseLevel (lower, queued)",
        SET_PAUSE_LEVEL_LOWER_EXECUTIONS,
        proxied(&w, admin, &admin_key, &lower),
    ));
    send_admin(&mut w, &lower);
    assert!(w.config_state().ext.pending_change.is_some(), "queued");
    w.set_now_ms(T0 + DELAY);
    w.set_price(RAY / 2);
    rows.push(measured(
        "ApplyPending (pause level)",
        APPLY_PENDING_LEVEL_EXECUTIONS,
        apply_cycles(&w, PendingTarget::Config),
    ));
    w.apply_pending(PendingTarget::Config)
        .expect("the level change applies");
    assert_eq!(w.config_state().ext.system_level, 0);

    // ApplyPending (collateral).
    let mut w = delayed_world();
    let set = w.set_collateral_msg_with(older_age(), RiskArgs::recommended());
    send_admin(&mut w, &set);
    assert!(w.collateral_pending().is_some(), "queued");
    w.set_now_ms(T0 + DELAY);
    w.set_price(RAY / 2);
    rows.push(measured(
        "ApplyPending (collateral)",
        APPLY_PENDING_COLLATERAL_EXECUTIONS,
        apply_cycles(&w, PendingTarget::Collateral),
    ));
    w.apply_pending(PendingTarget::Collateral)
        .expect("the collateral change applies");
}

/// `TakeDebt` with the bucket on, on the lot-3 shortfall's debt auction.
fn take_debt_row(rows: &mut Vec<Row>) {
    let mut w = World::bare();
    w.init_system_with_ext(
        EngineParamsArgs {
            protocol_token_enabled: true,
            protocol_token_ref_price: RAY / 9,
            ..World::engine_params()
        },
        None,
        World::collateral_args(),
        RiskArgs::legacy(),
        ext(),
    );
    w.set_now_ms(T0);
    w.book_shortfall();
    w.fund_bidder(TAKER, TAKER_STABLE);
    w.start_debt(0).expect("the debt auction starts");

    let (taker_key, taker) = w.chain.key(TAKER);
    let take = EngineMsg::TakeDebt {
        taker,
        config: w.config.account_id,
        nonce: 0,
        amount_coin: 500,
        min_protocol_out: 0,
        now_ms: T0,
    };
    let actors = w.system_actors(&take);
    let root = *actors.first().expect("the root config");
    rows.push(measured(
        "TakeDebt (bucket on)",
        TAKE_DEBT_BUCKET_EXECUTIONS,
        w.chain
            .cycles_with_evidence(root, &actors, &[&taker_key], &[], &take),
    ));
    w.take_debt(0, 500, 0).expect("takes the lot");
    assert!(w.accounting_state().ext.bucket > 0, "the bucket is on");
}

#[test]
fn plan12_rows_fit_their_budgets() {
    let mut rows = Vec::new();
    pending_rows(&mut rows);
    take_debt_row(&mut rows);
    let markdown = table(&rows);
    println!("{markdown}");
    write_table("cycles-v04-plan12.md", &markdown);

    for &(instruction, budget) in &BUDGETS {
        let row = rows
            .iter()
            .find(|r| r.instruction == instruction)
            .unwrap_or_else(|| panic!("no {instruction} row"));
        assert!(
            row.cycles <= budget,
            "{instruction}: {} cycles against a budget of {budget}",
            row.cycles
        );
    }
}

// ---------------------------------------------------------------------------------------------
// `Liquidate` in the states the budget gate does not measure (report only).
//
// `cycles_tier2.rs` measures `Liquidate` with the type's ledger `None` and both pending slots
// empty. A live system is also in these three states, each of which makes a state `Liquidate`
// decodes and encodes larger: the type has booked a shortfall (the ledger is `Some` for good), an
// engine loosening is queued at the config, a collateral loosening is queued at the collateral
// actor. No budget is asserted for them (the regression budget stays 1_000_000 for the measured
// states); the rows are printed so the figures are on record (`v04/CYCLES.md`, "Plan 12
// re-measure").
// ---------------------------------------------------------------------------------------------

/// The oracle price (and redemption price) of the high-price scenario of `cycles_tier2.rs`'s
/// `HIGH`, where a TWAP term's `price * weight` is past u128.
const HIGH_PRICE: u128 = 2_000_000_000_000_000_000_000_000_000_000_000;
/// `HIGH`'s collateral, debt and the host's minimum collateral ratio (the saturating path).
const HIGH_COLLATERAL: u128 = 50_000_000_000;
const HIGH_DEBT: u128 = 600_000;
/// The chain time the high-price position opens at, ms, and the sample spacing, ms.
const HIGH_T: u64 = 1_000_000;
const SPACING: u64 = 300_000;
/// How long after the newest sample (or the last queued change) the row runs, ms.
const AFTER_MS: u64 = 1_000;
/// The lot-3 shortfall position (`World::book_shortfall`) and the recommended preset's grace, ms.
const SHORTFALL_COLLATERAL: u128 = 3;
const SHORTFALL_DEBT: u128 = 10_000;
const GRACE_MS: u64 = 1_800_000;
/// The `Liquidate` rows' execution count (`cycles.rs`).
const LIQUIDATE_EXECUTIONS: u32 = 30;
/// The figure the budget gate's failing high-price row reported, for the printed deltas.
const GATE_HIGH_PRICE_FIGURE: u64 = 1_004_761;

/// What the high-price world is in when `Liquidate` is measured.
#[derive(Clone, Copy)]
enum State {
    /// Delay switched on, nothing booked or queued.
    Baseline,
    /// A shortfall has been booked for the type: the ledger is `Some`.
    ShortfallBooked,
    /// An engine loosening (a raised global cap) is queued at the config.
    EngineQueued,
    /// A collateral loosening (a longer oracle age) is queued at the collateral actor.
    CollateralQueued,
}

/// `HIGH`'s Tier 2 world with `loosen_delay_ms` switched on, in `state`, the ring full, one unsafe
/// position, [`AFTER_MS`] past the newest sample or queued change.
fn high_price_world(state: State) -> (World, AccountId) {
    let mut w = World::new_tier2_at(HIGH_PRICE, u128::MAX, RiskArgs::recommended());
    w.set_now_ms(HIGH_T);
    // Raising the delay from 0 tightens: it applies at once.
    let current = w.config_state().engine_change();
    let ext = EngineExtArgs {
        loosen_delay_ms: DELAY,
        ..current.ext
    };
    let msg = w.set_engine_params_msg_at(current.params.clone(), ext, current.ref_oracle, w.now_ms);
    send_admin(&mut w, &msg);
    assert_eq!(w.config_state().ext.engine.loosen_delay_ms, DELAY);

    if matches!(state, State::ShortfallBooked) {
        book_shortfall_after_grace(&mut w);
        assert!(w.collateral_state().ext.deficit_booked() > 0, "ledger Some");
    }
    let position = w.open_unsafe_position(HIGH_COLLATERAL, HIGH_DEBT);
    w.set_price(HIGH_PRICE);
    let samples = u8::try_from(TWAP_CAPACITY).expect("the capacity fits u8");
    w.warm_twap(HIGH_PRICE, samples, SPACING);
    let after = w.now_ms.checked_add(AFTER_MS).expect("time fits");
    w.set_now_ms(after);

    match state {
        State::Baseline | State::ShortfallBooked => {}
        State::EngineQueued => {
            let current = w.config_state().engine_change();
            let params = EngineParamsArgs {
                global_cap: current
                    .params
                    .global_cap
                    .checked_add(1)
                    .expect("the cap fits"),
                ..current.params
            };
            let msg = w.set_engine_params_msg_at(params, current.ext, current.ref_oracle, w.now_ms);
            send_admin(&mut w, &msg);
            assert!(w.config_state().ext.pending_change.is_some(), "queued");
        }
        State::CollateralQueued => {
            let set = w.set_collateral_msg_with(older_age_tier2(), RiskArgs::recommended());
            send_admin(&mut w, &set);
            assert!(w.collateral_pending().is_some(), "queued");
        }
    }
    let after = w.now_ms.checked_add(AFTER_MS).expect("time fits");
    w.set_now_ms(after);
    w.set_price(HIGH_PRICE);
    (w, position)
}

/// `World::book_shortfall`'s lot-3 case under the recommended risk preset, whose first valid
/// observation opens a grace period: the feed is observed at every step until the grace is over.
fn book_shortfall_after_grace(w: &mut World) {
    let position = w.open_unsafe_position(SHORTFALL_COLLATERAL, SHORTFALL_DEBT);
    w.set_price(HIGH_PRICE);
    w.observe_feed(w.now_ms).expect("the feed is observed");
    let over = w
        .now_ms
        .checked_add(GRACE_MS)
        .and_then(|t| t.checked_add(SPACING))
        .expect("time fits");
    w.advance_observed(over, HIGH_PRICE);
    w.liquidate(position, 0).expect("the reward takes the lot");
    w.settle_empty(position, 0).expect("the empty lot settles");
}

/// The Tier 2 collateral arguments with `max_oracle_age_ms` one longer: always a loosening.
fn older_age_tier2() -> CollateralArgs {
    let args = tier2_collateral_args();
    CollateralArgs {
        max_oracle_age_ms: args.max_oracle_age_ms.checked_add(1).expect("fits"),
        ..args
    }
}

/// One `Liquidate` of `position` by the keeper, simulated.
fn liquidate_cycles(w: &World, position: AccountId) -> (u64, Result<(), lee::error::LeeError>) {
    let msg = w.liquidate_msg(position, 0, w.now_ms);
    let actors = w.proxy_actors(w.keeper, &msg);
    let keeper_key = w.keeper_key.clone();
    w.chain.cycles(
        Actor::new(w.keeper, w.engine),
        &actors,
        &[&keeper_key],
        &msg,
    )
}

/// REPORT ONLY: `Liquidate` at the high price in the three states the budget gate does not
/// measure. The only assertion is that each row stays under the chain gas cap; the 1_000_000
/// regression budget is deliberately not asserted here (the figures and the open decision are in
/// `v04/CYCLES.md`).
#[test]
fn liquidate_in_unmeasured_states_report_only_stays_under_the_gas_cap() {
    let rows: Vec<Row> = [
        (
            "Liquidate (high price, delay on, nothing queued)",
            State::Baseline,
        ),
        (
            "Liquidate (high price, ledger Some)",
            State::ShortfallBooked,
        ),
        (
            "Liquidate (high price, engine change queued)",
            State::EngineQueued,
        ),
        (
            "Liquidate (high price, collateral change queued)",
            State::CollateralQueued,
        ),
    ]
    .into_iter()
    .map(|(name, state)| {
        let (w, position) = high_price_world(state);
        measured(name, LIQUIDATE_EXECUTIONS, liquidate_cycles(&w, position))
    })
    .collect();

    let markdown = table(&rows);
    println!("{markdown}");
    for row in &rows {
        let delta = i128::from(row.cycles) - i128::from(GATE_HIGH_PRICE_FIGURE);
        println!(
            "{}: {} cycles, {delta:+} against the gate's high-price figure {GATE_HIGH_PRICE_FIGURE}",
            row.instruction, row.cycles
        );
    }
    write_table("cycles-v04-plan12-liquidate-states.md", &markdown);
    for row in &rows {
        assert!(
            row.cycles < GAS_CAP,
            "{}: {} cycles against the gas cap {GAS_CAP}",
            row.instruction,
            row.cycles
        );
    }
}
