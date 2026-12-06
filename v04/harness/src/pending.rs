//! The config's pending slot on the [`World`] (spec §3.8, ADR-081): a world whose engine delays
//! loosening changes ([`World::new_delayed`]), the permissionless root `ApplyPending` at the
//! config ([`World::apply_pending`]) and the admin's `CancelPending` ([`World::cancel_pending_msg`],
//! sent through the admin's proxy with [`World::send_engine`]).

use auction_engine_params::args::EngineParamsArgs;
use engine_core::{
    actors::config_actor,
    msg::EngineMsg,
    pending::{PendingCollateralChange, PendingTarget},
};
use lee::{AccountId, Actor, error::LeeError};
use lee_core::program::TransactionEvent;
use risk_core::{EngineExtArgs, RiskArgs};

use crate::{World, world::SALT};

/// The chain time [`World::new_delayed`] leaves the world at, ms.
pub const T0: u64 = 1_000_000;

impl World {
    /// [`World::bare`] initialised as [`World::init_system_with_ext`] does (protocol token on,
    /// no reference oracle, the world's collateral with the legacy risk parameters), with the
    /// legacy engine parameters but `loosen_delay_ms = delay_ms`; at chain time [`T0`].
    pub fn new_delayed(delay_ms: u64) -> Self {
        Self::new_delayed_with(delay_ms, Self::engine_params())
    }

    /// [`World::new_delayed`] with the engine parameters `params`; when they enable the reference
    /// oracle, a fresh, never-published one ([`World::new_ref_oracle`]).
    pub fn new_delayed_with(delay_ms: u64, params: EngineParamsArgs) -> Self {
        let mut w = Self::bare();
        let ref_oracle = params
            .ref_oracle_enabled
            .then(|| w.new_ref_oracle("ref-oracle"));
        let ext = EngineExtArgs {
            loosen_delay_ms: delay_ms,
            ..EngineExtArgs::legacy()
        };
        let args = Self::collateral_args();
        w.init_system_with_ext(params, ref_oracle, args, RiskArgs::legacy(), ext);
        w.set_now_ms(T0);
        w
    }

    /// `SetEngineParams` for salt [`SALT`] with `params`, `ext` and the reference oracle
    /// `ref_oracle`, claiming `now_ms` (checked against the clock only if the change queues).
    pub fn set_engine_params_msg_at(
        &self,
        params: EngineParamsArgs,
        ext: EngineExtArgs,
        ref_oracle: Option<Actor>,
        now_ms: u64,
    ) -> EngineMsg {
        EngineMsg::SetEngineParams {
            salt: SALT,
            params: Box::new(params),
            ref_oracle,
            ext: Box::new(ext),
            now_ms,
        }
    }

    /// `ApplyPending` of `target`'s slot at the world's config, claiming `now_ms`.
    pub fn apply_pending_msg(&self, target: PendingTarget, now_ms: u64) -> EngineMsg {
        EngineMsg::ApplyPending {
            config: self.config.account_id,
            target,
            now_ms,
        }
    }

    /// The actors an `ApplyPending` at the world's config touches, the config (root) first: the
    /// clock (the claim), the accounting (`AssertSystemIdle`), the collateral actor
    /// (`AssertCapAtMost`, `SlackUpdate`), and the host params and the oracle its observation
    /// reads (a collateral or pause-level change ends with `Observe`).
    pub fn apply_pending_actors(&self) -> Vec<Actor> {
        vec![
            self.config,
            self.chain.clock(),
            self.accounting,
            self.collateral,
            self.params,
            self.oracle,
        ]
    }

    /// Anyone (no signer at all) applies `target`'s slot at the world's config, claiming
    /// `now_ms`.
    pub fn apply_pending_at(
        &mut self,
        target: PendingTarget,
        now_ms: u64,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        let msg = self.apply_pending_msg(target, now_ms);
        let actors = self.apply_pending_actors();
        self.chain.send(self.config, &actors, &[], &msg)
    }

    /// [`World::apply_pending_at`] claiming the world's time.
    pub fn apply_pending(
        &mut self,
        target: PendingTarget,
    ) -> Result<Vec<TransactionEvent>, LeeError> {
        self.apply_pending_at(target, self.now_ms)
    }

    /// The change waiting in the world's collateral actor's slot, if any.
    ///
    /// # Panics
    /// If the collateral actor holds no collateral state.
    #[must_use]
    pub fn collateral_pending(&self) -> Option<PendingCollateralChange> {
        self.collateral_state().ext.pending_change().cloned()
    }

    /// `CancelPending` of `target`'s slot for salt [`SALT`], to send through the admin's proxy.
    pub fn cancel_pending_msg(&self, target: PendingTarget) -> EngineMsg {
        EngineMsg::CancelPending { salt: SALT, target }
    }

    /// The actors a `CancelPending` at the proxy `(proxy, E)` touches: the proxy, the signer's
    /// config and the world's collateral actor (the collateral slot); `None` for another message.
    pub(crate) fn pending_proxy_actors(
        &self,
        proxy: AccountId,
        msg: &EngineMsg,
    ) -> Option<Vec<Actor>> {
        let EngineMsg::CancelPending { salt, .. } = msg else {
            return None;
        };
        let config = config_actor(self.engine, proxy, *salt);
        Some(vec![
            Actor::new(proxy, self.engine),
            config,
            self.collateral,
        ])
    }
}
