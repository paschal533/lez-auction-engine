//! The private bid in one transaction, on any [`Host`]: what `examples/direct.rs` describes, from
//! the engine's `Init` to the checks.

use std::{env, fs, io::Write as _};

use common::HashType;
use lee::{Account, AccountId};
use lee_core::AuthorizationSecretKey;
use sdk::{
    BidArgs, Deployment, Plan, SdkError, confirm,
    live::Wallet,
    private::{
        DirectBid, DirectStart, InboxFee, PrivateKeys, Target, plan_direct_bid, plan_direct_claim,
        plan_open_private,
    },
    send_signed,
    session::{
        self, Live, Res, Signer, inclusion_timeout,
        private::{Moment, POLL, PrivateSecrets, PrivateSent, Proved, Prover, fee_inbox},
    },
};
use sequencer_service_rpc::RpcClient as _;

use crate::{
    host::Host,
    setup,
    shared::{
        fresh, key_sets, notes_in_state, print_private, proving_mode, state_file, wallet_sync,
    },
};

/// A host whose price can be published again while a proved bid waits for its moment.
pub trait Republish: Host {
    /// What publishes the price the auction runs at once more: one transaction or several, in
    /// order, each with its signer if it needs one.
    async fn price_plans(&self, live: &Live) -> Res<Vec<(Plan, Option<&Signer>)>>;
}

/// Each bid: at most this much stablecoin, for at least one unit of collateral.
const PAID: u128 = 100_000;
const MIN_RECEIVED: u128 = 1;
/// The in-proof fee over what the bid would cost now: base fees can rise while it waits.
const FEE_ROOM: u128 = 2;
/// Five fees paid inside proofs, a few million each at the lowest base fees, with room.
const NATIVE: setup::Native = setup::Native {
    given: 150_000_000,
    shielded: 100_000_000,
};
/// How long before the moment the price is published.
const PRICE_AHEAD_MS: u64 = 60_000;

/// An environment variable as a number, or `default` if it is not set.
fn setting(name: &str, default: u64) -> Res<u64> {
    match env::var(name) {
        Ok(value) => Ok(value.parse().map_err(|err| format!("{name}: {err}"))?),
        Err(_) => Ok(default),
    }
}

fn inbox(amount: u128) -> InboxFee {
    InboxFee {
        inbox: fee_inbox(),
        amount,
    }
}

/// The bidder: its key sets' secrets, and what its prover knows.
struct Bidder {
    secrets: [PrivateSecrets; 2],
    p: PrivateKeys,
    q: PrivateKeys,
    prover: Prover,
}

impl Bidder {
    fn accounts(&self) -> [AccountId; 2] {
        [self.p.account(), self.q.account()]
    }

    fn notes(&self) -> Res<Notes> {
        self.accounts()
            .into_iter()
            .map(|account| {
                let state = self.prover.notes().account(account);
                Ok((account, state.ok_or("an account with no note")?.clone()))
            })
            .collect()
    }

    fn stable(&self, d: &Deployment) -> Res<u128> {
        let held = self.prover.notes().holding(self.p.account(), d.token)?;
        Ok(held.ok_or("P holds no stablecoin")?.balance)
    }

    /// `Q` becomes a holding of `definition`.
    async fn open_target(&mut self, live: &Live, d: &Deployment, definition: AccountId) -> Res<()> {
        let seed = fresh();
        let plan = |fee| plan_open_private(d, (&self.q, definition), &self.p, &seed, inbox(fee));
        let (client, wallet) = (&live.client, live.wallet());
        let (free, prover) = (plan(0)?, &self.prover);
        let fee = prover.price_in_proof(client, wallet, &free, None).await?;
        let priced = plan(fee)?;
        let sent = self.prover.send(client, wallet, &priced, None).await?;
        print_private("open Q's holding", &sent);
        Ok(())
    }

