//! The system instructions' plans (rows 1, 3, 9-16) against the in-process harness: each declares
//! exactly the actors its run touches (leave-one-out), with the may-touch actors of ruling R-8b,
//! and none carries evidence for the buffer.

use auction_engine_params::args::{DEBT_RELIST_DELAY_MS, EngineParamsArgs};
use engine_core::{msg::EngineMsg, system_state::SystemPhase};
use harness::{
    Key, World,
    system::{TAKER, TAKER_GENESIS},
    world::{RAY, SALT},
};
use lee::Actor;
use sdk::{
    Deployment, Plan, SdkError, SetEngineParamsArgs, TakeArgs, buffer_evidence, fit_gas,
    plan_check_solvency, plan_close_debt, plan_close_surplus, plan_observe_feed,
    plan_set_engine_params, plan_settle_debt, plan_start_debt, plan_start_surplus, plan_take_debt,
    plan_take_surplus,
};

use super::{InProcess, T, deployment, set, simulate, without};

/// The lot-3 shortfall `World::book_shortfall` books.
const U: u128 = 10_000;
/// `EngineParamsArgs::defaults_for_tests().system_ttl_ms`.
const TTL: u64 = 14_400_000;

fn encode(msg: &EngineMsg) -> Vec<u8> {
    borsh::to_vec(msg).expect("encodes")
}

fn token_params() -> EngineParamsArgs {
    EngineParamsArgs {
        protocol_token_enabled: true,
        ..World::engine_params()
    }
}

/// `World::with_system(params)` at `T`.
fn system_world(params: EngineParamsArgs) -> World {
    let mut w = World::with_system(params);
    w.set_now_ms(T);
    w
}

/// Simulates `plan` (it must pass and fit the gas cap); then the plan without each declared actor
/// in turn must fail as `UndeclaredActor` naming that actor's account, so every declared actor is
/// one the run reads or writes; then applies it signed by `keys` and checks every actor it
/// changed is declared. Together: the declared actors are exactly the touched ones.
fn run_exact(w: &mut World, label: &str, plan: &Plan, keys: &[&Key]) {
    run_with(w, label, plan, keys, &Touch::default());
}

/// [`run_exact`] for a path whose plan also declares the may-touch actors `may` (ruling R-8b:
/// actors the run reaches only if another party moves state first). Each must be declared; they
/// are exempt from the leave-one-out, every other declared actor stays exact.
fn run_may(w: &mut World, label: &str, plan: &Plan, keys: &[&Key], may: &[Actor]) {
    let touch = Touch {
        may,
        ..Touch::default()
    };
    run_with(w, label, plan, keys, &touch);
}

/// [`run_exact`] for a take, which pays the holding `credited` and sends it nothing else. The
/// token's credit is an async message, bound at settlement and not in simulation (plan risk R2),
/// so the leave-one-out of that actor is made by sending: the plan without it is refused
/// `UnboundAsyncDestination` naming it. Every other declared actor is checked as in [`run_exact`].
fn run_paying(w: &mut World, label: &str, plan: &Plan, keys: &[&Key], credited: Actor) {
    let touch = Touch {
        credited: &[credited],
        ..Touch::default()
    };
    run_with(w, label, plan, keys, &touch);
}

/// The declared actors of a plan that the leave-one-out by simulation does not cover.
#[derive(Default)]
struct Touch<'a> {
    /// Reached only if another party moves state first: exempt.
    may: &'a [Actor],
    /// Reached only by an async credit: left out, the send (not the simulation) is refused.
    credited: &'a [Actor],
}

