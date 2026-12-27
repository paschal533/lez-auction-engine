//! A collateral auction priced by Logos's own averaging oracle, against the patched Logos 0.4
//! stablecoin, on a live LEZ v0.4.1 sequencer.
//!
//! 1. A key reports the first price, one unit of collateral per coin, and opens an averaging window.
//!    The stablecoin and the engine name the window's price actor.
//! 2. An owner and a bidder borrow, and the average is recorded and published once.
//! 3. The market moves at once to 1.08, that is, the collateral falls. The published average follows
//!    block by block and is behind the market the whole time.
//! 4. The stablecoin's admin raises the minimum ratio, the position is liquidated, and a partial bid
//!    pays the average of that moment, not the market.
//! 5. While nobody records, the average cannot be published. After a record it can, and the final
//!    bid pays the newer, higher average. The owner claims the leftover.
//!
//! Every published average is compared with the ring of entries on the chain and with the two prices
//! that went in. Every bid is compared with the average that was published when it landed.
//!
//! Environment: as `examples/logos.rs`, with upstream's `twap_oracle` as `PRICE_PROGRAM` and the
//! window in `LOGOS_AVERAGE_WINDOW_MS`.

use std::time::Duration;

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use engine_core::state::{AuctionPhase, AuctionState};
use sdk::session::{Live, Res, clock_granularity_ms_from_env, print_summary, slack_ms_from_env};
use twap_oracle_core::{price_to_tick, tick_to_oracle_price};
use upstream_host_tests::{
    Average, Q64, RAY, Setup,
    live::{Logos, Lot, Programs, average_window_from_env, check, expect_refused, step_plan},
};

const COLLATERAL: u128 = 9_000_000;
const DEBT: u128 = 3_000_000;
/// The bidder's own position, still safe at a ratio of 4.
const BIDDER_COLLATERAL: u128 = 60_000_000;
const BIDDER_DEBT: u128 = 6_000_000;
const PARTIAL: u128 = 1_000_000;
/// The market after its move, collateral per coin.
const FALLEN: u128 = Q64 * 108 / 100;
/// How often the average is published on the way.
const ROUNDS: usize = 5;
/// A whole, for discounts.
const ONE: u128 = 100_000_000;

/// `price` as a decimal, for a line of output.
fn shown(price: u128) -> String {
    let scaled = price.saturating_mul(10_000) >> 64;
    format!("{}.{:04}", scaled / 10_000, scaled % 10_000)
}

/// Someone records the live price and publishes the average. Checks the published price against the
/// ring on the chain: the whole ring's mean tick, rounded down.
async fn publish(live: &mut Live, s: &Logos, a: Average) -> Res<u128> {
    live.run("oracle: RecordTick", &step_plan(&a.record())?)
        .await?;
    live.run("oracle: PublishPrice", &step_plan(&a.publish())?)
        .await?;
    let now = s.prices(live).await?;
    let first = now.ring.entries.first().ok_or("the ring is empty")?;
    let last = usize::try_from(now.ring.write_index)?
        .checked_sub(1)
        .and_then(|newest| now.ring.entries.get(newest))
        .ok_or("the ring has no newest entry")?;
    // Past the newest entry the recorded price counts until the last report, and the live one after.
    let ms = |from: u64, to: u64| i64::try_from(to.saturating_sub(from));
    let end = now.published.timestamp;
    let reported = now.live.last_updated.clamp(last.timestamp, end);
    let parts = [
        (now.ring.last_recorded_tick, ms(last.timestamp, reported)?),
        (now.live.tick, ms(reported, end)?),
    ];
    let whole = ms(first.timestamp, end)?;
    let sum = parts
        .iter()
        .try_fold(last.tick_cumulative, |sum, (tick, held)| {
            sum.checked_add(i64::from(*tick).checked_mul(*held)?)
        })
        .ok_or("the sum of the ticks does not fit")?;
    let mean = sum.checked_div_euclid(whole).ok_or("an empty window")?;
    check(
        now.published.price == tick_to_oracle_price(i32::try_from(mean)?),
        "the published price is the ring's average",
    )?;
    println!(
        "average {} of {} entries over {} s; the market is at {}",
        shown(now.published.price),
        now.ring.total_entries,
        whole.div_euclid(1000),
        shown(tick_to_oracle_price(now.live.tick))
    );
    Ok(now.published.price)
}

/// The discount `ms` after an auction's start, in parts of [`ONE`], on the schedule of the test
/// parameters: 2 % rising to 10 % over 45 minutes.
fn discount(ms: u64) -> u128 {
    let risen = u128::from(ms.min(2_700_000)).saturating_mul(ONE * 8 / 100) / 2_700_000;
    risen.saturating_add(ONE * 2 / 100)
}

