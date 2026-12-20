//! The private bid end to end on a live LEZ v0.4.1 sequencer, through the SDK: the state machine
//! of `sdk::private` decides every step, and `sdk::session::private` proves and sends each
//! privacy-preserving transaction against the deployed guests.
//!
//! 1. The session's fixtures (token definitions, oracle, mock host) and the engine (`Init`,
//!    `SetCollateral`, the host bound), keys derived from `RUN_TAG` + `/private`.
//! 2. An owner opens a position at the safe price.
//! 3. The bidder's private key set is the next private key of the e2e wallet's key tree, derived
//!    from the wallet's stored seed (the new account is not written back to the wallet's
//!    storage). The derivation is deterministic: a second run against the same sequencer derives
//!    the same `P`, whose shield cannot create it again, so the stage needs a fresh `up` (as
//!    `e2e.sh all` and CI give it). A holder (a public account) gets stablecoin from its own
//!    position and native money from the payer, and shields both into the key set: native money
//!    into its private account `P`, stablecoin into `P`'s holding. The holder pays its shields.
//! 4. The unsafe price, then 0.5, and the position is liquidated as auction 0.
//! 5. The flow: the native deshield and the stablecoin deshield to a one-time account `F`, each
//!    paying its fee inside its proof; the public bid, signed and paid by `F`; the reshields of
//!    everything `F` holds (stablecoin and collateral declared and paid by `F`, then its whole
//!    native balance, read after those fees, paid inside the proof by the key set).
//! 6. Checks: the bid filled; every transaction paid as planned, the bid's fee payer is `F`; `F`
//!    ends empty; each receipt matches the note it names and that note's commitment is in state; a
//!    rescan of the wallet's key chain from genesis finds every reshielded note (it derives a
//!    holding's address from the note's own kind, which carries the token program and the
//!    holding seed, LEZ v0.4.1 `key_chain.rs` `discover_unfollowed`).
//!
//! Prints each transaction's hash, block and fee figures, then
//! `private ok: deshield <tx>,<tx> bid <tx> reshield <tx>,...` and `private complete`.
//!
//! Proofs: with `RISC0_DEV_MODE=1` (the e2e default) every proof is a dev-mode receipt: the
//! circuit and the guests execute, no real proof is made, and only a sequencer running in dev mode
//! accepts it. Without it the proofs are real.
//!
//! Secrets: the saved flow state (`FlowState::encode`) holds `F`'s key and the factors that link
//! `F` to the bidder; the receipts link the reshielded holdings to the key set. This example keeps
//! the state in memory and, before every send and when it stops on an error, writes it to a new
//! file in the wallet's home directory (`LEE_WALLET_HOME_DIR`) under a random name. The file is
//! created only if no file is at that path; on Unix it is created readable and writable by this
//! user only (mode 0600), elsewhere it takes the permissions the directory gives new files. Any
//! failure before `F` is released names that file; the checks that follow run after it is
//! deleted. On success the example deletes the file and drops the receipts: the reshielded
//! holdings it leaves cannot be spent again, since without a
//! receipt, or a saved state holding the aliases, nothing can spend them. A real caller must
//! store both as secrets, for as long as the reshielded holdings exist. Nothing secret is
//! printed: `F`'s public id, transaction hashes, amounts and fee figures only. Amounts are public
//! in this design.
//!
//! Resume: shown for the SDK's state machine (`sdk::private::flow`) and, in-process, for the bid
//! (`sdk/tests/private_bid`). This example does not resume: the prover's notes live in this
//! process only, and it refuses the confirmation a resumed flow asks for. Its state file is a
//! backup of `F`'s key and the receipts, not a way to continue a stopped run.
//!
//! Retries: the state machine asks again for a deshield that did not land and starts a reshield
//! round at every read that finds anything on `F`. The example stops after 3 sends of one
//! deshield and after 4 reshield rounds (`DESHIELD_ATTEMPTS`, `RESHIELD_ROUNDS`).
//!
//! Environment: as `examples/slice.rs` (`SEQUENCER_URL`, the five program accounts, `PAYER`,
//! `LEE_WALLET_HOME_DIR`, optional `RUN_TAG`, `SLACK_MS`, `CLOCK_GRANULARITY_MS`).

#[path = "private/flow.rs"]
mod flow;
#[path = "private/setup.rs"]
mod setup;

use std::env;