fn run_with(w: &mut World, label: &str, plan: &Plan, keys: &[&Key], touch: &Touch<'_>) {
    for actor in touch.may.iter().chain(touch.credited) {
        assert!(
            plan.actors.contains(actor),
            "{label}: {actor:?} is not declared"
        );
    }
    let cycles = simulate(w, plan).unwrap_or_else(|err| panic!("{label} simulates: {err}"));
    fit_gas(cycles).unwrap_or_else(|err| panic!("{label} fits the gas cap: {err}"));
    let msg: EngineMsg = borsh::from_slice(&plan.message).expect("an engine message");
    for left_out in plan
        .actors
        .iter()
        .filter(|actor| !touch.may.contains(actor))
    {
        let narrower = without(plan, *left_out);
        if touch.credited.contains(left_out) {
            simulate(w, &narrower)
                .unwrap_or_else(|err| panic!("{label} without {left_out:?} simulates: {err}"));
            let sent =
                w.chain
                    .send_with_evidence(plan.root, &narrower.actors, keys, &plan.evidence, &msg);
            let reason = match sent {
                Err(err) => format!("{err} {err:?}"),
                Ok(_) => panic!("{label} without the credited {left_out:?} applied"),
            };
            assert!(
                reason.contains("UnboundAsyncDestination")
                    && reason.contains(&left_out.account_id.to_string()),
                "{label} without the credited {left_out:?}: {reason}"
            );
            continue;
        }
        match simulate(w, &narrower) {
            // LEZ refuses a message whose root is not declared before running anything.
            Err(SdkError::WouldRevert(reason)) if *left_out == plan.root => assert!(
                reason.contains("Root actor is not declared"),
                "{label} without its root: {reason}"
            ),
            Err(SdkError::WouldRevert(reason)) => assert!(
                reason.contains("UndeclaredActor")
                    && reason.contains(&left_out.account_id.to_string()),
                "{label} without {left_out:?}: {reason}"
            ),
            other => panic!("{label} without {left_out:?} still simulates: {other:?}"),
        }
    }
    w.chain
        .send_with_evidence(plan.root, &plan.actors, keys, &plan.evidence, &msg)
        .unwrap_or_else(|err| panic!("{label} applies: {err}"));
    let declared = set(&plan.actors);
    for actor in w.chain.changed_actors() {
        assert!(
            declared.contains(&actor),
            "{label}: changed {actor:?} is not declared"
        );
    }
}

/// The admin's `SetEngineParams` plan for `params` and `ref_oracle`, checked against World's.
fn set_params(w: &World, params: EngineParamsArgs, ref_oracle: Option<Actor>) -> Plan {
    let args = SetEngineParamsArgs {
        salt: SALT,
        params: params.clone(),
        ref_oracle,
        ext: risk_core::EngineExtArgs::legacy(),
        now_ms: w.now_ms,
    };
    let plan = plan_set_engine_params(&InProcess(&w.chain), w.engine, w.admin, args)
        .expect("set-engine-params plan");
    assert_eq!(
        plan.message,
        encode(&w.set_engine_params_msg(params, ref_oracle))
    );
    assert_eq!(plan.root, Actor::new(w.admin, w.engine));
    assert_eq!(plan.signers, vec![w.admin]);
    assert!(plan.evidence.is_empty());
    plan
}

/// What an implicit settle's burn touches besides the buffer (which every system plan that reads
/// it declares anyway): the stablecoin definition, whose supply the burn lowers.
fn burn_definition(d: &Deployment) -> Actor {
    d.holding(d.stable_def)
}

/// Important 1 (ruling R-8b): a `CheckSolvency` planned while the buffer is empty stays valid
/// after anyone credits the buffer 1 unit. The plan declared the burn this now makes (and the
/// host), so the check freezes instead of reverting at its full gas limit.
#[test]
fn check_solvency_plan_survives_a_donation_to_the_buffer() {
    let mut w = World::new();
    w.set_now_ms(T);
    assert_eq!(w.book_shortfall(), U);
    let d = deployment(&w);
    let plan = plan_check_solvency(&InProcess(&w.chain), &d, T).expect("check plan");
    let buffer = w.buffer().account_id;
    assert!(plan.evidence.is_empty(), "the buffer needs no evidence");
    assert_eq!(w.stable_balance(buffer), 0, "planned on an empty buffer");
    w.donate_stable(buffer, 1);
    let msg: EngineMsg = borsh::from_slice(&plan.message).expect("an engine message");
    w.chain
        .send_with_evidence(plan.root, &plan.actors, &[], &plan.evidence, &msg)
        .expect("the stale plan still applies");
    assert!(w.host_frozen());
    let acc = w.accounting_state();
    assert_eq!((acc.unbacked_debt, acc.total_debt_settled), (U - 1, 1));
    assert_eq!(w.stable_balance(buffer), 0, "the donation was burned");
}

