//! Both private bids against the patched Logos 0.4 stablecoin, on a live LEZ v0.4.1 sequencer: the
//! stages of the SDK's `private` and `direct` examples (`v04/sdk/examples`), whose code runs here
//! unchanged on another [`Host`].
//!
//! `LOGOS_BID` picks one: `one-time` (the default) bids from a one-time public account, `direct`
//! bids in one transaction. Each needs its own stablecoin deployment, since one can be initialised
//! once.
//!
//! The owner's position becomes unsafe because the stablecoin's admin raises the minimum ratio. The
//! coin the bidder shields is borrowed from this stablecoin.
//!
//! What differs from our mock host on the way to a one-transaction bid: the proof is made on the
//! public state as it will be at the bid's moment, and the SDK can move the time stamp of our own
//! oracle's price there but not another oracle's. So the last price published before the proof must
//! still be young enough at that moment (`max_oracle_age_ms`, an hour here).
//!
//! With `LOGOS_AVERAGE_WINDOW_MS` set the price comes from Logos's averaging oracle, as in
//! `examples/logos_average.rs`, and anyone can publish it again before the moment.
//!
//! Environment: as `examples/logos.rs`, and `DIRECT_LEAD_S`, `DIRECT_SECOND_BID` as the `direct`
//! example. Proofs: with `RISC0_DEV_MODE=1` no real proof is made.

#[path = "../../sdk/examples/private/ahead.rs"]
mod ahead;
#[path = "../../sdk/examples/private/bid.rs"]
mod bid;
#[path = "../../sdk/examples/private/flow.rs"]
mod flow;
#[path = "../../sdk/examples/private/host.rs"]
mod host;
#[path = "../../sdk/examples/private/setup.rs"]
mod setup;
#[path = "../../sdk/examples/private/shared.rs"]
mod shared;

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use lee::{AccountId, Actor};
use sdk::{
    Deployment, Plan,
    session::{self, Live, Res, Signer},
    upstream_host_actors,
};
use upstream_host_tests::{
    RAY, Setup,
    live::{Logos, Programs, average_window_from_env, step_plan},
};

use crate::{ahead::Republish, host::Host};

/// The liquidated position, at a ratio of 3.
const COLLATERAL: u128 = 1_800_000;
const DEBT: u128 = 600_000;

impl Host for Logos {
    fn collateral_def(&self) -> AccountId {
        self.collateral_def
    }

    async fn engine_up(&self, live: &mut Live, slack_ms: u64) -> Res<Deployment> {
        let args = (
            EngineParamsArgs::defaults_for_tests(),
            CollateralArgs::defaults_for_tests(),
        );
        Self::engine_up(self, live, 1, args, None, slack_ms).await
    }

    async fn open_owner(&self, live: &mut Live) -> Res<(Signer, AccountId)> {
        let owner = self.open_position(live, "owner", COLLATERAL, DEBT).await?;
        let position = owner.key.account;
        Ok((owner.key, position))
    }

    async fn make_unsafe(&self, live: &mut Live) -> Res<()> {
        self.set_ratio(live, RAY.saturating_mul(4)).await?;
        self.publish(live, "price: at redemption", RAY).await
    }

    fn host_actors(&self, d: &Deployment, owner: AccountId) -> Vec<Actor> {
        upstream_host_actors(d, owner).to_vec()
    }

    /// The minter opens at a ratio of 10, so that it stays safe when the owner is not.
    async fn fund_stable(
        &self,
        live: &mut Live,
        holder: &Signer,
        minter: &str,
        amount: u128,
    ) -> Res<()> {
        self.ensure_holding(live, holder, self.stable_def).await?;
        let minter = Self::borrower(live, minter);
        self.ensure_holding(live, &minter.collateral, self.collateral_def)
            .await?;
        let position = (amount.saturating_mul(10), amount);
        self.open_position_paying(live, &minter, position, holder.account)
            .await
    }
}

impl Republish for Logos {
    async fn price_plans(&self, live: &Live) -> Res<Vec<(Plan, Option<&Signer>)>> {
        let Some(average) = self.average else {
            return Ok(vec![(
                self.publish_plan(live, RAY).await?,
                Some(&self.price),
            )]);
        };
        // The live price has not changed, so nobody has to report it again, or sign.
        Ok(vec![
            (step_plan(&average.record())?, None),
            (step_plan(&average.publish())?, None),
        ])
    }
}

#[tokio::main]
async fn main() -> Res<()> {
    let slack_ms = session::slack_ms_from_env()?;
    let granularity_ms = session::clock_granularity_ms_from_env()?;
    let run_tag = std::env::var("RUN_TAG").unwrap_or_else(|_| "e2e".into());
    let kind = std::env::var("LOGOS_BID").unwrap_or_else(|_| "one-time".into());
    let mut live = Live::connect(format!("{run_tag}/logos-{kind}"), granularity_ms)?;
    let (programs, window) = (Programs::from_env()?, average_window_from_env()?);
    let host = Logos::deploy_priced(&mut live, programs, Setup::default(), window).await?;
    // The wallet's first four private key sets belong to the `private` and `direct` examples.
    match kind.as_str() {
        "one-time" => bid::private_bid(&mut live, &host, (slack_ms, 4)).await?,
        "direct" => ahead::direct_bids(&mut live, &host, (slack_ms, 6)).await?,
        _ => return Err(format!("LOGOS_BID={kind}: one-time or direct").into()),
    }
    println!("logos_private complete");
    Ok(())
}