    /// Proves a bid with the limits of `args` for the moment `args.now_ms`, also claiming `won`.
    async fn prove(
        &self,
        live: &Live,
        d: &Deployment,
        args: BidArgs,
        won: Option<(&DirectBid, u128)>,
    ) -> Res<(DirectBid, Proved)> {
        let holding = self.prover.notes().holding(self.q.account(), d.token)?;
        let start = DirectStart {
            from: self.p.clone(),
            target: Target::Private(self.q.clone()),
            target_holds: holding.map(|held| held.definition_id),
            bid: args,
            entropy: fresh(),
        };
        let others: Vec<DirectBid> = won.iter().map(|(bid, _)| (*bid).clone()).collect();
        let bid = DirectBid::new(d, &start, &others)?;
        let won: Vec<_> = won.into_iter().collect();
        let at = Moment {
            d,
            now_ms: args.now_ms,
        };
        let (client, wallet) = (&live.client, live.wallet());
        let free = plan_direct_bid(d, &bid, &won, inbox(0))?;
        let price = self.prover.price_at(client, wallet, &free, at).await?;
        let plan = plan_direct_bid(d, &bid, &won, inbox(price.saturating_mul(FEE_ROOM)))?;
        let proved = self.prover.prove_at(client, wallet, &plan, at).await?;
        Ok((bid, proved))
    }

    /// What waits for `bid`.
    async fn won(&self, live: &Live, d: &Deployment, bid: &DirectBid) -> Res<u128> {
        let payee = bid.bid.collateral_to;
        let waiting = self.prover.unclaimed(&live.client, payee).await?;
        waiting
            .iter()
            .find_map(|waiting| bid.payout(d, &waiting.body))
            .ok_or_else(|| "the bid left no payout".into())
    }
}

/// The latest states of the bidder's accounts.
type Notes = Vec<(AccountId, Account)>;

/// A proved bid and what its prover knows, in a file of its own that is gone when this is dropped.
struct Saved(std::path::PathBuf);

impl Saved {
    fn new(bid: &DirectBid, proved: &Proved, notes: &Notes) -> Res<Self> {
        let path = state_file()?;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&path)?;
        let saved = Self(path);
        file.write_all(&borsh::to_vec(&(bid.encode(), proved.encode()?, notes))?)?;
        file.sync_all()?;
        Ok(saved)
    }

    fn read(&self) -> Res<(DirectBid, Proved, Notes)> {
        let (bid, proved, notes): (Vec<u8>, Vec<u8>, Notes) =
            borsh::from_slice(&fs::read(&self.0)?)?;
        Ok((DirectBid::decode(&bid)?, Proved::decode(&proved)?, notes))
    }
}

impl Drop for Saved {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_file(&self.0) {
            eprintln!("the saved bid {} is not removed: {err}", self.0.display());
        }
    }
}

/// The private key set `name` of the session, from the same secret as its signers.
fn session_keys(live: &mut Live, name: &str) -> PrivateSecrets {
    let mut part = |half: &str| *live.signer(&format!("{name}/{half}")).key.value();
    PrivateSecrets::new(AuthorizationSecretKey(part("ask")), part("d"), part("z"))
}

/// Waits until the head's clock is at or past `ms`.
async fn until(live: &Live, ms: u64) -> Res<()> {
    while live.now_ms().await? < ms {
        tokio::time::sleep(POLL).await;
    }
    Ok(())
}

/// Publishes the price and waits for each block only, not for the confirmation depth: on a chain that
/// needs one, the bid's moment would pass meanwhile.
async fn publish_now(live: &Live, s: &impl Republish) -> Res<()> {
    let (client, wallet, payer) = (&live.client, live.wallet(), live.payer);
    let payer_key = wallet.storage().key_chain().pub_account_secret(payer);
    let payer_key = payer_key.ok_or(SdkError::MissingKey(payer))?;
    for (plan, publisher) in s.price_plans(live).await? {
        let mut keys = vec![payer_key];
        keys.extend(publisher.map(|signer| &signer.key));
        let sent = send_signed(client, wallet, &plan, payer, &keys).await?;
        let block = confirm(client, sent.hash, POLL, inclusion_timeout()?, 0).await?;
        println!(
            "oracle: price at the bid   tx {} block {block:>4}",
            HashType(sent.hash)
        );
    }
    Ok(())
}

/// One bid as it landed.
struct Landed {
    bid: DirectBid,
    sent: PrivateSent,
    received: u128,
}