/// No protocol token: `ObserveFeed`, `SetEngineParams` without a locked change, `SettleDebt`
/// with and without a burn, `CheckSolvency` `Healthy` (with and without a burn) and `Freeze`.
fn no_token_paths() {
    let mut w = World::new();
    w.set_now_ms(T);
    assert_eq!(w.book_shortfall(), U);
    let admin_key = w.admin_key.clone();
    let d = deployment(&w);
    assert_eq!((d.protocol_def, d.ref_oracle), (w.protocol_def(), None));

    let observe = plan_observe_feed(&d, w.collateral_def, T).expect("observe plan");
    assert_eq!(observe.root, w.collateral);
    assert!(observe.signers.is_empty() && observe.evidence.is_empty());
    run_exact(&mut w, "observe_feed", &observe, &[]);

    // Review Focus 1: the buffer is an empty holding and reads as 0, so nothing burns.
    let settle = plan_settle_debt(&InProcess(&w.chain), &d, u128::MAX).expect("settle plan");
    assert_eq!(settle.message, encode(&w.settle_debt_msg(u128::MAX)));
    assert_eq!((settle.root, settle.evidence.len()), (w.config, 0));
    assert!(settle.signers.is_empty());
    let burn = [burn_definition(&d)];
    run_may(&mut w, "settle_debt (empty buffer)", &settle, &[], &burn);

    // No locked field changes: the accounting is not asked.
    let threshold_u = EngineParamsArgs {
        bad_debt_freeze_threshold: U,
        ..World::engine_params()
    };
    let set_u = set_params(&w, threshold_u, None);
    assert!(!set_u.actors.contains(&w.accounting));
    // No change here queues, so the clock is declared and never reached (may-touch).
    let clock = w.chain.clock();
    run_may(
        &mut w,
        "set_engine_params (threshold)",
        &set_u,
        &[&admin_key],
        &[clock],
    );

    let healthy = plan_check_solvency(&InProcess(&w.chain), &d, T).expect("check plan");
    assert_eq!(healthy.message, encode(&w.check_solvency_msg()));
    // No protocol token: the config can always freeze, so the host is declared (may-touch).
    let burn_or_freeze = [burn[0], w.params];
    run_may(
        &mut w,
        "check_solvency (Healthy, empty buffer)",
        &healthy,
        &[],
        &burn_or_freeze,
    );

    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, 4_000);
    let settle = plan_settle_debt(&InProcess(&w.chain), &d, 100).expect("settle plan");
    assert!(settle.evidence.is_empty());
    run_exact(&mut w, "settle_debt (burns 100)", &settle, &[]);
    let healthy = plan_check_solvency(&InProcess(&w.chain), &d, T).expect("check plan");
    let host = w.params;
    run_may(
        &mut w,
        "check_solvency (Healthy, burns)",
        &healthy,
        &[],
        &[host],
    );
    assert_eq!(w.accounting_state().unbacked_debt, U - 4_000);

    let set_low = set_params(&w, World::engine_params(), None);
    // No change here queues, so the clock is declared and never reached (may-touch).
    let clock = w.chain.clock();
    run_may(
        &mut w,
        "set_engine_params (threshold back)",
        &set_low,
        &[&admin_key],
        &[clock],
    );
    w.donate_stable(buffer, 100);
    let freeze = plan_check_solvency(&InProcess(&w.chain), &d, T).expect("check plan");
    assert!(freeze.actors.contains(&w.params), "Freeze asks the host");
    run_exact(&mut w, "check_solvency (Freeze, burns 100)", &freeze, &[]);
    assert!(w.host_frozen());
    assert_eq!(w.accounting_state().unbacked_debt, U - 4_100);
}

