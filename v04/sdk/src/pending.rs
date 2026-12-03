//! Plans of the pending slot (Plan 12, spec §3.8): `ApplyPending` and `CancelPending`, and the
//! mint bucket's room view.

use engine_core::{
    actors::collateral_actor, msg::EngineMsg, pending::PendingTarget, state::AccountingState,
};
use lee::AccountId;
use risk_core::bucket;

use crate::{
    SdkError,
    builder::{Deployment, Marks, Plan},
    simulate::StateSource,
    system::config_state,
};

/// `ApplyPending` of `target`'s slot at the config, permissionless (no signer): the config, the
/// clock (the claim), the accounting (`AssertSystemIdle`), the collateral actor
/// (`AssertCapAtMost`, `SlackUpdate`, the collateral slot) and the host params and oracle an
/// `Observe` reads. This is the superset of every path of both targets, declared whatever the
/// state; an actor a run does not reach costs nothing.
///
/// # Errors
/// [`SdkError::Encode`] if the message does not encode.
pub fn plan_apply_pending(
    d: &Deployment,
    collateral_def: AccountId,
    target: PendingTarget,
    now_ms: u64,
) -> Result<Plan, SdkError> {
    let actors = vec![
        d.config,
        d.clock,
        d.accounting,
        d.collateral(collateral_def),
        d.host,
        d.oracle,
    ];
    let msg = EngineMsg::ApplyPending {
        config: d.config.account_id,
        target,
        now_ms,
    };
    Plan::new(d.config, actors, Marks::Nobody, Vec::new(), &msg)
}

/// `CancelPending` of `target`'s slot at the admin's proxy, signed by the admin: the proxy, the
/// config, and the config's recorded collateral actor (the collateral slot) if it has one, as
/// read from `source`.
///
/// # Errors
/// [`SdkError::MissingState`] if the config is absent or does not decode; [`SdkError::Encode`].
pub fn plan_cancel_pending(
    source: &impl StateSource,
    d: &Deployment,
    target: PendingTarget,
) -> Result<Plan, SdkError> {
    let proxy = d.proxy(d.admin);
    let state = config_state(source, d.config)?;
    let mut actors = vec![proxy, d.config];
    actors.extend(
        state
            .collateral_def
            .map(|def| collateral_actor(d.engine, d.config.account_id, def)),
    );
    let msg = EngineMsg::CancelPending {
        salt: d.salt,
        target,
    };
    Plan::new(proxy, actors, Marks::Proxy(proxy), Vec::new(), &msg)
}

/// The most a debt take at `now_ms` may mint under the mint bucket (the accounting's level
/// refilled to `now_ms`): `None` while the bucket is off.
///
/// # Errors
/// [`SdkError::MissingState`] if the config or the accounting is absent or does not decode.
pub fn mint_bucket_room(
    source: &impl StateSource,
    d: &Deployment,
    now_ms: u64,
) -> Result<Option<u128>, SdkError> {
    let config = config_state(source, d.config)?;
    let acc = source
        .actor_state(d.accounting)
        .and_then(|bytes| AccountingState::decode(&bytes))
        .ok_or_else(|| SdkError::MissingState("no engine accounting".into()))?;
    Ok(bucket::room(
        acc.ext.bucket,
        acc.ext.bucket_ts_ms,
        config.ext.engine.mint_bucket(),
        now_ms,
    ))
}
