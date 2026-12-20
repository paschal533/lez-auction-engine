//! Cycles and fees per instruction of the liquidation slice and of the system instructions
//! (`--nocapture` prints the tables; they are also written to `target/cycles-v04.md` and
//! `target/cycles-v04-system.md`, see `v04/CYCLES.md`).
//!
//! Each transaction is the one the other tests send: built by the same `World` helpers, and
//! measured with `Chain::cycles` right before it is sent. Fresh holdings are granted by the
//! token's `HOLDING` seed (ADR-062), so the only admission evidence is the buffer holding's `Pda`
//! for a system op that reads it while it is absent (`StartDebt` here).

use std::collections::BTreeSet;

use auction_engine_params::args::{DEBT_RELIST_DELAY_MS, EngineParamsArgs};
use engine_core::msg::EngineMsg;
use harness::Key;
use harness::{
    World,
    bidding::Bidder,
    cycles::{Row, measured, proxied, table, write_table},
    private::proving_input,
    private_tokens::{Call, PrivateTokens, SUPPLY, holding_post, private_keys, spender},
    signer_marks,
    system::{TAKER, TAKER_GENESIS},
    world::RAY,
};
use lee::{
    AccountId, Actor, PrivacyPreservingTransaction, ProvingInput, PublicAccountEvidence,
    PublicExecutionContext, SenderPresentation, Simulation, execute_and_prove_with_stats,
    test_utils::no_seal,
};
use lee_core::PrivacyPreservingCircuitOutput;
use token_core::TokenMsg;

const COLLATERAL: u128 = 500_000;
const DEBT: u128 = 600_000;
const TARGET: u128 = 660_000;
const FUNDS: u128 = 1_000_000;
/// The chain time of the liquidation and the bids, ms.
const T: u64 = 1_000_000;

/// Executions (messages delivered, replies included) of each transaction, counted from the
/// as-built message sequences: `lee::simulate_public_transaction` returns cycles only. Each token
/// debit is two executions since ADR-062 (the owner's token actor, then its holding). Every
/// observation reads the clock with `ReadTimestamp` and takes its `ClockReply` (two executions
/// since ADR-083, where rc1's `AssertTimestamp` was one), so the observing rows are one more
/// than on rc1; `Init`, `ClaimLeftover` and `SettleEmpty` read no clock.
const INIT_EXECUTIONS: u32 = 9;
const SET_COLLATERAL_EXECUTIONS: u32 = 12;
const LIQUIDATE_EXECUTIONS: u32 = 30;
const PARTIAL_BID_EXECUTIONS: u32 = 16;
const FINAL_BID_EXECUTIONS: u32 = 22;
const CLAIM_EXECUTIONS: u32 = 6;
const SETTLE_EMPTY_EXECUTIONS: u32 = 6;

fn liquidated() -> (World, AccountId, Bidder) {
    let mut w = World::new_at(RAY / 2);
    w.set_now_ms(T);
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.set_price(RAY / 2);
    w.liquidate(position, 0).expect("the keeper liquidates");
    let bidder = w.fund_bidder("bidder", FUNDS);
    (w, position, bidder)
}

fn bid_cycles(
    w: &World,
    bidder: &Bidder,
    msg: &EngineMsg,
    position: AccountId,
) -> (u64, Result<(), lee::error::LeeError>) {
    let actors = w.bid_actors(bidder.account, position, 0);
    w.chain.cycles(w.collateral, &actors, &[&bidder.key], msg)
}