/// The surplus auction with a reference oracle (never published: the admin price): start, a
/// partial and a final take, a sweeping close, then `SetEngineParams` changing a locked field.
fn surplus_paths() {
    let mut w = system_world(EngineParamsArgs {
        ref_oracle_enabled: true,
        ..token_params()
    });
    let (taker_key, taker) = w.chain.key(TAKER);
    let admin_key = w.admin_key.clone();
    let d = deployment(&w);
    let ref_oracle = d.ref_oracle.expect("a reference oracle");
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, 1_500);

    let start = plan_start_surplus(&InProcess(&w.chain), &d, 0, T).expect("start plan");
    assert!(start.evidence.is_empty() && start.actors.contains(&ref_oracle));
    // No debt to settle, so nothing burns; the definition is declared all the same, since the
    // new vault's initialisation asks it (the leave-one-out below shows it is needed).
    assert!(start.actors.contains(&d.holding(d.stable_def)));
    run_exact(&mut w, "start_surplus", &start, &[]);
    // The taker's own account holds the protocol token; its stablecoin is paid elsewhere.
    let pay_to = w.holding_account(taker, w.stable_def);
    for (label, amount_coin) in [
        ("take_surplus (partial)", 250),
        ("take_surplus (final)", 250),
    ] {
        let args = TakeArgs {
            taker,
            pay_to,
            nonce: 0,
            amount_coin,
            limit: TAKER_GENESIS,
            now_ms: T,
        };
        let take = plan_take_surplus(&d, args).expect("take plan");
        assert_eq!(
            (take.signers.clone(), take.evidence.len()),
            (vec![taker], 0)
        );
        run_paying(&mut w, label, &take, &[&taker_key], d.holding(pay_to));
    }
    assert_eq!(w.surplus_state(0).phase, SystemPhase::Ended);

    w.donate_stable(buffer, 500);
    w.start_surplus(1)
        .expect("the second surplus auction starts");
    w.set_now_ms(T + TTL);
    let close = plan_close_surplus(&InProcess(&w.chain), &d, 1, T + TTL).expect("close plan");
    assert!(close.evidence.is_empty());
    run_exact(&mut w, "close_surplus (sweeps the lot)", &close, &[]);

    let lot = EngineParamsArgs {
        ref_oracle_enabled: true,
        surplus_lot: 400,
        ..token_params()
    };
    let set_lot = set_params(&w, lot, Some(ref_oracle));
    assert!(set_lot.actors.contains(&w.accounting), "a locked field");
    // No change here queues, so the clock is declared and never reached (may-touch).
    let clock = w.chain.clock();
    run_may(
        &mut w,
        "set_engine_params (system)",
        &set_lot,
        &[&admin_key],
        &[clock],
    );
}

