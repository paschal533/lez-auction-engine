//! Finishes the auction a `slice` run left open, on the same deployment: reads the auction of the
//! run's owner position and, while it is `Auctioning`, bids for the rest of it (`Bid`, resent as
//! `slice` resends it), then claims any leftover, and checks the end state. If the bid would be
//! refused because the oracle's price has gone stale, `slice`'s last price (0.5) is published
//! again first. Nothing is deployed or funded: every account is the one `slice` made under the
//! same `RUN_TAG` and session secret.
//!
//! By default it is a dry run: each step it would take is simulated against the head and nothing
//! is sent. A step that depends on an earlier one (the claim, after the bid) can only be simulated
//! once the earlier one has landed. `FINISH_SEND=1` sends.
//!
//! Environment: as `slice` (`SEQUENCER_URL`, the five `*_PROGRAM` accounts, `PAYER`, `RUN_TAG`,
//! `SLACK_MS`, `CLOCK_GRANULARITY_MS`, `TIMED_RESENDS`, `CONFIRM_DEPTH`), and
//! - `FINISH_SEND`: `1` to send; anything else, or unset, is a dry run;
//! - `PAYER_FLOOR`: the balance the payer must keep; a send whose fee ceiling could take it
//!   below is refused before it is sent.

use engine_core::{
    actors::{config_actor, record_actor},
    state::{AuctionPhase, AuctionState, LiquidationRecordState},
};
use lee::AccountId;
use sdk::{
    BidArgs, Deployment, Plan,
    session::{Live, Programs, RAY, Res, Setup, print_summary},
};
use sequencer_service_rpc::RpcClient as _;

/// `slice`'s config salt.
const SALT: u64 = 1;
/// `slice`'s last publication: the price the auction was bid at.
const PRICE_RAY: u128 = RAY / 2;
/// The engine's error name for a price too old to bid on.
const STALE_FEED: &str = "PriceFeedStale";
/// The most debt the bid may bring: `slice`'s final bid. The engine takes only what is left.
const MAX_DEBT_IN: u128 = 660_000;

struct Open {
    position: AccountId,
    nonce: u64,
    owner: AccountId,
    bidder: AccountId,
    send: bool,
    slack_ms: u64,
}

async fn auction_state(live: &Live, d: &Deployment, open: &Open) -> Res<AuctionState> {
    let actor = d.auction(open.position, open.nonce);
    live.state(actor, "auction", AuctionState::decode).await
}

fn describe(a: &AuctionState) -> String {
    format!(
        "phase {:?}, debt_raised {} of {}, collateral_left {}, leftover {} claimable, {} claimed",
        a.phase,
        a.debt_raised,
        a.amount_to_raise,
        a.collateral_left,
        a.leftover_claimable,
        a.leftover_claimed
    )
}

/// Sends `plan`, or in a dry run simulates it. Returns whether it was sent.
async fn step(live: &mut Live, send: bool, label: &str, plan: &Plan) -> Res<bool> {
    if send {
        live.run(label, plan).await?;
    } else {
        let cycles = live.simulate(plan).await?;
        println!("dry run: {label} would apply at the head, {cycles} cycles; not sent");
    }
    Ok(send)
}

/// The bid for the rest of the auction. Returns whether it was sent.
async fn bid(live: &mut Live, s: &Setup, d: &Deployment, open: &Open) -> Res<bool> {
    let bid_at = |now_ms| {
        let args = BidArgs {
            bidder: open.bidder,
            collateral_to: open.bidder,
            collateral_def: s.collateral_def,
            position: open.position,
            nonce: open.nonce,
            max_debt_in: MAX_DEBT_IN,
            min_collateral_out: 0,
            now_ms,
        };
        sdk::plan_bid(d, &args)
    };
    let label = "engine: Bid (final)";
    // Simulated first, sent or not: a stale feed is cured by a publication, not by a bid.
    let plan = bid_at(live.claim_ms().await?)?;
    if let Err(err) = live.simulate(&plan).await {
        if !err.to_string().contains(STALE_FEED) {
            return Err(format!("{label}: {err}").into());
        }
        println!("{label} would be refused now: the oracle's price is stale ({STALE_FEED})");
        let publish = s.publish_plan(live, PRICE_RAY, 0).await?;
        if !step(live, open.send, "oracle: price 0.5", &publish).await? {
            println!("dry run: the bid can be simulated only after the publication has landed");
            return Ok(false);
        }
    }
    if open.send {
        live.run_timed(label, open.slack_ms, bid_at).await?;
        return Ok(true);
    }
    step(live, false, label, &plan).await
}