#[test]
fn every_slice_instruction_fits_the_gas_cap() {
    let mut rows = Vec::new();

    // Init and SetCollateral through the admin's proxy.
    let mut w = World::bare_at(RAY / 2);
    let (admin, admin_key) = (w.admin, w.admin_key.clone());
    let init = w.init_msg();
    rows.push(measured(
        "Init",
        INIT_EXECUTIONS,
        proxied(&w, admin, &admin_key, &init),
    ));
    w.send_engine(admin, &[&admin_key], &init).expect("init");
    w.set_now_ms(T);
    let set = w.set_collateral_msg(World::collateral_args());
    rows.push(measured(
        "SetCollateral",
        SET_COLLATERAL_EXECUTIONS,
        proxied(&w, admin, &admin_key, &set),
    ));

    // Liquidate at the keeper's proxy.
    let mut w = World::new_at(RAY / 2);
    w.set_now_ms(T);
    let position = w.open_unsafe_position(COLLATERAL, DEBT);
    w.set_price(RAY / 2);
    let msg = w.liquidate_msg(position, 0, w.now_ms);
    let actors = w.proxy_actors(w.keeper, &msg);
    let keeper_key = w.keeper_key.clone();
    rows.push(measured(
        "Liquidate",
        LIQUIDATE_EXECUTIONS,
        w.chain.cycles(
            Actor::new(w.keeper, w.engine),
            &actors,
            &[&keeper_key],
            &msg,
        ),
    ));

    // Partial and final Bid, ClaimLeftover.
    let (mut w, position, bidder) = liquidated();
    let partial = w.bid_msg(bidder.account, position, 0, (100_000, 0), w.now_ms);
    rows.push(measured(
        "Bid (partial)",
        PARTIAL_BID_EXECUTIONS,
        bid_cycles(&w, &bidder, &partial, position),
    ));
    w.send_bid(&partial, &[&bidder.key]).expect("partial bid");
    let last = w.bid_msg(bidder.account, position, 0, (TARGET, 0), w.now_ms);
    rows.push(measured(
        "Bid (final)",
        FINAL_BID_EXECUTIONS,
        bid_cycles(&w, &bidder, &last, position),
    ));
    w.send_bid(&last, &[&bidder.key]).expect("final bid");
    let owner = w.owner_of(position);
    let (owner_account, owner_key) = (owner.account, owner.key.clone());
    let claim = w.claim_msg(position, 0);
    rows.push(measured(
        "ClaimLeftover",
        CLAIM_EXECUTIONS,
        proxied(&w, owner_account, &owner_key, &claim),
    ));
    w.claim(position, 0).expect("claim applies");

    // SettleEmpty: the keeper reward takes the whole 3-unit lot, rooted at the config.
    let (mut w, _, _) = liquidated();
    let empty = w.open_unsafe_position(3, 10_000);
    w.set_price(RAY / 2);
    w.liquidate(empty, 0).expect("the reward takes the lot");
    let msg = w.settle_empty_msg(empty, 0);
    let actors = w.settle_empty_actors(empty, 0);
    rows.push(measured(
        "SettleEmpty",
        SETTLE_EMPTY_EXECUTIONS,
        w.chain.cycles(w.config, &actors, &[], &msg),
    ));
    w.settle_empty(empty, 0).expect("settles");

    let markdown = table(&rows);
    println!("{markdown}");
    write_table("cycles-v04.md", &markdown);
}