use common::HashType;
use lee::AccountId;
use lee_core::Commitment;
use sdk::{
    BidArgs, Deployment,
    live::Wallet,
    private::{
        Asset, BidOutcome, Completed, FlowState, Funding, OneTime, PrivateHolder, Start, Target,
    },
    session::{
        self, Live, Programs, RAY, Res, Setup,
        private::{PrivateSecrets, PrivateSent, Prover},
    },
};
use sequencer_service_rpc::RpcClient as _;
use token_core::Holding;

use crate::flow::{Driver, Journal, check_bid, fresh};

/// The bid: at most this much stablecoin, for at least one unit of collateral.
const PAID: u128 = 100_000;
const MIN_RECEIVED: u128 = 1;
/// What the flow deshields to `F`: the bid's stablecoin, and native money for `F`'s fees.
const DESHIELDED: u128 = 200_000;
const DESHIELDED_NATIVE: u128 = 200_000_000;

/// Prints one privacy-preserving transaction: hash, block, cycles, how its fee was paid and the
/// receipt's fee figures.
pub fn print_private(label: &str, sent: &PrivateSent) {
    let fee = sent.declared.map_or_else(
        || format!("in-proof fee {:?}", sent.inbox_credits),
        |fee| format!("gas_limit {} max_fee {}", fee.gas_limit, fee.max_fee),
    );
    let charged = sent.charged.map_or_else(
        || "no receipt".to_owned(),
        |c| {
            format!(
                "gas_exec {} gas_stor {} fee_base {} tip {} refund {}",
                c.gas_exec, c.gas_stor, c.fee_base, c.tip, c.refund
            )
        },
    );
    println!(
        "{label:<26} tx {} block {:>4} cycles {:>9} {fee} | {charged}",
        HashType(sent.hash),
        sent.block,
        sent.cycles
    );
}

/// Where the flow's state is saved: a new file in the wallet's home directory, under a name drawn
/// at random, so that no other run or user can predict it.
fn state_file() -> Res<std::path::PathBuf> {
    let home = env::var_os("LEE_WALLET_HOME_DIR").ok_or("LEE_WALLET_HOME_DIR is not set")?;
    let name: String = fresh()
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(std::path::Path::new(&home).join(format!("private-bid-{name}.state")))
}

fn proving_mode() -> &'static str {
    match env::var("RISC0_DEV_MODE") {
        Ok(value) if !value.is_empty() && value != "0" && value != "false" => {
            "dev mode (RISC0_DEV_MODE): the circuit and guests execute, no real proof is made"
        }
        Ok(_) | Err(_) => "real proofs",
    }
}

/// The next private key set of the wallet's key tree (deterministic from the stored seed; the new
/// account is not written back to the wallet's storage).
fn key_set(keyring: &mut Wallet) -> Res<PrivateSecrets> {
    let (p, index) = keyring.create_new_account_private(None);
    let chain = keyring
        .storage()
        .key_chain()
        .private_account_key_chain_by_index(&index)
        .ok_or("the wallet holds no key set at the index it created")?;
    let holder = &chain.private_key_holder;
    let secrets = PrivateSecrets::new(
        holder.authorization_secret_key,
        holder.viewing_secret_key.d,
        holder.viewing_secret_key.z,
    );
    if secrets.keys().account() != p {
        return Err("the wallet's key set derives another private account".into());
    }
    Ok(secrets)
}

