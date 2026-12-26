//! The private bid end to end on a live LEZ v0.4.1 sequencer, through the SDK: the state machine
//! of `sdk::private` decides every step, and `sdk::session::private` proves and sends each
//! privacy-preserving transaction against the deployed guests.
//!
//! 1. The session's fixtures (token definitions, oracle, mock host) and the engine (`Init`,
//!    `SetCollateral`, the host bound), keys derived from `RUN_TAG` + `/private`.
//! 2. An owner opens a position at the safe price.
//! 3. The bidder's two private key sets are the next private keys of the e2e wallet's key tree,
//!    derived from the wallet's stored seed (the new accounts are not written back to the wallet's
//!    storage): `P` holds the stablecoin and the native money, `Q` will hold the collateral, since
//!    an account on upstream's token holds one definition. The derivation is deterministic: a
//!    second run against the same sequencer derives the same `P`, whose shield cannot create it
//!    again, so the stage needs a fresh `up` (as `e2e.sh all` and CI give it). A holder (a public
//!    account) gets stablecoin from a position of its own and native money from the payer, and
//!    shields both into `P`. The holder pays its shields.
//! 4. The flow's first half, before there is an auction: `Q` opens its collateral holding; the
//!    native deshield to a one-time account `F`; `F` opens its stablecoin holding; the stablecoin
//!    deshield, which binds an alias of `Q`.
//! 5. The unsafe price, then 0.5, and the position is liquidated as auction 0. The flow is aimed at
//!    it (`FlowState::aim`). From the price to the bid there are only public transactions, so a slow
//!    proof cannot make either stale.
//! 6. The second half: the public bid, signed and paid by `F`, whose collateral the engine pays to
//!    `Q`'s alias; the claim of the collateral by `Q`; then the stablecoin and the native money `F`
//!    has left go back to `P`. Every proof's fee is paid inside it, from `P`.
//! 7. Checks: the bid filled; every transaction paid as planned, the bid's fee payer is `F`; `F`
//!    ends empty; each receipt matches the note it names and that note's commitment is in state; a
//!    rescan of the wallet's key chain from genesis finds both accounts as the prover left them, so
//!    the wallet's keys alone hold what came back.
//!
//! Prints each transaction's hash, block and fee figures, then
//! `private ok: deshield <tx>,<tx> bid <tx> claim <tx> reshield <tx>,<tx>` and
//! `private complete`.
//!
//! Proofs: with `RISC0_DEV_MODE=1` (the e2e default) every proof is a dev-mode receipt: the
//! circuit and the guests execute, no real proof is made, and only a sequencer running in dev mode
//! accepts it. Without it the proofs are real.
//!
//! Secrets: the saved flow state (`FlowState::encode`) holds `F`'s key and the factors that link
//! `F` to the bidder; the receipts link what came back to the bidder's accounts. This example keeps
//! the state in memory and, before every send and when it stops on an error, writes it to a new
//! file in the wallet's home directory (`LEE_WALLET_HOME_DIR`) under a random name. The file is
//! created only if no file is at that path; on Unix it is created readable and writable by this
//! user only (mode 0600), elsewhere it takes the permissions the directory gives new files. Any
//! failure before `F` is released names that file; the checks that follow run after it is
//! deleted. On success the example deletes the file and drops the receipts: spending what came
//! back needs the key sets only. Nothing secret is printed: `F`'s public id, transaction hashes,
//! amounts and fee figures only. Amounts are public in this design.
//!
//! Resume: shown for the SDK's state machine (`sdk::private::flow`) and, in-process, for the bid
//! (`sdk/tests/private_bid`). This example does not resume: the prover's notes live in this
//! process only, and it refuses the confirmation a resumed flow asks for. Its state file is a
//! backup of `F`'s key and the receipts, not a way to continue a stopped run.
//!
//! Retries: the state machine asks again for a transaction before the bid that did not land and
//! starts a round at every read that finds anything left. The example stops after 3 sends of one
//! transaction and after 4 rounds (`ATTEMPTS`, `RESHIELD_ROUNDS`).
//!
//! Environment: as `examples/slice.rs` (`SEQUENCER_URL`, the five program accounts, `PAYER`,
//! `LEE_WALLET_HOME_DIR`, optional `RUN_TAG`, `SLACK_MS`, `CLOCK_GRANULARITY_MS`).

#[path = "private/bid.rs"]
mod bid;
#[path = "private/flow.rs"]
mod flow;
#[path = "private/host.rs"]
mod host;
#[path = "private/mock.rs"]
mod mock;
#[path = "private/setup.rs"]
mod setup;
#[path = "private/shared.rs"]
mod shared;

use sdk::session::{self, Live, Programs, RAY, Res, Setup};

#[tokio::main]
async fn main() -> Res<()> {
    let programs = Programs::from_env()?;
    let slack_ms = session::slack_ms_from_env()?;
    let granularity_ms = session::clock_granularity_ms_from_env()?;
    let run_tag = std::env::var("RUN_TAG").unwrap_or_else(|_| "e2e".into());
    let mut live = Live::connect(format!("{run_tag}/private"), granularity_ms)?;
    let host = Setup::deploy(&mut live, programs, ("oracle: safe price", 2 * RAY)).await?;
    bid::private_bid(&mut live, &host, (slack_ms, 0)).await?;
    println!("private complete");
    Ok(())
}