/// The debt auction on the lot-3 shortfall: `CheckSolvency` `NoAction`, start, a partial and a
/// final take, then a second auction closed after the TTL.
fn debt_paths() {
    let mut w = system_world(EngineParamsArgs {
        ref_oracle_enabled: true,
        ..token_params()
    });
    assert_eq!(w.book_shortfall(), U);
    // The taker's own account holds the protocol token (the genesis), so it pays a debt take
    // from another account, its stablecoin holding, which signs.
    let (_, identity) = w.chain.key(TAKER);
    w.fund_bidder(TAKER, 1_000);
    let taker = w.holding_account(identity, w.stable_def);
    let taker_key = w.holding_key(identity, w.stable_def).expect("its key");
    let d = deployment(&w);
    let ref_oracle = d.ref_oracle.expect("a reference oracle");
    let burn = [burn_definition(&d)];

    let check = plan_check_solvency(&InProcess(&w.chain), &d, T).expect("check plan");
    assert!(check.evidence.is_empty(), "the buffer needs no evidence");
    assert!(check.actors.contains(&ref_oracle));
    // `freeze_on_bad_debt`: the config can freeze, so the host is declared (may-touch).
    let burn_or_freeze = [burn[0], w.params];
    run_may(
        &mut w,
        "check_solvency (NoAction)",
        &check,
        &[],
        &burn_or_freeze,
    );
    // The buffer is still an empty holding: it reads as 0 and nothing burns.
    assert_eq!(
        w.token_holding(d.buffer().account_id).map(|h| h.balance),
        Some(0)
    );
    let start = plan_start_debt(&InProcess(&w.chain), &d, 0, T).expect("start plan");
    assert!(start.evidence.is_empty() && start.actors.contains(&ref_oracle));
    run_may(&mut w, "start_debt (empty buffer)", &start, &[], &burn);
    for (label, amount_coin, limit) in [
        ("take_debt (partial)", 300, 150),
        ("take_debt (final)", 200, 0),
    ] {
        let args = TakeArgs {
            taker,
            pay_to: identity,
            nonce: 0,
            amount_coin,
            limit,
            now_ms: T,
        };
        let take = plan_take_debt(&d, args).expect("take plan");
        assert_eq!(
            (take.signers.clone(), take.evidence.len()),
            (vec![taker], 0)
        );
        run_paying(&mut w, label, &take, &[&taker_key], d.holding(identity));
    }

    let relist = T + DEBT_RELIST_DELAY_MS;
    w.set_now_ms(relist);
    w.start_debt(1).expect("the second debt auction starts");
    w.set_now_ms(relist + TTL);
    let close = plan_close_debt(&d, 1, relist + TTL).expect("close plan");
    assert!(close.signers.is_empty() && close.evidence.is_empty());
    run_exact(&mut w, "close_debt", &close, &[]);
}

/// Each system plan declares exactly the actors its in-process run touches: whatever the run
/// changed is declared, and leaving out any declared actor fails the simulation (closing Plan 5's
/// tautology minor). Paths whose actors depend on state are each run.
#[test]
fn system_plans_declare_every_touched_actor() {
    no_token_paths();
    surplus_paths();
    debt_paths();
}

/// The four plans whose accounting reads the buffer, built on `w`'s state.
fn buffer_readers(w: &World, d: &Deployment) -> Vec<(&'static str, Plan)> {
    let src = InProcess(&w.chain);
    vec![
        ("settle_debt", plan_settle_debt(&src, d, u128::MAX)),
        ("check_solvency", plan_check_solvency(&src, d, T)),
        ("start_debt", plan_start_debt(&src, d, 0, T)),
        ("start_surplus", plan_start_surplus(&src, d, 0, T)),
    ]
    .into_iter()
    .map(|(label, plan)| (label, plan.expect("plan")))
    .collect()
}

