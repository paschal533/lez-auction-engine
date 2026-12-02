//! The mint bucket (Plan 12, spec 3.7) end to end: a debt take spends from a token bucket that
//! refills linearly, so the debt auctions cannot mint more than the bucket holds per period.
//!
//! The world is Plan 5's lot-3 shortfall (`U` = 10_000, a 500-coin lot) with the protocol token
//! at a reference price of `RAY / 9`: a whole-lot take at `T0` mints 4_500 protocol tokens, 250
//! coin mint 2_250. `harness::invariants::check` after every send.

use auction_engine_params::args::EngineParamsArgs;
use engine_core::{
    check::fail_text,
    ext::AccountingExt,
    risk_core::{EngineExtArgs, RiskArgs, RiskError},
};
use harness::{World, expect_revert, invariants, system::TAKER, world::RAY};
use lee::error::LeeError;
use lee_core::program::TransactionEvent;

/// The chain time the tests start at, ms. A fresh bucket (level 0, stamped 0) is full only once
/// the clock has passed one period since 0, so `T0` must exceed the longest period (a week);
/// real chain time (epoch ms) always does.
const T0: u64 = 2_000_000_000;
/// The taker's stablecoin, minted by the host.
const TAKER_STABLE: u128 = 1_000;
/// One hour, the shortest bucket period.
const HOUR_MS: u64 = 3_600_000;
/// One week, the longest bucket period.
const WEEK_MS: u64 = 604_800_000;

type Sent = Result<Vec<TransactionEvent>, LeeError>;

/// `ext` with the bucket on and everything else legacy.
fn bucket_ext(cap: u128, period_ms: u64) -> EngineExtArgs {
    EngineExtArgs {
        mint_bucket_cap: cap,
        mint_bucket_period_ms: period_ms,
        ..EngineExtArgs::legacy()
    }
}

/// The lot-3 shortfall booked, the taker funded, the chain at `T0`, the engine's `ext` as given.
fn world(ext: EngineExtArgs) -> World {
    let mut w = World::bare();
    w.init_system_with_ext(
        EngineParamsArgs {
            protocol_token_enabled: true,
            protocol_token_ref_price: RAY / 9,
            ..World::engine_params()
        },
        None,
        World::collateral_args(),
        RiskArgs::legacy(),
        ext,
    );
    w.set_now_ms(T0);
    w.book_shortfall();
    w.fund_bidder(TAKER, TAKER_STABLE);
    invariants::check(&w);
    w
}

fn checked(w: &World, sent: Sent) -> Sent {
    invariants::check(w);
    sent
}

fn start(w: &mut World, nonce: u64) {
    let sent = w.start_debt(nonce);
    checked(w, sent).expect("starts");
}

fn take(w: &mut World, nonce: u64, amount_coin: u128) -> Sent {
    let sent = w.take_debt(nonce, amount_coin, 0);
    checked(w, sent)
}

fn expect_bucket_refusal(sent: Sent) {
    expect_revert(sent, &fail_text(RiskError::EpochMintCapReached));
}

fn minted(w: &World) -> u128 {
    w.accounting_state().total_protocol_minted
}

#[test]
fn take_debt_refused_beyond_the_bucket() {
    let mut w = world(bucket_ext(4_000, HOUR_MS));
    start(&mut w, 0);
    // The whole lot would mint 4_500, above the bucket's 4_000.
    expect_bucket_refusal(take(&mut w, 0, 500));
    assert_eq!(minted(&w), 0);
    assert_eq!(w.accounting_state().ext, AccountingExt::default());
    // Half the lot mints 2_250.
    take(&mut w, 0, 250).expect("within the bucket");
    assert_eq!(minted(&w), 2_250);
    assert_eq!(
        w.accounting_state().ext,
        AccountingExt {
            bucket: 1_750,
            bucket_ts_ms: T0
        }
    );
}

#[test]
fn bucket_refill_allows_a_later_take() {
    let mut w = world(bucket_ext(4_000, HOUR_MS));
    start(&mut w, 0);
    take(&mut w, 0, 250).expect("within the bucket");
    // Another 2_250 does not fit the remaining 1_750 at the same time.
    expect_bucket_refusal(take(&mut w, 0, 250));
    // A full period later the bucket is full again.
    w.set_now_ms(T0 + HOUR_MS);
    let before = minted(&w);
    take(&mut w, 0, 250).expect("the bucket refilled");
    let d = minted(&w) - before;
    assert!(d <= 4_000, "minted {d}");
    assert_eq!(
        w.accounting_state().ext,
        AccountingExt {
            bucket: 4_000 - d,
            bucket_ts_ms: T0 + HOUR_MS
        }
    );
}

#[test]
fn restarted_debt_auctions_share_the_bucket() {
    let mut w = world(bucket_ext(5_000, WEEK_MS));
    start(&mut w, 0);
    take(&mut w, 0, 500).expect("the whole lot fits the bucket");
    assert_eq!(minted(&w), 4_500);
    assert_eq!(w.accounting_state().ext.bucket, 500);
    // The legacy relist delay (10 min) later a second auction starts; its bucket is the same.
    w.set_now_ms(T0 + 600_000);
    start(&mut w, 1);
    // Room: 500 + floor(5_000 * 600_000 / 604_800_000) = 504; the whole lot would mint 4_500.
    expect_bucket_refusal(take(&mut w, 1, 500));
    take(&mut w, 1, 50).expect("450 fit the room of 504");
    assert_eq!(minted(&w), 4_950);
}

#[test]
fn legacy_bucket_off_is_unchanged() {
    let mut w = world(EngineExtArgs::legacy());
    start(&mut w, 0);
    take(&mut w, 0, 500).expect("no bucket, no limit but the absolute cap");
    assert_eq!(minted(&w), 4_500);
    assert_eq!(w.accounting_state().ext, AccountingExt::default());
}
