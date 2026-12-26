//! The mock host as the private examples' [`Host`]: the slice's scenario on `sdk::session`'s
//! fixtures.

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use engine_core::actors::config_actor;
use lee::{AccountId, Actor};
use mock_host_core::is_unsafe;
use sdk::{
    Deployment, InitArgs,
    session::{Live, MIN_CR_RAY, RAY, Res, Setup, Signer, clock},
};

use crate::host::Host;

/// The engine config's salt.
const SALT: u64 = 1;
/// The liquidated position (the slice's scenario): collateral 500,000, debt 600,000.
const COLLATERAL: u128 = 500_000;
const DEBT: u128 = 600_000;

impl Host for Setup {
    fn collateral_def(&self) -> AccountId {
        self.collateral_def
    }

    async fn engine_up(&self, live: &mut Live, slack_ms: u64) -> Res<Deployment> {
        let admin = live.signer("admin");
        let args = InitArgs {
            salt: SALT,
            params: EngineParamsArgs::defaults_for_tests(),
            host: self.params,
            token: self.p.token,
            stable_def: self.stable_def,
            oracle: self.oracle,
            clock: clock(),
            slack_ms,
            ref_oracle: None,
            protocol_genesis: None,
            ext: risk_core::EngineExtArgs::legacy(),
            clock_granularity_ms: live.clock_granularity_ms,
            host_kind: sdk::HostKind::Mock,
        };
        let init = sdk::plan_init(self.p.engine, admin.account, args)?;
        live.run("engine: Init", &init).await?;
        let config = config_actor(self.p.engine, admin.account, SALT);
        let snapshot = live.snapshot(&[config.account_id]).await?;
        let d = Deployment::load(&snapshot, self.p.engine, config.account_id)?;
        let set_at = |now_ms| {
            let collateral = CollateralArgs::defaults_for_tests();
            sdk::plan_set_collateral(&d, self.collateral_def, collateral, now_ms)
        };
        live.run_timed("engine: SetCollateral", slack_ms, set_at)
            .await?;
        self.bind(live, d.config).await?;
        Ok(d)
    }

    async fn open_owner(&self, live: &mut Live) -> Res<(Signer, AccountId)> {
        let owner = live.signer("owner");
        let position = self.open_position(live, &owner, COLLATERAL, DEBT).await?;
        Ok((owner, position))
    }

    /// The unsafe price, then 0.5.
    async fn make_unsafe(&self, live: &mut Live) -> Res<()> {
        // The slice's scenario price, `debt / collateral * 3/4`.
        let price = DEBT
            .checked_mul(RAY)
            .and_then(|scaled| scaled.checked_mul(3))
            .and_then(|scaled| scaled.checked_div(4))
            .and_then(|scaled| scaled.checked_div(COLLATERAL))
            .ok_or("the unsafe price overflows")?;
        if !is_unsafe(COLLATERAL, DEBT, price, MIN_CR_RAY) {
            return Err("the position is not unsafe at the scenario price".into());
        }
        self.publish(live, "oracle: unsafe price", price).await?;
        self.publish(live, "oracle: price 0.5", RAY / 2).await
    }

    fn host_actors(&self, _d: &Deployment, owner: AccountId) -> Vec<Actor> {
        self.seized_actors(owner).to_vec()
    }

    async fn fund_stable(
        &self,
        live: &mut Live,
        holder: &Signer,
        minter: &str,
        amount: u128,
    ) -> Res<()> {
        Self::fund_stable(self, live, holder, minter, amount).await
    }
}