/// Review Focus 1 on upstream's token (plan finding F9; this test was
/// `system_plans_attach_buffer_evidence_only_when_absent`): the buffer is a stablecoin holding
/// from `Init` on, so the plans whose accounting reads it carry no evidence, whether it is empty
/// or holds something, and simulate as built. What the read needs is the buffer declared: without
/// it the simulation names it. Takes and closes never carry evidence. (`start_surplus` reverts on
/// the shortfall either way: its simulation must report the engine's error.)
#[test]
fn system_plans_carry_no_buffer_evidence() {
    let mut w = system_world(token_params());
    assert_eq!(w.book_shortfall(), U);
    let d = deployment(&w);
    let buffer = d.buffer();

    assert_eq!(
        w.token_holding(buffer.account_id)
            .map(|held| (held.definition_id, held.balance)),
        Some((d.stable_def, 0)),
        "an empty stablecoin holding"
    );
    assert!(buffer_evidence(&InProcess(&w.chain), &d).is_empty());
    for (label, plan) in buffer_readers(&w, &d) {
        assert!(plan.evidence.is_empty(), "{label}");
        match simulate(&w, &without(&plan, buffer)) {
            Err(SdkError::WouldRevert(reason)) => assert!(
                reason.contains("UndeclaredActor")
                    && reason.contains(&buffer.account_id.to_string()),
                "{label} without the buffer: {reason}"
            ),
            other => panic!("{label} without the buffer: {other:?}"),
        }
        match (label, simulate(&w, &plan)) {
            // A refused op declares only what runs before the refusal: the simulation reports
            // the engine's own error, not an undeclared actor.
            ("start_surplus", Err(SdkError::WouldRevert(reason))) => assert!(
                reason.contains("Program error") && !reason.contains("UndeclaredActor"),
                "the shortfall refuses the start: {reason}"
            ),
            ("start_surplus", other) => panic!("start_surplus on a shortfall: {other:?}"),
            (_, result) => {
                result.unwrap_or_else(|err| panic!("{label} reads 0: {err}"));
            }
        }
    }

    w.donate_stable(buffer.account_id, 100);
    assert!(buffer_evidence(&InProcess(&w.chain), &d).is_empty());
    for (label, plan) in buffer_readers(&w, &d) {
        assert!(plan.evidence.is_empty(), "{label}: the buffer holds 100");
        if label != "start_surplus" {
            simulate(&w, &plan).unwrap_or_else(|err| panic!("{label}: {err}"));
        }
    }
    let take = TakeArgs {
        taker: w.chain.key(TAKER).1,
        pay_to: w.chain.key(TAKER).1,
        nonce: 0,
        amount_coin: 100,
        limit: 0,
        now_ms: T,
    };
    let src = InProcess(&w.chain);
    for plan in [
        plan_take_surplus(&d, take),
        plan_take_debt(&d, take),
        plan_close_surplus(&src, &d, 0, T),
        plan_close_debt(&d, 0, T),
    ] {
        assert!(plan.expect("plan").evidence.is_empty());
    }
}

/// Final Minor 1: an enabled reference oracle at a key account that was never funded. The timed
/// system plans need its `Key` evidence (the chain does not record the public key, so the caller
/// supplies it), then simulate and price at the admin price: the guest reads the absent account
/// as `Undecodable` (an empty reply). `SettleDebt` does not read the oracle and needs none.
#[test]
fn unfunded_reference_oracle_is_admitted_and_prices_at_the_admin_price() {
    let mut w = World::bare();
    let (oracle_key, account) = w.chain.key("unfunded-oracle");
    let oracle = Actor::new(account, w.oracle.program_account_id);
    let enabled = EngineParamsArgs {
        ref_oracle_enabled: true,
        ..token_params()
    };
    w.init_system(enabled, Some(oracle));
    w.set_now_ms(T);
    assert!(!w.chain.account_exists(account), "never funded");
    let buffer = w.buffer().account_id;
    w.donate_stable(buffer, 1_500);
    let bare = deployment(&w);
    let src = InProcess(&w.chain);
    match plan_check_solvency(&src, &bare, T) {
        Err(SdkError::MissingState(reason)) => assert!(reason.contains("reference oracle")),
        other => panic!("without the oracle's evidence: {other:?}"),
    }
    plan_settle_debt(&src, &bare, u128::MAX).expect("settle_debt reads no oracle");

    let key = oracle_key.evidence();
    let d = bare.with_ref_oracle_evidence(key.clone());
    let check = plan_check_solvency(&src, &d, T).expect("check plan");
    let start = plan_start_surplus(&src, &d, 0, T).expect("start plan");
    for plan in [&check, &start] {
        assert_eq!(
            plan.evidence,
            vec![key.clone()],
            "only the oracle is absent"
        );
        let without = Plan {
            evidence: Vec::new(),
            ..plan.clone()
        };
        match simulate(&w, &without) {
            Err(SdkError::WouldRevert(reason)) => assert!(reason.contains("UnadmittedPublicActor")),
            other => panic!("without the evidence: {other:?}"),
        }
    }
    simulate(&w, &check).unwrap_or_else(|err| panic!("check_solvency simulates: {err}"));
    run_exact(&mut w, "start_surplus (unfunded oracle)", &start, &[]);
    assert_eq!(w.surplus_state(0).ref_ray, 2 * RAY, "the admin price");
    assert_eq!(w.chain.raw_state(oracle), None, "still no oracle state");
}