/// Executions of the system instructions, counted from the as-built message sequences (a
/// `ReadState` is two: the read and its `StateReply`; so is a clock read, `ReadTimestamp` and its
/// `ClockReply`, ADR-083; a token debit three: the owner's token actor, its holding, then the
/// credit or the definition's `SupplyDown`). A root that claims time ends with `Proceed` at the
/// config (`system::end_at_config`), so it is two more than on rc1:
///
/// - `SetEngineParams` (a locked field changes, the type recorded): proxy, config probe, config,
///   collateral probe, `AssertCapAtMost`, `AssertSystemIdle`.
/// - `SetSlack` (the type recorded): proxy, config probe, config, collateral probe, `SlackUpdate`.
/// - `ObserveFeed`: collateral actor, two reads, the clock read, `Proceed`.
/// - `SettleDebt` (burns; claims no time): config, `System`, buffer read, `Proceed`, the buffer's
///   `Burn`.
/// - `StartSurplus` (no burn, no reference oracle): config, clock read, `System`, buffer read,
///   `Proceed`, the lot's `Transfer`, `SurplusOpen`, the config's `Proceed`.
/// - `TakeSurplus`: config, clock read, probe, `SurplusTake`, the protocol `Burn`, the vault's
///   `Transfer`, `SurplusTaken`, the config's `Proceed`.
/// - `CloseSurplus` (non-empty vault): config, clock read, probe, `SurplusClose`, vault read,
///   `Proceed`, the vault's `Transfer`, `SurplusReturned`, the config's `Proceed`.
/// - `StartDebt` (no burn, no reference oracle): config, clock read, `System`, buffer read,
///   `Proceed`, `DebtOpen`, the config's `Proceed`.
/// - `TakeDebt`: config, clock read, probe, `DebtTake`, the stablecoin `Burn`, `DebtTaken`,
///   `Mint`, `MintTo`, its `Credit`, the config's `Proceed`.
/// - `CloseDebt`: config, clock read, probe, `DebtClose`, `DebtClosed`, the config's `Proceed`.
/// - `CheckSolvency` `Healthy` (burns): config, clock read, `System`, buffer read, `Proceed`,
///   `Burn`, the config's `Proceed`; `Freeze` (no burn): the same without the burn, plus `Freeze`
///   and `EngineFreezeNewDebt`.
const SET_ENGINE_PARAMS_EXECUTIONS: u32 = 6;
const SET_SLACK_EXECUTIONS: u32 = 5;
const OBSERVE_FEED_EXECUTIONS: u32 = 8;
const SETTLE_DEBT_EXECUTIONS: u32 = 8;
const START_SURPLUS_EXECUTIONS: u32 = 12;
const TAKE_SURPLUS_EXECUTIONS: u32 = 13;
const CLOSE_SURPLUS_EXECUTIONS: u32 = 13;
const START_DEBT_EXECUTIONS: u32 = 9;
const TAKE_DEBT_EXECUTIONS: u32 = 13;
const CLOSE_DEBT_EXECUTIONS: u32 = 7;
const HEALTHY_EXECUTIONS: u32 = 11;
const FREEZE_EXECUTIONS: u32 = 10;

/// `EngineParamsArgs::defaults_for_tests().system_ttl_ms`.
const TTL: u64 = 14_400_000;
/// The lot-3 shortfall `World::book_shortfall` books.
const SHORTFALL: u128 = 10_000;

/// Cycles of the system root `msg` at its config, with `evidence`, signed by `keys`.
fn system_cycles(
    w: &World,
    msg: &EngineMsg,
    keys: &[&Key],
    evidence: &[PublicAccountEvidence],
) -> (u64, Result<(), lee::error::LeeError>) {
    let actors = w.system_actors(msg);
    let root = *actors.first().expect("the root config");
    w.chain
        .cycles_with_evidence(root, &actors, keys, evidence, msg)
}

/// The admin sets the world's engine parameters with `threshold`.
fn set_threshold(w: &mut World, threshold: u128) {
    let params = EngineParamsArgs {
        bad_debt_freeze_threshold: threshold,
        ..World::engine_params()
    };
    let msg = w.set_engine_params_msg(params, None);
    let key = w.admin_key.clone();
    w.send_engine(w.admin, &[&key], &msg)
        .expect("the threshold is set");
}

/// No protocol token: `ObserveFeed`, `SettleDebt`, `CheckSolvency` `Healthy` and `Freeze`.
fn plain_rows(rows: &mut Vec<Row>) {
    let mut w = World::new();
    w.set_now_ms(T);
    assert_eq!(w.book_shortfall(), SHORTFALL);
    let (admin_key, slack) = (w.admin_key.clone(), w.set_slack_msg(30_000, 1));
    rows.push(measured(
        "SetSlack",
        SET_SLACK_EXECUTIONS,
        proxied(&w, w.admin, &admin_key, &slack),
    ));
    let observe = EngineMsg::ObserveFeed {
        config: w.config.account_id,
        collateral_def: w.collateral_def,
        now_ms: T,
    };
    let actors = [w.collateral, w.params, w.oracle, w.chain.clock()];
    rows.push(measured(
        "ObserveFeed",
        OBSERVE_FEED_EXECUTIONS,
        w.chain.cycles(w.collateral, &actors, &[], &observe),
    ));

    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, 4_000);
    let settle = w.settle_debt_msg(100);
    rows.push(measured(
        "SettleDebt",
        SETTLE_DEBT_EXECUTIONS,
        system_cycles(&w, &settle, &[], &[]),
    ));
    w.send_system(&settle, "", &[]).expect("settles 100");

    set_threshold(&mut w, SHORTFALL);
    let check = w.check_solvency_msg();
    rows.push(measured(
        "CheckSolvency (Healthy, burns the buffer)",
        HEALTHY_EXECUTIONS,
        system_cycles(&w, &check, &[], &[]),
    ));
    w.check_solvency().expect("healthy");
    set_threshold(&mut w, World::engine_params().bad_debt_freeze_threshold);
    rows.push(measured(
        "CheckSolvency (Freeze)",
        FREEZE_EXECUTIONS,
        system_cycles(&w, &check, &[], &[]),
    ));
    w.check_solvency().expect("freezes");
    assert!(w.host_frozen());
}

