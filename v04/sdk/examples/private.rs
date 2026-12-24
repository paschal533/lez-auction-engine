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
        Asset, BidOutcome, Completed, Flight, FlowState, Funding, OneTime, PrivateKeys, Start,
        Target,
    },
    session::{
        self, Live, Programs, RAY, Res, Setup,
        private::{PrivateSecrets, PrivateSent, Prover},
    },
};
use sequencer_service_rpc::RpcClient as _;
use upstream_token_core::TokenState;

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

/// The hashes of the transactions of `journal` that `of` picks.
fn hashes(journal: &Journal, of: impl Fn(Flight) -> bool) -> String {
    journal
        .proofs
        .iter()
        .filter(|(flight, _)| of(*flight))
        .map(|(_, sent)| HashType(sent.hash).to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// Every proof of the flow, in order, and that each paid its fee inside itself: one inbox credit,
/// nothing declared.
fn check_fees(journal: &Journal) -> Res<()> {
    let flights: Vec<Flight> = journal.proofs.iter().map(|(flight, _)| *flight).collect();
    if flights
        != [
            Flight::OpenTarget,
            Flight::Deshield(Asset::Native),
            Flight::Deshield(Asset::Stable),
            Flight::Reshield(Asset::Collateral),
            Flight::Reshield(Asset::Stable),
            Flight::Reshield(Asset::Native),
        ]
    {
        return Err(format!("the flow proved {flights:?}").into());
    }
    for (flight, sent) in &journal.proofs {
        if sent.declared.is_some() || !sent.proven_fee || sent.inbox_credits.len() != 1 {
            return Err(format!("the {flight:?} did not pay inside its proof").into());
        }
        if sent.charged.is_none() {
            return Err(format!("the {flight:?} has no receipt").into());
        }
    }
    Ok(())
}

/// Each receipt, and what `P` and `Q` hold, against what the bid did.
fn check_receipts(
    completed: &Completed,
    prover: &Prover,
    d: &Deployment,
    (p, q): (&PrivateKeys, &PrivateKeys),
    collateral_def: AccountId,
) -> Res<(u128, u128)> {
    let BidOutcome::Filled { paid, received } = completed.outcome else {
        return Err(format!("the bid did not fill: {:?}", completed.outcome).into());
    };
    if paid == 0 || paid > PAID || received < MIN_RECEIVED {
        return Err(format!("the bid paid {paid} for {received}").into());
    }
    let unspent = DESHIELDED
        .checked_sub(paid)
        .ok_or("paid above the deshield")?;
    let expected = [
        (Asset::Collateral, q.account(), received),
        (Asset::Stable, p.account(), unspent),
    ];
    for (asset, account, amount) in expected {
        let receipts: Vec<_> = completed
            .receipts
            .iter()
            .filter(|receipt| receipt.asset == asset)
            .collect();
        if !matches!(receipts.as_slice(), [one] if one.account == account && one.amount == amount) {
            return Err(format!("the {asset:?} receipts are not one of {amount}").into());
        }
    }
    let kept = setup::SHIELDED
        .checked_sub(paid)
        .ok_or("paid above the shield")?;
    for (keys, definition, amount) in [(p, d.stable_def, kept), (q, collateral_def, received)] {
        let holding = prover.notes().holding(keys.account(), d.token)?;
        if holding.map(|held| (held.definition_id, held.balance)) != Some((definition, amount)) {
            return Err("a private account does not hold what the bid left it".into());
        }
    }
    Ok((paid, received))
}

/// The latest notes of `accounts`, as the prover holds them, are in state: each commitment has a
/// membership proof on chain.
async fn notes_in_state(live: &Live, prover: &Prover, accounts: &[AccountId]) -> Res<()> {
    let commitments = accounts
        .iter()
        .map(|account| {
            prover
                .notes()
                .account(*account)
                .map(|state| Commitment::new(account, state))
                .ok_or("no note of a private account")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let (paths, _, _) = live
        .client
        .get_proofs_and_root(commitments, Vec::new())
        .await?;
    if paths.len() != accounts.len() || paths.iter().any(Option::is_none) {
        return Err("a private note's commitment is not in state".into());
    }
    Ok(())
}

/// A rescan of the wallet's key chain from genesis to the head, as the wallet syncs: both private
/// accounts are found, with the native balance and the holding the prover has.
async fn wallet_sync(
    live: &Live,
    keyring: &Wallet,
    prover: &Prover,
    d: &Deployment,
    accounts: &[AccountId],
) -> Res<()> {
    let tip = live.client.get_last_block_id().await?;
    let poller = keyring.poller();
    let rescanned = keyring
        .storage()
        .key_chain()
        .clone()
        .rescan(tip, poller.poll_block_range(1..=tip))
        .await
        .map_err(|err| format!("the wallet's rescan: {err:#}"))?;
    for account in accounts {
        let found = rescanned
            .private_account(*account)
            .ok_or("the wallet's rescan does not find a private account")?
            .account;
        let holding = found
            .data
            .actor_states
            .get(&d.token)
            .and_then(|state| TokenState::decode(state.as_ref()))
            .and_then(|state| match state {
                TokenState::Holding(holding) => Some(holding),
                TokenState::Definition(_) => None,
            });
        let notes = prover.notes();
        if found.data.native_balance().ok() != Some(notes.native(*account)?)
            || holding != notes.holding(*account, d.token)?
        {
            return Err("the wallet's rescan reads another state for a private account".into());
        }
    }
    Ok(())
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
    let (from, target) = (key_set(&mut keyring)?, key_set(&mut keyring)?);
    let (p, q) = (from.keys(), target.keys());
    let mut prover = Prover::new([from, target]);
    let shields = setup::shield(&mut live, &setup, &d, (&mut prover, &p)).await?;
    let labels = ["shield native", "open P's holding", "shield stable"];
    for (label, sent) in labels.iter().zip(&shields) {
        print_private(label, sent);
    }
    let one_time = OneTime::generate();
    let f = one_time.account;
    println!("one-time account F {f}");
    let start = Start {
        from: p.clone(),
        target: Target::Private(q.clone()),
        one_time,
        bid: BidArgs {
            bidder: f,
            collateral_to: f,
            collateral_def: setup.collateral_def,
            position,
            nonce: 0,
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
    // `F` is funded before there is an auction. Every proof up to here can take minutes; from the
    // price to the bid there are only public transactions.
    let mut driver = Driver::new(&d, &mut prover, first, state_file()?);
    driver.fund(&live).await?;
    let nonce = match setup::liquidate(&mut live, &setup, &d, &owner, position, slack_ms).await {
        Ok(nonce) => nonce,
        Err(err) => return Err(driver.stopped(err)),
    };
    driver.aim(BidArgs { nonce, ..start.bid })?;
    let completed = driver.run(&live).await?;
    // From here on a failure still names the state file, F's key being in it.
    let held = match driver.held(&live).await {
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
    let opened = journal
        .opened
        .as_ref()
        .ok_or("F did not open its holding")?;
    check_fees(&journal)?;
    let (paid, received) = check_receipts(&completed, &prover, &d, (&p, &q), setup.collateral_def)?;
    let in_proof: u128 = journal
        .proofs
        .iter()
        .filter_map(|(_, sent)| sent.charged.map(|c| c.fee_base.saturating_add(c.tip)))
        .fold(0, u128::saturating_add);
    println!(
        "bid filled: paid {paid}, received {received}; F paid {bid_fee} for the bid (max_fee {}) and at most {} to open its holding; P paid {in_proof} inside {} proofs",
        bid.max_fee,
        opened.max_fee,
        journal.proofs.len()
    );
    let accounts = [p.account(), q.account()];
    notes_in_state(&live, &prover, &accounts).await?;
    println!("notes ok: both private accounts' latest notes are in state");
    wallet_sync(&live, &keyring, &prover, &d, &accounts).await?;
    println!("wallet sync ok: a rescan from genesis finds both private accounts");
    session::print_summary(&live.rows);
    println!(
        "private ok: deshield {} bid {} claim {} reshield {}",
        hashes(&journal, |flight| matches!(flight, Flight::Deshield(_))),
        HashType(bid.hash),
        hashes(&journal, |flight| flight
            == Flight::Reshield(Asset::Collateral)),
        hashes(&journal, |flight| matches!(
            flight,
            Flight::Reshield(Asset::Stable | Asset::Native)
        ))
    );
    println!("private complete");
    Ok(())
}