/// Bids and checks what the bid was charged: the collateral it got is what `average` buys at the
/// auction's discount of that moment, which lies between the chain's times before and after it. At
/// the market's price, 3 to 5 % away, or at the redemption price it would fail.
async fn bid_at(
    live: &mut Live,
    lot: &Lot<'_>,
    (label, coins): (&str, u128),
    (before, average): (&AuctionState, u128),
) -> Res<AuctionState> {
    let from = live.claim_ms().await?.saturating_sub(before.start_ms);
    let after = lot.bid(live, label, coins).await?;
    let to = live.now_ms().await?.saturating_sub(before.start_ms);
    let part = |after: u128, before: u128| after.checked_sub(before).ok_or("a figure fell");
    let paid = part(after.debt_raised, before.debt_raised)?
        .saturating_add(part(after.penalty_raised, before.penalty_raised)?);
    let sold = part(after.collateral_sold, before.collateral_sold)?;
    let bought = |ms| {
        let undiscounted = paid.saturating_mul(average) >> 64;
        undiscounted
            .saturating_mul(ONE)
            .checked_div(ONE.saturating_sub(discount(ms)))
            .unwrap_or_default()
    };
    println!(
        "{label}: {sold} of collateral, and the average buys {} to {}",
        bought(from),
        bought(to)
    );
    check(
        sold.saturating_add(3) >= bought(from) && sold <= bought(to).saturating_add(3),
        "the bid paid the published average less the auction's discount",
    )?;
    Ok(after)
}

async fn run(live: &mut Live, slack_ms: u64) -> Res<()> {
    let window_ms = average_window_from_env()?.ok_or("LOGOS_AVERAGE_WINDOW_MS is not set")?;
    let programs = Programs::from_env()?;
    let s = Logos::deploy_priced(live, programs, Setup::default(), Some(window_ms)).await?;
    let a = s.average.ok_or("the price is not an average")?;
    println!(
        "a window of {window_ms} ms takes an entry every {} ms; an entry is too old to publish after {} ms",
        a.step_ms(),
        a.max_tail_ms()
    );
    let args = (
        EngineParamsArgs::defaults_for_tests(),
        CollateralArgs::defaults_for_tests(),
    );
    let d = s.engine_up(live, 1, args, None, slack_ms).await?;
    let owner = s.open_position(live, "owner", COLLATERAL, DEBT).await?;
    let bidder = s
        .open_position(live, "bidder", BIDDER_COLLATERAL, BIDDER_DEBT)
        .await?;
    let lot = Lot {
        s: &s,
        d: &d,
        position: owner.key.account,
        bidder: &bidder,
        slack_ms,
    };
    let flat = publish(live, &s, a).await?;
    check(flat == Q64, "the average of a flat price is that price")?;

    live.run("oracle: the market moves", &step_plan(&a.report(FALLEN))?)
        .await?;
    let market = tick_to_oracle_price(price_to_tick(FALLEN));
    let mut average = flat;
    for _ in 0..ROUNDS {
        let next = publish(live, &s, a).await?;
        check(
            next > average && next < market,
            "the average follows the market and stays behind it",
        )?;
        average = next;
    }

    s.set_ratio(live, RAY.saturating_mul(4)).await?;
    let opened = lot.liquidate(live, "engine: Liquidate").await?;
    let partial = ("engine: Bid (partial)", PARTIAL);
    let partial = bid_at(live, &lot, partial, (&opened, average)).await?;

    let newest = s.prices(live).await?.published.timestamp;
    let too_old = newest.saturating_add(a.max_tail_ms());
    while live.now_ms().await? <= too_old {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    expect_refused(
        live,
        "publishing with no entry for four steps",
        &step_plan(&a.publish())?,
        "observations are stale",
    )
    .await?;
    let later = publish(live, &s, a).await?;
    check(later > average, "the average moved on during the auction")?;
    let last = ("engine: Bid (final)", opened.amount_to_raise);
    let settled = bid_at(live, &lot, last, (&partial, later)).await?;
    check(
        settled.phase == AuctionPhase::Settled && settled.debt_raised == opened.debt_principal,
        "the auction settled with its whole debt raised",
    )?;
    lot.claim(live, &owner).await?;
    println!(
        "average ok: the market at {}, the auction at {} and then {}; raised {} debt and {} penalty for {} collateral, leftover {} claimed",
        shown(market),
        shown(average),
        shown(later),
        settled.debt_raised,
        settled.penalty_raised,
        settled.collateral_sold,
        settled.leftover_claimable
    );
    Ok(())
}

#[tokio::main]
async fn main() -> Res<()> {
    let slack_ms = slack_ms_from_env()?;
    let tag = std::env::var("RUN_TAG").unwrap_or_else(|_| "e2e".into());
    let mut live = Live::connect(
        format!("{tag}/logos-average"),
        clock_granularity_ms_from_env()?,
    )?;
    let outcome = run(&mut live, slack_ms).await;
    print_summary(&live.rows);
    outcome?;
    println!("logos_average complete");
    Ok(())
}