fn token_world() -> World {
    let mut w = World::with_system(EngineParamsArgs {
        protocol_token_enabled: true,
        ..World::engine_params()
    });
    w.set_now_ms(T);
    w
}

/// The surplus auction, then `SetEngineParams` changing a system parameter.
fn surplus_rows(rows: &mut Vec<Row>) {
    let mut w = token_world();
    let (taker_key, taker) = w.chain.key(TAKER);
    // The signer must exist for the simulation to admit it (`World::send_system` funds it too).
    w.chain.fund(taker, 1);
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, 1_500);
    let config = w.config.account_id;
    let start = EngineMsg::StartSurplus {
        config,
        nonce: 0,
        now_ms: T,
    };
    rows.push(measured(
        "StartSurplus",
        START_SURPLUS_EXECUTIONS,
        system_cycles(&w, &start, &[], &[]),
    ));
    w.start_surplus(0).expect("starts");
    for instruction in ["TakeSurplus (partial)", "TakeSurplus (final)"] {
        let take = EngineMsg::TakeSurplus {
            taker,
            coin_to: taker,
            config,
            nonce: 0,
            amount_coin: 250,
            max_protocol_in: TAKER_GENESIS,
            now_ms: T,
        };
        rows.push(measured(
            instruction,
            TAKE_SURPLUS_EXECUTIONS,
            system_cycles(&w, &take, &[&taker_key], &[]),
        ));
        w.take_surplus(0, 250, TAKER_GENESIS).expect("takes");
    }

    w.donate_stable(buffer, 500);
    w.start_surplus(1).expect("the second auction starts");
    w.set_now_ms(T + TTL);
    let close = EngineMsg::CloseSurplus {
        config,
        nonce: 1,
        now_ms: T + TTL,
    };
    rows.push(measured(
        "CloseSurplus",
        CLOSE_SURPLUS_EXECUTIONS,
        system_cycles(&w, &close, &[], &[]),
    ));
    w.close_surplus(1).expect("closes");

    let params = EngineParamsArgs {
        protocol_token_enabled: true,
        surplus_lot: 400,
        ..World::engine_params()
    };
    let set = w.set_engine_params_msg(params, None);
    let (admin, admin_key) = (w.admin, w.admin_key.clone());
    rows.push(measured(
        "SetEngineParams",
        SET_ENGINE_PARAMS_EXECUTIONS,
        proxied(&w, admin, &admin_key, &set),
    ));
}

/// The debt auction on the lot-3 shortfall (the buffer holding still absent at the start).
fn debt_rows(rows: &mut Vec<Row>) {
    let mut w = token_world();
    assert_eq!(w.book_shortfall(), SHORTFALL);
    let (taker_key, taker) = w.chain.key(TAKER);
    w.fund_bidder(TAKER, 1_000);
    let config = w.config.account_id;
    let start = EngineMsg::StartDebt {
        config,
        nonce: 0,
        now_ms: T,
    };
    let evidence = w.buffer_evidence();
    assert_eq!(evidence.len(), 1, "the buffer holding is absent");
    rows.push(measured(
        "StartDebt",
        START_DEBT_EXECUTIONS,
        system_cycles(&w, &start, &[], &evidence),
    ));
    w.start_debt(0).expect("starts");
    let take = EngineMsg::TakeDebt {
        taker,
        protocol_to: taker,
        config,
        nonce: 0,
        amount_coin: 500,
        min_protocol_out: 250,
        now_ms: T,
    };
    rows.push(measured(
        "TakeDebt",
        TAKE_DEBT_EXECUTIONS,
        system_cycles(&w, &take, &[&taker_key], &[]),
    ));
    w.take_debt(0, 500, 250).expect("takes the lot");

    let relist = T + DEBT_RELIST_DELAY_MS;
    w.set_now_ms(relist);
    w.start_debt(1).expect("the second auction starts");
    w.set_now_ms(relist + TTL);
    let close = EngineMsg::CloseDebt {
        config,
        nonce: 1,
        now_ms: relist + TTL,
    };
    rows.push(measured(
        "CloseDebt",
        CLOSE_DEBT_EXECUTIONS,
        system_cycles(&w, &close, &[], &[]),
    ));
    w.close_debt(1).expect("closes");
}