/// Proves a bid ahead, saves it, restarts the bidder, waits and sends. Returns the bidder as it
/// is after the bid.
async fn bid_ahead(
    live: &mut Live,
    (s, d): (&impl Republish, &Deployment),
    bidder: Bidder,
    (label, args, lead_ms): (&str, BidArgs, u64),
    won: Option<(&DirectBid, u128)>,
) -> Res<(Bidder, Landed)> {
    let now = live.claim_ms().await?;
    let moment = now.saturating_add(lead_ms);
    let started = std::time::Instant::now();
    let args = BidArgs {
        now_ms: moment,
        ..args
    };
    let (bid, proved) = bidder.prove(live, d, args, won).await?;
    println!(
        "{label}: proved in {} s for a moment {} s after it was started",
        started.elapsed().as_secs(),
        lead_ms.div_euclid(1000)
    );
    let saved = Saved::new(&bid, &proved, &bidder.notes()?)?;
    if live.now_ms().await? < moment {
        let (client, wallet) = (&live.client, live.wallet());
        match bidder.prover.check_proved(client, wallet, &proved).await {
            // The engine refuses a claimed time the chain has not reached; any other reason is an error.
            Err(SdkError::WouldRevert(why)) if why.contains("ClockClaim") => {
                println!("{label}: too early, so not sent");
            }
            Err(err) => return Err(err.into()),
            // The moment came while the check ran.
            Ok(()) if live.now_ms().await? >= moment => {}
            Ok(()) => return Err("a bid before its moment passes the check".into()),
        }
    } else {
        println!("{label}: the proof took longer than the lead (DIRECT_LEAD_S)");
    }
    drop((bid, proved));
    // The process stops here. What goes on has the key sets and the file.
    let (bid, proved, notes) = saved.read()?;
    let prover = Prover::new(bidder.secrets.clone()).with_notes(notes)?;
    let mut bidder = Bidder { prover, ..bidder };

    until(live, moment.saturating_sub(PRICE_AHEAD_MS)).await?;
    publish_now(live, s).await?;
    until(live, moment).await?;
    let before = bidder.stable(d)?;
    let (client, wallet) = (live.client.clone(), live.wallet());
    let sent = bidder.prover.send_proved(&client, wallet, &proved).await?;
    drop(saved);
    print_private(label, &sent);
    let landed = live.now_ms().await?;
    let paid = before.checked_sub(bidder.stable(d)?);
    if paid != Some(PAID) {
        return Err(format!("the bid paid {paid:?}").into());
    }
    let received = bidder.won(live, d, &bid).await?;
    println!(
        "{label}: paid {PAID}, received {received}; the head was {} s past its moment then",
        landed.saturating_sub(moment).div_euclid(1000)
    );
    let landed = Landed {
        bid,
        sent,
        received,
    };
    Ok((bidder, landed))
}

/// Every transaction as the chain has it: each pays inside its proof, none names one of `hidden`,
/// and the two aliases of each bid appear in that bid's transaction only.
async fn check_public(
    live: &Live,
    bids: &[Landed],
    claim: &PrivateSent,
    hidden: &[AccountId],
) -> Res<()> {
    let sent = || bids.iter().map(|landed| &landed.sent).chain([claim]);
    let names = |bytes: &[u8], id: AccountId| bytes.windows(32).any(|w| w == id.value());
    let mut public = Vec::new();
    for tx in sent() {
        if tx.declared.is_some() || !tx.proven_fee || tx.inbox_credits.len() != 1 {
            return Err("a transaction did not pay inside its proof".into());
        }
        let (included, _) = live
            .client
            .get_transaction(HashType(tx.hash))
            .await?
            .ok_or("a transaction is not on the chain")?;
        public.push((tx.hash, borsh::to_vec(&included)?));
    }
    if public
        .iter()
        .any(|(_, bytes)| hidden.iter().any(|id| names(bytes, *id)))
    {
        return Err("a transaction names the bidder".into());
    }
    for landed in bids {
        for alias in [landed.bid.bid.bidder, landed.bid.bid.collateral_to] {
            let naming: Vec<_> = public
                .iter()
                .filter(|(_, bytes)| names(bytes, alias))
                .map(|(hash, _)| *hash)
                .collect();
            if naming != [landed.sent.hash] {
                return Err("a bid's alias is not in its transaction alone".into());
            }
        }
    }
    Ok(())
}

