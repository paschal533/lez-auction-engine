//! The SDK's plans of the pending slot (Plan 12): `ApplyPending` declares every path's actors
//! with no signer, `CancelPending` goes through the admin's proxy, the admin plans carry the
//! claim and the clock, and the mint bucket's room reads the accounting.

use std::collections::BTreeSet;

use auction_engine_params::args::EngineParamsArgs;
use engine_core::{
    check::fail_text,
    msg::EngineMsg,
    pending::PendingTarget,
    risk_core::{EngineExtArgs, RiskArgs},
};
use harness::{World, expect_revert, pending::T0 as DELAYED_T0, system::TAKER, world::RAY};
use lee::{AccountId, Actor};
use risk_core::RiskError;
use sdk::{
    Deployment, Plan, SetEngineParamsArgs, StateSource, mint_bucket_room, plan_apply_pending,
    plan_cancel_pending, plan_set_engine_params, plan_set_slack,
};

/// The chain time of the bucket worlds, ms: past the longest bucket period, so a fresh bucket is full.
const T0: u64 = 2_000_000_000;
const HOUR_MS: u64 = 3_600_000;

/// The harness chain as the SDK's state source.
struct InProcess<'c>(&'c harness::Chain);

impl StateSource for InProcess<'_> {
    fn actor_state(&self, actor: Actor) -> Option<Vec<u8>> {
        self.0.raw_state(actor)
    }

    fn account_exists(&self, account: AccountId) -> bool {
        self.0.account_exists(account)
    }
}

fn deployment(w: &World) -> Deployment {
    Deployment::load(&InProcess(&w.chain), w.engine, w.config.account_id).expect("config loads")
}

fn set(actors: &[Actor]) -> BTreeSet<Actor> {
    actors.iter().copied().collect()
}

#[test]
fn apply_pending_plan_declares_every_path_actor() {
    let w = World::new();
    let d = deployment(&w);
    for target in [PendingTarget::Config, PendingTarget::Collateral] {
        let plan = plan_apply_pending(&d, w.collateral_def, target, 1_234).expect("plan");
        assert_eq!(plan.root, w.config);
        assert!(plan.signers.is_empty());
        assert!(plan.signer_marks.is_empty());
        assert!(plan.evidence.is_empty());
        assert_eq!(plan.actors.len(), 6, "no actor is declared twice");
        assert_eq!(
            set(&plan.actors),
            set(&[
                w.config,
                w.chain.clock(),
                w.accounting,
                w.collateral,
                w.params,
                w.oracle
            ])
        );
        assert_eq!(set(&plan.actors), set(&w.apply_pending_actors()));
        let decoded: EngineMsg = borsh::from_slice(&plan.message).expect("an engine message");
        assert_eq!(
            decoded,
            EngineMsg::ApplyPending {
                config: w.config.account_id,
                target,
                now_ms: 1_234
            }
        );
        assert_eq!(
            plan.message,
            borsh::to_vec(&w.apply_pending_msg(target, 1_234)).expect("encodes")
        );
    }
}

#[test]
fn cancel_pending_plan_is_marked_for_the_admin_proxy() {
    let w = World::new();
    let d = deployment(&w);
    let proxy = Actor::new(w.admin, w.engine);
    for target in [PendingTarget::Config, PendingTarget::Collateral] {
        let plan = plan_cancel_pending(&InProcess(&w.chain), &d, target).expect("plan");
        assert_eq!(plan.root, proxy);
        assert_eq!(plan.signers, vec![w.admin]);
        assert_eq!(plan.signer_marks, vec![proxy]);
        assert!(plan.evidence.is_empty());
        assert_eq!(plan.actors, vec![proxy, w.config, w.collateral]);
        assert_eq!(
            plan.message,
            borsh::to_vec(&w.cancel_pending_msg(target)).expect("encodes")
        );
    }
}

#[test]
fn cancel_pending_plan_without_collateral_declares_proxy_and_config() {
    let mut w = World::bare();
    let (key, init) = (w.admin_key.clone(), w.init_msg());
    w.send_engine(w.admin, &[&key], &init).expect("init");
    let d = deployment(&w);
    let plan = plan_cancel_pending(&InProcess(&w.chain), &d, PendingTarget::Config).expect("plan");
    assert_eq!(plan.actors, vec![Actor::new(w.admin, w.engine), w.config]);
}

#[test]
fn set_engine_params_plan_carries_now_and_the_clock() {
    let mut w = World::new();
    w.set_now_ms(T0);
    let args = SetEngineParamsArgs {
        salt: harness::world::SALT,
        params: World::engine_params(),
        ref_oracle: None,
        ext: EngineExtArgs::legacy(),
        now_ms: 777,
    };
    let plan = plan_set_engine_params(&InProcess(&w.chain), w.engine, w.admin, args)
        .expect("set-engine-params plan");
    assert!(plan.actors.contains(&w.chain.clock()));
    let decoded: EngineMsg = borsh::from_slice(&plan.message).expect("an engine message");
    assert!(matches!(
        decoded,
        EngineMsg::SetEngineParams { now_ms: 777, .. }
    ));

    let d = deployment(&w);
    let slack = plan_set_slack(&InProcess(&w.chain), &d, w.admin, 30_000, 1, 888).expect("plan");
    assert!(slack.actors.contains(&w.chain.clock()));
    let decoded: EngineMsg = borsh::from_slice(&slack.message).expect("an engine message");
    assert!(matches!(decoded, EngineMsg::SetSlack { now_ms: 888, .. }));
}