/// The table's row order.
const SYSTEM_ROWS: [&str; 13] = [
    "SetEngineParams",
    "SetSlack",
    "ObserveFeed",
    "SettleDebt",
    "StartSurplus",
    "TakeSurplus (partial)",
    "TakeSurplus (final)",
    "CloseSurplus",
    "StartDebt",
    "TakeDebt",
    "CloseDebt",
    "CheckSolvency (Healthy, burns the buffer)",
    "CheckSolvency (Freeze)",
];

#[test]
fn every_system_instruction_fits_the_gas_cap() {
    let mut rows = Vec::new();
    plain_rows(&mut rows);
    surplus_rows(&mut rows);
    debt_rows(&mut rows);
    rows.sort_by_key(|r| {
        SYSTEM_ROWS
            .iter()
            .position(|name| *name == r.instruction)
            .expect("a listed row")
    });
    assert_eq!(rows.len(), SYSTEM_ROWS.len());
    let markdown = table(&rows);
    println!("{markdown}");
    write_table("cycles-v04-system.md", &markdown);
}

// ---------------------------------------------------------------------------------------------
// The token's public `Transfer`, and the privacy circuit's cost of a shield and of a deshield
// (private holdings of the token, ADR-086). The token program alone is deployed: the rows do not
// touch the engine.
// ---------------------------------------------------------------------------------------------

/// What each row moves.
const TRANSFER_AMOUNT: u128 = 100;
/// What the shield puts into the private holding, and what the deshield takes out.
const SHIELDED: u128 = 400;
const DESHIELDED: u128 = 150;

/// Executions of a public `Transfer`, counted as a debit is everywhere above: the owner's token
/// actor, its holding, then the credit at the recipient's holding.
const TRANSFER_EXECUTIONS: u32 = 3;

/// Budgets of the two `Transfer` rows: the measured figure plus 40_000, rounded up to the next
/// 10_000 (the R9-10 / Plan 13 margin rule of `cycles_plan12.rs`).
const TRANSFER_FRESH_BUDGET: u64 = 100_000;
const TRANSFER_EXISTING_BUDGET: u64 = 100_000;

/// Cycles of a public `Transfer` of [`TRANSFER_AMOUNT`] from `from` to `to`'s holding.
fn transfer_cycles(
    w: &PrivateTokens,
    from: &Key,
    to: AccountId,
) -> (u64, Result<(), lee::error::LeeError>) {
    let from_actor = Actor::new(from.account(), w.token);
    let msg = TokenMsg::Transfer {
        definition: w.definition,
        to,
        amount: TRANSFER_AMOUNT,
    };
    let actors = [from_actor, w.holding(from.account()), w.holding(to)];
    w.chain.cycles(from_actor, &actors, &[from], &msg)
}

#[test]
fn token_transfer_fits_its_budget() {
    let mut w = PrivateTokens::deploy();
    let (_, recipient) = w.chain.key("recipient");
    let a_key = w.a_key.clone();
    let mut rows = vec![measured(
        "Transfer (fresh recipient)",
        TRANSFER_EXECUTIONS,
        transfer_cycles(&w, &a_key, recipient),
    )];
    w.transfer(&a_key, recipient, TRANSFER_AMOUNT)
        .expect("the first transfer creates the recipient's holding");
    assert_eq!(w.balance(recipient), Some(TRANSFER_AMOUNT));
    rows.push(measured(
        "Transfer (existing recipient)",
        TRANSFER_EXECUTIONS,
        transfer_cycles(&w, &a_key, recipient),
    ));
    let markdown = table(&rows);
    println!("{markdown}");
    write_table("cycles-v04-token.md", &markdown);

    for (row, budget) in rows
        .iter()
        .zip([TRANSFER_FRESH_BUDGET, TRANSFER_EXISTING_BUDGET])
    {
        assert!(
            row.cycles <= budget,
            "{}: {} cycles against a budget of {budget}",
            row.instruction,
            row.cycles
        );
    }
}