/// The whole stage on `s`. Without a session secret the bidder's keys are the wallet's two private
/// key sets after the first `used`.
pub async fn direct_bids(
    live: &mut Live,
    s: &impl Republish,
    (slack_ms, used): (u64, usize),
) -> Res<()> {
    let lead_ms = setting("DIRECT_LEAD_S", 90)?.saturating_mul(1000);
    let second = setting("DIRECT_SECOND_BID", 1)? != 0;
    println!("proofs: {}", proving_mode());
    let d = s.engine_up(live, slack_ms).await?;
    let (owner, position) = s.open_owner(live).await?;

    let (secrets, keyring) = if env::var_os("SESSION_SECRET_FILE").is_some() {
        ([session_keys(live, "P"), session_keys(live, "Q")], None)
    } else {
        let mut keyring = Wallet::from_env_with_client(live.client.clone())?;
        let own = key_sets(&mut keyring, used)?;
        (own, Some(keyring))
    };
    let [p, q] = secrets.each_ref().map(PrivateSecrets::keys);
    let mut bidder = Bidder {
        prover: Prover::new(secrets.clone()),
        secrets,
        p,
        q,
    };
    let keys = bidder.p.clone();
    let shields = setup::shield(live, s, &d, (&mut bidder.prover, &keys), NATIVE).await?;
    let labels = ["shield native", "open P's holding", "shield stable"];
    for (label, sent) in labels.iter().zip(&shields) {
        print_private(label, sent);
    }
    bidder.open_target(live, &d, s.collateral_def()).await?;
    let nonce = setup::liquidate(live, s, &d, &owner, position, slack_ms).await?;

    let args = BidArgs {
        // Both are replaced by aliases.
        bidder: bidder.p.account(),
        collateral_to: bidder.q.account(),
        collateral_def: s.collateral_def(),
        position,
        nonce,
        max_debt_in: PAID,
        min_collateral_out: MIN_RECEIVED,
        now_ms: 0,
    };
    let on = (s, &d);
    let order = ("direct bid", args, lead_ms);
    let (mut bidder, first) = bid_ahead(live, on, bidder, order, None).await?;
    let mut bids = vec![first];
    if second {
        let won = bids.first().map(|first| (&first.bid, first.received));
        let order = ("second bid, claims first", args, lead_ms);
        let (after, landed) = bid_ahead(live, on, bidder, order, won).await?;
        bidder = after;
        bids.push(landed);
    }
    let last = bids.last().ok_or("no bid was sent")?;
    let entropy = fresh();
    let plan = |fee| plan_direct_claim(&d, &last.bid, last.received, &entropy, inbox(fee));
    let (client, free) = (&live.client, plan(0)?);
    let fee = bidder
        .prover
        .price_in_proof(client, live.wallet(), &free, None)
        .await?;
    let claim = bidder
        .prover
        .send(client, live.wallet(), &plan(fee)?, None)
        .await?;
    print_private("claim", &claim);

    let received = bids
        .iter()
        .fold(0_u128, |sum, landed| sum.saturating_add(landed.received));
    let accounts = bidder.accounts();
    let held = bidder.prover.notes().holding(bidder.q.account(), d.token)?;
    if held.map(|held| (held.definition_id, held.balance)) != Some((s.collateral_def(), received)) {
        return Err("Q does not hold what the bids won".into());
    }
    let holder = live.signer("holder").account;
    let hidden = [accounts[0], accounts[1], holder];
    check_public(live, &bids, &claim, &hidden).await?;
    println!("public ok: no transaction names the bidder, and no two share a bid's alias");
    notes_in_state(live, &bidder.prover, &accounts).await?;
    if let Some(keyring) = &keyring {
        wallet_sync(live, keyring, &bidder.prover, &d, &accounts).await?;
        println!("wallet sync ok: a rescan from genesis finds both private accounts");
    }
    session::print_summary(&live.rows);
    let hashes: Vec<String> = bids
        .iter()
        .map(|b| HashType(b.sent.hash).to_string())
        .collect();
    println!(
        "direct ok: bid {} claim {}",
        hashes.join(","),
        HashType(claim.hash)
    );
    Ok(())
}