/// Plan 5's lot-3 shortfall booked with the protocol token at `RAY / 9`: a half-lot take mints
/// 2_250 (the mint bucket's own test world).
fn bucket_world(ext: EngineExtArgs) -> World {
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
        ext,
    );
    w.set_now_ms(T0);
    w.book_shortfall();
    w.fund_bidder(TAKER, 1_000);
    w
}

#[test]
fn mint_bucket_room_reads_the_accounting() {
    let legacy = bucket_world(EngineExtArgs::legacy());
    assert_eq!(
        mint_bucket_room(&InProcess(&legacy.chain), &deployment(&legacy), T0),
        Ok(None)
    );

    let mut w = bucket_world(EngineExtArgs {
        mint_bucket_cap: 4_000,
        mint_bucket_period_ms: HOUR_MS,
        ..EngineExtArgs::legacy()
    });
    let d = deployment(&w);
    assert_eq!(
        mint_bucket_room(&InProcess(&w.chain), &d, T0),
        Ok(Some(4_000))
    );
    w.start_debt(0).expect("starts");
    w.take_debt(0, 250, 0).expect("takes");
    assert_eq!(w.accounting_state().total_protocol_minted, 2_250);
    assert_eq!(
        mint_bucket_room(&InProcess(&w.chain), &d, T0),
        Ok(Some(1_750))
    );
}

/// The delay of the simulated worlds, ms.
const DELAY: u64 = 86_400_000;
/// How long after its claim a queued change is due, ms: the world's slack plus the delay.
const DUE: u64 = harness::world::SLACK_MS + DELAY;

/// Sends `plan` in the in-process chain, as the SDK's session would: the plan's own root, actors
/// and message, signed by `keys`.
fn send_plan(
    w: &mut World,
    plan: &Plan,
    keys: &[&harness::Key],
) -> Result<Vec<lee_core::program::TransactionEvent>, lee::error::LeeError> {
    let msg: EngineMsg = borsh::from_slice(&plan.message).expect("an engine message");
    w.chain.send(plan.root, &plan.actors, keys, &msg)
}

/// A plan queueing a loosening (`global_cap + 1`) at the world's time.
fn queue_plan(w: &World) -> Plan {
    let current = w.config_state().engine_change();
    let params = EngineParamsArgs {
        global_cap: current.params.global_cap.checked_add(1).expect("fits"),
        ..current.params
    };
    let args = SetEngineParamsArgs {
        salt: harness::world::SALT,
        params,
        ref_oracle: current.ref_oracle,
        ext: current.ext,
        now_ms: w.now_ms,
    };
    plan_set_engine_params(&InProcess(&w.chain), w.engine, w.admin, args).expect("queue plan")
}

#[test]
fn plans_simulate_queue_early_apply_apply_and_cancel_on_empty() {
    let mut w = World::new_delayed(DELAY);
    let key = w.admin_key.clone();
    let cap = w.config_state().global_cap;

    // Queue: a raised cap waits.
    let queue = queue_plan(&w);
    send_plan(&mut w, &queue, &[&key]).expect("the loosening queues");
    assert!(w.config_state().ext.pending_change.is_some());
    assert_eq!(w.config_state().global_cap, cap);

    // An early apply, built from the plan, is refused with 6080.
    let d = deployment(&w);
    w.set_now_ms(DELAYED_T0 + DUE - 1);
    let early = plan_apply_pending(&d, w.collateral_def, PendingTarget::Config, w.now_ms)
        .expect("apply plan");
    expect_revert(
        send_plan(&mut w, &early, &[]),
        &fail_text(RiskError::ChangeNotDue),
    );
    assert!(w.config_state().ext.pending_change.is_some());
    assert_eq!(w.config_state().global_cap, cap);

    // Once due, anyone applies it.
    w.set_now_ms(DELAYED_T0 + DUE);
    let due = plan_apply_pending(&d, w.collateral_def, PendingTarget::Config, w.now_ms)
        .expect("apply plan");
    send_plan(&mut w, &due, &[]).expect("the due change applies");
    assert_eq!(w.config_state().global_cap, cap + 1);
    assert_eq!(w.config_state().ext.pending_change, None);

    // Cancelling an empty slot is refused with 6081.
    let cancel =
        plan_cancel_pending(&InProcess(&w.chain), &d, PendingTarget::Config).expect("cancel plan");
    expect_revert(
        send_plan(&mut w, &cancel, &[&key]),
        &fail_text(RiskError::NoPendingChange),
    );
}

#[test]
fn apply_plan_on_a_config_without_a_collateral_type() {
    // `Init` only: no `SetCollateral`, so the collateral actor the plan declares does not exist.
    let mut w = World::bare();
    let ext = EngineExtArgs {
        loosen_delay_ms: DELAY,
        ..EngineExtArgs::legacy()
    };
    let key = w.admin_key.clone();
    let init = w.init_msg_ext(World::engine_params(), ext, None, None);
    w.send_engine(w.admin, &[&key], &init).expect("init");
    w.set_now_ms(DELAYED_T0);
    assert_eq!(w.config_state().collateral_def, None);

    let queue = queue_plan(&w);
    send_plan(&mut w, &queue, &[&key]).expect("the loosening queues");
    assert!(w.config_state().ext.pending_change.is_some());

    let d = deployment(&w);
    w.set_now_ms(DELAYED_T0 + DUE);
    let due = plan_apply_pending(&d, w.collateral_def, PendingTarget::Config, w.now_ms)
        .expect("apply plan");
    send_plan(&mut w, &due, &[]).expect("the due change applies without a collateral type");
    assert_eq!(w.config_state().ext.pending_change, None);
}
