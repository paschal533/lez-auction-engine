//! What the private bid's two live examples ask of the stablecoin they run on: our mock host
//! ([`crate::mock`]) here, and the patched Logos stablecoin in `v04/upstream_host_tests/examples`.

use lee::{AccountId, Actor};
use sdk::{
    Deployment,
    session::{Live, Res, Signer},
};

/// A stablecoin with the engine in front of it.
pub trait Host {
    fn collateral_def(&self) -> AccountId;
    /// `Init`, `SetCollateral` and the host bound to the config actor.
    async fn engine_up(&self, live: &mut Live, slack_ms: u64) -> Res<Deployment>;
    /// The owner's position, safe when it opens: the owner and the position the engine names.
    async fn open_owner(&self, live: &mut Live) -> Res<(Signer, AccountId)>;
    /// Makes the owner's position unsafe, with a price in the band published last.
    async fn make_unsafe(&self, live: &mut Live) -> Res<()>;
    /// What the host touches when it seizes `owner`'s position.
    fn host_actors(&self, d: &Deployment, owner: AccountId) -> Vec<Actor>;
    /// `holder`'s own account becomes a stablecoin holding and is minted `amount`, the debt of a
    /// position the signer `minter` opens.
    async fn fund_stable(
        &self,
        live: &mut Live,
        holder: &Signer,
        minter: &str,
        amount: u128,
    ) -> Res<()>;
}