/// Proves `call` as `PrivateTokens::prove` does, but first meters the public part and prints the
/// executor statistics of the circuit run, labelled `label`. Returns the output and the
/// transaction.
fn metered_proof(
    w: &PrivateTokens,
    label: &str,
    call: Call<'_>,
    mut present: impl FnMut() -> Box<dyn FnMut(Actor) -> SenderPresentation>,
) -> (PrivacyPreservingCircuitOutput, PrivacyPreservingTransaction) {
    let Call {
        root,
        public,
        signers,
        witnesses,
        admitted,
    } = call;
    let authorized: BTreeSet<AccountId> = signers.iter().map(|key| key.account()).collect();
    let input = ProvingInput {
        public_context: PublicExecutionContext::new(signer_marks(&public, &signers), authorized),
        private_witnesses: witnesses,
        ..proving_input(root)
    };
    let simulation = Simulation {
        public_actor_states: w.chain.actor_states(&public),
        admitted_accounts: admitted,
    };
    let public_cycles = lee::simulate_privacy_preserving_transaction(
        &input,
        &simulation,
        w.chain.catalog(),
        present(),
        |_, _| false,
    )
    .unwrap_or_else(|err| panic!("{label}: the public part does not simulate: {err:?}"));
    println!("public part ({label}): cycles={public_cycles}");
    harness::private::require_dev_mode();
    let (output, proof, stats) = execute_and_prove_with_stats(
        input,
        &simulation,
        w.chain.catalog(),
        present(),
        |_, _| false,
        no_seal,
    )
    .unwrap_or_else(|err| panic!("{label}: does not prove: {err:?}"));
    println!(
        "executor statistics ({label}): segments={} total_cycles={} user_cycles={}",
        stats.segments, stats.total_cycles, stats.user_cycles
    );
    let tx = w
        .chain
        .private_tx(output.clone(), proof, &signers, &[])
        .expect("the proof is signed");
    (output, tx)
}

/// Report-only: the public part and the circuit statistics of a token shield and a token deshield.
/// Nothing is asserted but that both prove and settle (they are executor statistics of dev-mode
/// runs, not proving times).
#[test]
fn private_token_rows_are_reported() {
    let keys = private_keys(21);
    let p = keys.account_id();
    let mut w = PrivateTokens::deploy();
    let h = w.private_holding(p, &keys);
    let a_key = w.a_key.clone();
    let (_, to) = w.chain.key("deshield recipient");

    let shield = w.shield_call(&a_key, &keys, p, h, &[], None, SHIELDED);
    let (output, tx) = metered_proof(&w, "shield, first", shield, || {
        Box::new(|_| SenderPresentation::Canonical)
    });
    w.chain.apply_private(&tx).expect("the shield settles");
    let (h_account, holding) = holding_post(&output, w.token, &keys);
    assert_eq!(holding.balance, SHIELDED);

    let deshield = w.deshield_call(&keys, p, &h_account, None, to, DESHIELDED);
    let (token, holding_id) = (w.token, w.private_holding(p, &keys));
    let (output, tx) = metered_proof(&w, "deshield, to a fresh recipient", deshield, || {
        Box::new(spender(
            Actor::new(p, token),
            SenderPresentation::Canonical,
            holding_id,
        ))
    });
    w.chain.apply_private(&tx).expect("the deshield settles");
    assert_eq!(
        holding_post(&output, w.token, &keys).1.balance,
        SHIELDED - DESHIELDED
    );
    assert_eq!(w.balance(to), Some(DESHIELDED));
    assert_eq!(w.supply(), SUPPLY);
}
