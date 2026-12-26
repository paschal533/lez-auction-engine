//! The one-transaction private bid (ADR-094) on a live LEZ v0.4.1 sequencer: proved ahead, saved,
//! picked up by a prover that knows only the wallet's keys and the chain, and sent at its moment.
//!
//! 1. The fixtures, the engine and an owner's position, as the `private` example, under the keys of
//!    `RUN_TAG` + `/direct`.
//! 2. The bidder has two private key sets, `P` and `Q`. On a local chain they are the e2e wallet's
//!    third and fourth (the `private` example has the first two). With `SESSION_SECRET_FILE` set, as
//!    on a public chain, they derive from that secret like the session's other keys, so every run
//!    has its own. A holder shields stablecoin and native money into `P`, and `Q` opens its
//!    collateral holding.
//! 3. The position is liquidated as auction 0.
//! 4. A bid is proved for a moment `DIRECT_LEAD_S` seconds ahead (default 90; for real proofs set
//!    it above the time one takes) and saved to a secret file with the two accounts' latest states.
//!    Sending it before its moment is
//!    refused by the prover's own check: nothing is sent or paid.
//! 5. A new prover, made from the key sets and the file alone, waits for the moment and sends it.
//! 6. A second bid does the same, and its proof also claims what the first one won
//!    (`DIRECT_SECOND_BID=0` skips it).
//! 7. The last payout is claimed. Checks: every transaction paid its fee inside its proof; none of
//!    them names `P`, `Q` or the holder; no address of one bid appears in another transaction; the
//!    notes are in state, and on a local chain the wallet's rescan reads the same.
//!
//! Prints `direct ok: bid <tx>[,<tx>] claim <tx>` and `direct complete`.
//!
//! Secrets: the saved file holds no key, but it holds what the two accounts have and links the bid
//! to them. It is a new file in
//! the wallet's home (mode 0600 on Unix), removed once the bid has landed. Nothing secret is
//! printed.
//!
//! Environment: as `examples/private.rs`, and the settings above.

#[path = "private/ahead.rs"]
mod ahead;
#[path = "private/host.rs"]
mod host;
#[path = "private/mock.rs"]
mod mock;
#[path = "private/setup.rs"]
mod setup;
#[path = "private/shared.rs"]
mod shared;

use sdk::{
    Plan,
    session::{self, Live, Programs, RAY, Res, Setup, Signer},
};

impl ahead::Republish for Setup {
    async fn price_plans(&self, live: &Live) -> Res<Vec<(Plan, Option<&Signer>)>> {
        let plan = self.publish_plan(live, RAY / 2, 0).await?;
        Ok(vec![(plan, Some(&self.publisher))])
    }
}

#[tokio::main]
async fn main() -> Res<()> {
    let programs = Programs::from_env()?;
    let slack_ms = session::slack_ms_from_env()?;
    let granularity_ms = session::clock_granularity_ms_from_env()?;
    let run_tag = std::env::var("RUN_TAG").unwrap_or_else(|_| "e2e".into());
    let mut live = Live::connect(format!("{run_tag}/direct"), granularity_ms)?;
    let host = Setup::deploy(&mut live, programs, ("oracle: safe price", 2 * RAY)).await?;
    // The `private` example has the wallet's first two key sets.
    ahead::direct_bids(&mut live, &host, (slack_ms, 2)).await?;
    println!("direct complete");
    Ok(())
}
