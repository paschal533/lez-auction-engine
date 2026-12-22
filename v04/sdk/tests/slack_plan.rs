//! The `SetSlack` plan (ADR-064): the admin's proxy, the config, the clock and, when a collateral type is
//! recorded, the collateral actor; nothing else.

use engine_core::msg::EngineMsg;
use harness::World;
use lee::{AccountId, Actor};
use sdk::{Deployment, StateSource, plan_accept_host_oracle, plan_set_slack};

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

#[test]
fn plan_set_slack_declares_proxy_config_and_collateral() {
    let w = World::new();
    let d = Deployment::load(&InProcess(&w.chain), w.engine, w.config.account_id)
        .expect("config loads");
    let plan = plan_set_slack(&InProcess(&w.chain), &d, w.admin, 30_000, 1, w.now_ms)
        .expect("set-slack plan");
    let proxy = Actor::new(w.admin, w.engine);
    assert_eq!(plan.root, proxy);
    assert_eq!(
        plan.actors,
        vec![proxy, w.config, w.chain.clock(), w.collateral]
    );
    assert_eq!(plan.signers, vec![w.admin]);
    assert!(plan.evidence.is_empty());
    assert_eq!(
        plan.message,
        borsh::to_vec(&w.set_slack_msg(30_000, 1)).expect("encodes")
    );
    let decoded: EngineMsg = borsh::from_slice(&plan.message).expect("an engine message");
    assert!(matches!(
        decoded,
        EngineMsg::SetSlack {
            slack_ms: 30_000,
            ..
        }
    ));
}

#[test]
fn plan_set_slack_without_collateral_declares_proxy_and_config() {
    let mut w = World::bare();
    let (key, init) = (w.admin_key.clone(), w.init_msg());
    w.send_engine(w.admin, &[&key], &init).expect("init");
    let d = Deployment::load(&InProcess(&w.chain), w.engine, w.config.account_id)
        .expect("config loads");
    let plan =
        plan_set_slack(&InProcess(&w.chain), &d, w.admin, 30_000, 1, w.now_ms).expect("plan");
    assert_eq!(
        plan.actors,
        vec![Actor::new(w.admin, w.engine), w.config, w.chain.clock()]
    );
}

/// The `AcceptHostOracle` plan (ADR-092): the admin's proxy, the config, the oracle it names,
/// the host and the recorded collateral actor; only the admin signs. The shape only: this
/// world's host is the mock, which the engine refuses the message on; the plan is sent to the
/// real stablecoin in `v04/upstream_host_tests/tests/sdk_plans.rs`.
#[test]
fn plan_accept_host_oracle_declares_proxy_config_oracle_host_and_collateral() {
    let w = World::new();
    let d = Deployment::load(&InProcess(&w.chain), w.engine, w.config.account_id)
        .expect("config loads");
    let oracle = Actor::new(AccountId::new([7; 32]), w.oracle.program_account_id);
    let plan = plan_accept_host_oracle(&InProcess(&w.chain), &d, w.admin, oracle)
        .expect("accept-host-oracle plan");
    let proxy = Actor::new(w.admin, w.engine);
    assert_eq!(plan.root, proxy);
    assert_eq!(
        plan.actors,
        vec![proxy, w.config, oracle, d.host, w.collateral]
    );
    assert_eq!(plan.signers, vec![w.admin]);
    assert!(plan.evidence.is_empty());
    let decoded: EngineMsg = borsh::from_slice(&plan.message).expect("an engine message");
    assert_eq!(
        decoded,
        EngineMsg::AcceptHostOracle {
            salt: d.salt,
            oracle
        }
    );
}