/// The `price_probe` guest's state: always answer the standard price read with this price of the
/// protocol token, `price_q64` stablecoin per token at `T`.
struct StandardPrice(Vec<u8>);

impl StandardPrice {
    fn new(w: &World, price_q64: u128) -> Self {
        const FIXED: u8 = 1;
        let token = w.protocol_def();
        let state = [
            &[FIXED][..],
            token.value(),
            w.stable_def.value(),
            &price_q64.to_le_bytes(),
            &T.to_le_bytes(),
            &[9; 32],
            &0_u128.to_le_bytes(),
        ];
        Self(state.concat())
    }
}

impl borsh::BorshSerialize for StandardPrice {
    fn serialize<W: borsh::io::Write>(&self, writer: &mut W) -> borsh::io::Result<()> {
        writer.write_all(&self.0)
    }
}

/// An oracle that answers the standard price read (`ref_scale` 2, ADR-092 decision D7) computes
/// its price on chain, so a plan cannot tell whether a start succeeds. Here the admin's price
/// alone would mint over the cap and refuse the debt auction, and the oracle's price, within the
/// clamp, lets it start: the plan declares the auction all the same, and applies.
#[test]
fn a_start_priced_by_a_standard_oracle_declares_its_auction() {
    let defaults = token_params();
    // At the admin's price of 2: `debt_lot / 2`, less the initial discount.
    let bps = 10_000 - u128::from(defaults.debt_initial_discount_bps);
    let at_admin = defaults.debt_lot / 2 * bps / 10_000;
    let params = EngineParamsArgs {
        ref_oracle_enabled: true,
        max_mint_per_auction: at_admin - 1,
        ..defaults
    };
    let mut w = World::bare();
    let (feed_key, account) = w.chain.key("feed");
    w.chain.fund(account, 1);
    let feed = Actor::new(account, w.chain.program("price_probe"));
    let ext = risk_core::EngineExtArgs {
        ref_scale: risk_core::REF_SCALE_STANDARD,
        ..risk_core::EngineExtArgs::legacy()
    };
    let (args, risk) = (World::collateral_args(), risk_core::RiskArgs::legacy());
    w.init_system_with_ext(params, Some(feed), args, risk, ext);
    w.set_now_ms(T);
    assert_eq!(w.book_shortfall(), U);
    let d = deployment(&w);

    let store = |w: &mut World, price_q64| {
        let price = StandardPrice::new(w, price_q64);
        w.chain
            .send(feed, &[feed], &[&feed_key], &price)
            .expect("the feed publishes");
    };
    let one = 1_u128 << 64;
    let plan = |w: &World| plan_start_debt(&InProcess(&w.chain), &d, 0, T).expect("start plan");
    store(&mut w, 2 * one);
    let refused = simulate(&w, &plan(&w));
    assert!(
        matches!(&refused, Err(SdkError::WouldRevert(reason)) if reason.contains("6055")),
        "at the admin's price the start is refused by the engine: {refused:?}"
    );
    store(&mut w, 9 * one / 4);
    let start = plan(&w);
    assert!(start.actors.contains(&d.debt(0)));
    let burn = [burn_definition(&d)];
    run_may(&mut w, "start_debt (standard price)", &start, &[], &burn);

    let surplus = plan_start_surplus(&InProcess(&w.chain), &d, 0, T).expect("start plan");
    assert!(surplus.actors.contains(&d.surplus(0)));
    assert!(surplus.actors.contains(&d.surplus_vault(0)));
}