fn hashes(sent: &[(Asset, PrivateSent)]) -> String {
    sent.iter()
        .map(|(_, sent)| HashType(sent.hash).to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// The fee shape of each transaction: the deshields and the native reshield pay in their proofs
/// (one inbox credit, nothing declared); the token reshields are declared and paid by `F`.
fn check_fees(journal: &Journal, f: AccountId) -> Res<()> {
    let in_proof = |sent: &PrivateSent| {
        sent.declared.is_none() && sent.proven_fee && sent.inbox_credits.len() == 1
    };
    let by_f = |sent: &PrivateSent| {
        sent.declared.is_some_and(|fee| fee.payer == f)
            && !sent.proven_fee
            && sent.inbox_credits.is_empty()
    };
    let deshields: Vec<Asset> = journal.deshields.iter().map(|(asset, _)| *asset).collect();
    if deshields != [Asset::Native, Asset::Stable]
        || !journal.deshields.iter().all(|(_, sent)| in_proof(sent))
    {
        return Err("the deshields did not each pay inside their proof".into());
    }
    let reshields: Vec<Asset> = journal.reshields.iter().map(|(asset, _)| *asset).collect();
    if reshields != [Asset::Stable, Asset::Collateral, Asset::Native] {
        return Err(format!("reshields {reshields:?}").into());
    }
    let paid_as_planned = journal.reshields.iter().all(|(asset, sent)| match asset {
        Asset::Native => in_proof(sent),
        Asset::Stable | Asset::Collateral => by_f(sent),
    });
    if !paid_as_planned {
        return Err("a reshield did not pay its fee as planned".into());
    }
    if journal
        .reshields
        .iter()
        .chain(&journal.deshields)
        .any(|(_, s)| s.charged.is_none())
    {
        return Err("a private transaction has no receipt".into());
    }
    Ok(())
}

/// Each receipt against the note it names, and the bidder's first holding against what it kept.
fn check_receipts(completed: &Completed, prover: &Prover, d: &Deployment) -> Res<(u128, u128)> {
    let BidOutcome::Filled { paid, received } = completed.outcome else {
        return Err(format!("the bid did not fill: {:?}", completed.outcome).into());
    };
    if paid == 0 || paid > PAID || received < MIN_RECEIVED {
        return Err(format!("the bid paid {paid} for {received}").into());
    }
    let notes = prover.notes();
    for receipt in &completed.receipts {
        let expected = match receipt.asset {
            Asset::Stable => DESHIELDED
                .checked_sub(paid)
                .ok_or("paid above the deshield")?,
            Asset::Collateral => received,
            Asset::Native => continue,
        };
        let holding = notes
            .holding(receipt.holding, d.token)?
            .ok_or("no note of a reshielded holding")?;
        if receipt.amount != expected
            || holding.balance != expected
            || holding.definition != receipt.definition
        {
            return Err(format!("a {:?} receipt does not match its note", receipt.asset).into());
        }
    }
    let keys = prover.keys();
    let first = keys.holding(d.token, keys.account(), d.stable_def);
    let kept = notes.holding(first, d.token)?.map(|held| held.balance);
    let expected = setup::SHIELDED
        .checked_sub(DESHIELDED)
        .ok_or("deshield above the shield")?;
    if kept != Some(expected) {
        return Err("the bidder's first holding does not hold what it kept".into());
    }
    Ok((paid, received))
}

/// Every receipt's note, as the prover holds it, is in state: its commitment has a membership
/// proof on chain.
async fn receipts_in_state(live: &Live, completed: &Completed, prover: &Prover) -> Res<usize> {
    let commitments = completed
        .receipts
        .iter()
        .map(|receipt| {
            prover
                .notes()
                .account(receipt.holding)
                .map(|account| Commitment::new(&receipt.holding, account))
                .ok_or("no note of a reshielded holding")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let count = commitments.len();
    let (paths, _, _) = live
        .client
        .get_proofs_and_root(commitments, Vec::new())
        .await?;
    if paths.len() != count || paths.iter().any(Option::is_none) {
        return Err("a reshielded note's commitment is not in state".into());
    }
    Ok(count)
}

/// (d) A rescan of the wallet's key chain from genesis to the head, as the wallet syncs: every
/// reshielded holding is found with its amount, and the native balance matches the prover's.
async fn wallet_sync(
    live: &Live,
    keyring: &Wallet,
    completed: &Completed,
    prover: &Prover,
    d: &Deployment,
) -> Res<usize> {
    let tip = live.client.get_last_block_id().await?;
    let poller = keyring.poller();
    let rescanned = keyring
        .storage()
        .key_chain()
        .clone()
        .rescan(tip, poller.poll_block_range(1..=tip))
        .await
        .map_err(|err| format!("the wallet's rescan: {err:#}"))?;
    let mut found = 0_usize;
    for receipt in &completed.receipts {
        let account = rescanned
            .private_account(receipt.holding)
            .ok_or("the wallet's rescan does not find a reshielded note")?
            .account;
        let matches = match receipt.asset {
            Asset::Native => {
                account.data.native_balance().ok() == Some(prover.notes().native(receipt.holding)?)
            }
            Asset::Stable | Asset::Collateral => account
                .data
                .actor_states
                .get(&d.token)
                .and_then(|state| Holding::decode(state.as_ref()))
                .is_some_and(|held| held.balance == receipt.amount),
        };
        if !matches {
            return Err("the wallet's rescan reads another state for a reshielded note".into());
        }
        found = found.saturating_add(1);
    }
    Ok(found)
}

#[tokio::main]
async fn main() -> Res<()> {
    let programs = Programs::from_env()?;
    let slack_ms = session::slack_ms_from_env()?;
    let granularity_ms = session::clock_granularity_ms_from_env()?;
    let run_tag = env::var("RUN_TAG").unwrap_or_else(|_| "e2e".into());
    let mut live = Live::connect(format!("{run_tag}/private"), granularity_ms)?;
    println!("proofs: {}", proving_mode());
    let setup = Setup::deploy(&mut live, programs, ("oracle: safe price", 2 * RAY)).await?;
    let d = setup::engine_up(&mut live, &setup, slack_ms).await?;
    let (owner, position) = setup::open_owner(&mut live, &setup).await?;

    let mut keyring = Wallet::from_env_with_client(live.client.clone())?;
    let mut prover = Prover::new(key_set(&mut keyring)?);
    let shields = setup::shield(&mut live, &setup, &d, &mut prover).await?;
    for (label, sent) in ["shield native", "shield stable"].iter().zip(&shields) {
        print_private(label, sent);
    }
    let nonce = setup::liquidate(&mut live, &setup, &d, &owner, position, slack_ms).await?;

    let one_time = OneTime::generate();
    let f = one_time.account;
    println!("one-time account F {f}");
    let start = Start {
        from: PrivateHolder {
            keys: prover.keys(),
            owner_alias: None,
        },
        target: Target::Private(prover.keys()),
        one_time,
        bid: BidArgs {
            bidder: f,
            collateral_to: f,
            collateral_def: setup.collateral_def,
            position,
            nonce,
            max_debt_in: PAID,
            min_collateral_out: MIN_RECEIVED,
            now_ms: live.claim_ms().await?,
        },
        funding: Funding {
            stable: DESHIELDED,
            native: DESHIELDED_NATIVE,
        },
        entropy: fresh(),
    };
    let first = FlowState::start(&d, &start, &[])?;
    let mut driver = Driver::new(&live, &d, &mut prover, first, state_file()?);
    let completed = driver.run().await?;
    // From here on a failure still names the state file, F's key being in it.
    let held = match driver.held().await {
        Ok(held) => held,
        Err(err) => return Err(driver.stopped(err)),
    };
    // `release` refuses while `F` holds anything: its key is kept then.
    let released = match driver.state.release(&held) {
        Ok(released) => released,
        Err(err) => return Err(driver.stopped(err.into())),
    };
    if let Err(err) = driver.forget() {
        return Err(driver.stopped(err));
    }
    println!("F ends empty: {held:?}");
    let journal = std::mem::take(&mut driver.journal);
    drop(driver);
    if released != completed {
        return Err("the released flow differs from the completed one".into());
    }

    let bid = journal.bid.as_ref().ok_or("no bid was sent")?;
    let bid_fee = check_bid(&live, bid, f).await?;
    println!("bid fee {bid_fee} paid by F");
    check_fees(&journal, f)?;
    let (paid, received) = check_receipts(&completed, &prover, &d)?;
    let in_proof: u128 = journal
        .deshields
        .iter()
        .chain(
            journal
                .reshields
                .iter()
                .filter(|(a, _)| *a == Asset::Native),
        )
        .filter_map(|(_, s)| s.charged.map(|c| c.fee_base.saturating_add(c.tip)))
        .fold(0, u128::saturating_add);
    let by_f: u128 = journal
        .reshields
        .iter()
        .filter(|(a, _)| *a != Asset::Native)
        .filter_map(|(_, s)| s.charged.map(|c| c.fee_base.saturating_add(c.tip)))
        .fold(bid_fee, u128::saturating_add);
    println!(
        "bid filled: paid {paid}, received {received}; F paid {by_f} in fees (bid max_fee {}), the key set {in_proof} inside proofs",
        bid.max_fee
    );
    let in_state = receipts_in_state(&live, &completed, &prover).await?;
    println!("receipts ok: {in_state} reshielded notes in state");
    let found = wallet_sync(&live, &keyring, &completed, &prover, &d).await?;
    println!("wallet sync ok: {found} reshielded notes found by a rescan from genesis");
    session::print_summary(&live.rows);
    println!(
        "private ok: deshield {} bid {} reshield {}",
        hashes(&journal.deshields),
        HashType(bid.hash),
        hashes(&journal.reshields)
    );
    println!("private complete");
    Ok(())
}