/// Bid while the auction is open, then the claim. Returns whether the auction is finished (the
/// end state is then asserted); a dry run stops, unfinished, at the first step it cannot simulate.
async fn finish(live: &mut Live, s: &Setup, d: &Deployment, open: &Open) -> Res<bool> {
    let found = auction_state(live, d, open).await?;
    println!("auction nonce {}: {}", open.nonce, describe(&found));
    match found.phase {
        AuctionPhase::AwaitingSeize => return Err("the auction still awaits its seizure".into()),
        AuctionPhase::Auctioning => {
            if !bid(live, s, d, open).await? {
                println!("dry run: what follows the bid can be simulated only after it has landed");
                return Ok(false);
            }
        }
        AuctionPhase::Settled => {}
    }
    let settled = auction_state(live, d, open).await?;
    if settled.phase != AuctionPhase::Settled {
        return Err(format!("after the bid: {}", describe(&settled)).into());
    }
    if settled.leftover_claimable > settled.leftover_claimed {
        let claim = sdk::plan_claim_leftover(
            d,
            s.collateral_def,
            (open.owner, open.owner),
            open.position,
            open.nonce,
        )?;
        if !step(live, open.send, "engine: ClaimLeftover", &claim).await? {
            return Ok(false);
        }
    }
    let vault = d.vault(open.position, open.nonce).account_id;
    let vault = live.balance(d.holding_of(vault, s.collateral_def)).await?;
    let end = auction_state(live, d, open).await?;
    println!("auction: {}; vault {vault}", describe(&end));
    if vault != 0 || end.leftover_claimed != end.leftover_claimable {
        return Err("the auction is settled but its leftover is not all claimed".into());
    }
    Ok(true)
}

#[tokio::main]
async fn main() -> Res<()> {
    let programs = Programs::from_env()?;
    let slack_ms = sdk::session::slack_ms_from_env()?;
    let tag = std::env::var("RUN_TAG").map_err(|_| "RUN_TAG is not set (the slice run's tag)")?;
    let granularity_ms = sdk::session::clock_granularity_ms_from_env()?;
    let send = std::env::var("FINISH_SEND").is_ok_and(|value| value == "1");
    let mut live = Live::connect(tag, granularity_ms)?;
    println!(
        "payer {} balance {}, floor {:?}; {}",
        live.payer,
        live.client.get_account_balance(live.payer).await?,
        live.payer_floor,
        if send {
            "SENDING"
        } else {
            "dry run, nothing is sent"
        }
    );
    let setup = Setup::attach(&mut live, programs);
    let admin = live.signer("admin");
    let config = config_actor(setup.p.engine, admin.account, SALT);
    let snapshot = live.snapshot(&[config.account_id]).await?;
    let d = Deployment::load(&snapshot, setup.p.engine, config.account_id)?;
    let owner = live.signer("owner");
    let bidder = live.signer("bidder");
    let [position, _, _] = setup.seized_actors(owner.account);
    let record = record_actor(d.engine, d.config.account_id, position.account_id);
    let count = live
        .state(record, "liquidation record", LiquidationRecordState::decode)
        .await?
        .count;
    let open = Open {
        position: position.account_id,
        nonce: count
            .checked_sub(1)
            .ok_or("this position was never liquidated")?,
        owner: owner.account,
        bidder: bidder.account,
        send,
        slack_ms,
    };
    let outcome = finish(&mut live, &setup, &d, &open).await;
    print_summary(&live.rows);
    if outcome? {
        println!("finish complete");
    } else {
        println!("dry run complete: nothing was sent, the auction is as it was");
    }
    Ok(())
}
