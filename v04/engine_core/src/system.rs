//! Pure system-operation computations (design note §4.2 rows 9-16), each a call into
//! `auction_core` as v0.2.4 makes it: the implicit settle against the buffer's actual balance
//! (v0.2.4 `settle::implicit_settle`) and the protocol token's reference price (v0.2.4
//! `system::ref_price`). `check_solvency` (row 16) lives in `crate::solvency` (file size) and is
//! re-exported here.

use auction_core::{
    price::OracleScale,
    system::{close_debt, close_surplus, start_debt, start_surplus, take_debt, take_surplus},
};
use auction_engine_params::EngineError;
use risk_core::{
    FeedFault, FeedPolicy, MintBucketArgs, REF_SCALE_STANDARD, bucket, effective_ref_price_ext,
    validate_feed_ext,
};

pub use crate::solvency::check_solvency_op;
use crate::{
    check::Refusal,
    ext::AccountingExt,
    state::AccountingState,
    system_state::{
        DebtAuctionState, RefReading, SurplusAuctionState, SystemCtx, SystemPhase, TAG_DEBT,
        TAG_SURPLUS,
    },
};

/// `settle_debt(u128::MAX)` against the buffer's actual balance: the new state and the amount to
/// burn from the buffer.
#[must_use]
pub fn implicit_settle(acc: &AccountingState, buffer: u128) -> (AccountingState, u128) {
    let (next, burned) = acc.core().settle_debt(u128::MAX, buffer);
    (AccountingState::with_core(acc, &next), burned)
}

/// The protocol token's reference price, RAY: the admin price; a configured reference oracle
/// whose reading is valid (age against `now_ms + slack_ms` (ADR-058), confidence, within the
/// sanity window around `admin`, all from `ctx.ext`) overrides it, clamped to `ext.ref_clamp_bps`
/// of the admin price. A missing, invalid or undecodable reading falls back to the admin price
/// (v0.2.4's `OutOfRange` fallback), as does an unknown `ref_scale` (unreachable once validated).
/// A standard price ([`REF_SCALE_STANDARD`]) is already RAY here (`upstream::reference`).
#[must_use]
pub fn ref_price(ctx: &SystemCtx, reading: Option<RefReading>, now_ms: u64) -> u128 {
    let admin = ctx.ref_price_ray;
    if ctx.ref_oracle.is_none() {
        return admin;
    }
    let scale = match ctx.ext.ref_scale {
        0 | REF_SCALE_STANDARD => OracleScale::Ray,
        1 => OracleScale::Q64x64,
        _ => return admin,
    };
    let policy = FeedPolicy {
        scale,
        max_age_ms: ctx.ref_max_age_ms,
        max_conf_bps: ctx.ext.ref_conf_bps,
        sanity_lo_bps: ctx.ext.ref_sanity_lo_bps,
        sanity_hi_bps: ctx.ext.ref_sanity_hi_bps,
        feed_min_raw: 0,
        feed_max_raw: u128::MAX,
    };
    let validity = match reading {
        Some(RefReading::Valid(r)) => validate_feed_ext(
            &r.to_core(),
            &policy,
            admin,
            now_ms.saturating_add(ctx.slack_ms),
        ),
        Some(RefReading::Undecodable) | None => Err(FeedFault::OutOfRange),
    };
    effective_ref_price_ext(admin, Some(validity), ctx.ext.ref_clamp_bps)
}

/// v0.2.4 `start_surplus_auction` against the buffer's actual balance `buffer`: the implicit
/// settle, then `auction_core`'s start rules (no unbacked debt left, buffer ≥ target + lot, the
/// delay since the last end, none live), then the booking (`surplus_live`, the next nonce, the
/// lot out). Returns the accounting, the new auction (reference price `reference` snapshotted)
/// and the amount the settle burns from the buffer.
///
/// # Errors
/// `NonceMismatch` unless `nonce` is the accounting's next surplus nonce; `auction_core`'s start
/// errors; `Math` on overflow.
pub fn start_surplus_op(
    acc: &AccountingState,
    ctx: &SystemCtx,
    buffer: u128,
    reference: u128,
    now_ms: u64,
    nonce: u64,
) -> Result<(AccountingState, SurplusAuctionState, u128), EngineError> {
    if nonce != acc.surplus_nonce {
        return Err(EngineError::NonceMismatch);
    }
    let (settled, burned) = implicit_settle(acc, buffer);
    let buffer_after = buffer.checked_sub(burned).ok_or(EngineError::Math)?;
    let started = start_surplus(
        &settled.core(),
        buffer_after,
        ctx.protocol_token.is_some(),
        acc.last_surplus_end_ms,
        now_ms,
        &ctx.system.to_core()?,
        acc.surplus_live,
    )?;
    let state = SurplusAuctionState {
        tag: TAG_SURPLUS,
        config: ctx.config,
        nonce,
        lot_left: started.lot_left,
        start_ms: started.start_ms,
        ref_ray: reference,
        phase: SystemPhase::Live,
        close: None,
    };
    let next = AccountingState {
        surplus_live: true,
        surplus_nonce: nonce.checked_add(1).ok_or(EngineError::Math)?,
        total_surplus_lots_out: settled
            .total_surplus_lots_out
            .checked_add(started.lot_left)
            .ok_or(EngineError::Math)?,
        ..settled
    };
    Ok((next, state, burned))
}

/// v0.2.4 `take_surplus` on the auction `s`: the next state, the protocol tokens owed and the
/// stablecoin filled (`old.lot_left − new.lot_left`, at most `amount_coin`), priced at the
/// snapshotted `s.ref_ray`.
///
/// # Errors
/// `auction_core`'s take errors (`NotLive`, `ZeroFill`, `DustRemainder`, `Slippage`); the
/// stored system parameters' validation errors.
pub fn take_surplus_op(
    s: &SurplusAuctionState,
    ctx: &SystemCtx,
    (amount_coin, max_protocol_in): (u128, u128),
    now_ms: u64,
) -> Result<(SurplusAuctionState, u128, u128), EngineError> {
    let sys = ctx.system.to_core()?;
    let (next, tokens) = take_surplus(
        &s.core(),
        amount_coin,
        max_protocol_in,
        s.ref_ray,
        &sys,
        now_ms,
    )?;
    let filled = s
        .lot_left
        .checked_sub(next.lot_left)
        .ok_or(EngineError::Math)?;
    Ok((s.with_core(&next), tokens, filled))
}

/// v0.2.4 `close_surplus_auction` on the auction `s` (after `system_ttl_ms`): the ended state.
///
/// # Errors
/// `NotLive`, `DelayNotElapsed`; the stored system parameters' validation errors.
pub fn close_surplus_op(
    s: &SurplusAuctionState,
    ctx: &SystemCtx,
    now_ms: u64,
) -> Result<SurplusAuctionState, EngineError> {
    let (next, _remainder) = close_surplus(&s.core(), &ctx.system.to_core()?, now_ms)?;
    Ok(s.with_core(&next))
}

/// The debt start's checks before any read (v0.2.4 `start_debt_auction`): `nonce` is the
/// accounting's next debt nonce, and the relist delay `relist_delay_ms` (the engine's
/// `debt_relist_delay_ms`) since the last debt auction's end has elapsed at the claimed time
/// `now_ms` (ADR-039; the sum saturates, so an overflow blocks).
///
/// # Errors
/// `NonceMismatch`, `DelayNotElapsed`.
pub fn debt_precheck(
    acc: &AccountingState,
    nonce: u64,
    now_ms: u64,
    relist_delay_ms: u64,
) -> Result<(), EngineError> {
    if nonce != acc.debt_nonce {
        return Err(EngineError::NonceMismatch);
    }
    let relist_at = acc.last_debt_end_ms.saturating_add(relist_delay_ms);
    if acc.last_debt_end_ms > 0 && now_ms < relist_at {
        return Err(EngineError::DelayNotElapsed);
    }
    Ok(())
}

/// v0.2.4 `start_debt_auction` against the buffer's actual balance `buffer`: the pre-checks, the
/// implicit settle, then `auction_core`'s start rules on `buffer − burned` (one live auction,
/// token configured, `unbacked − buffer ≥ debt_lot`, a usable start amount at `reference`), then
/// the booking (`record_debt_start(lot)`, `debt_live`, the next nonce). Returns the accounting,
/// the new auction and the amount the settle burns from the buffer.
///
/// `token_ok` / `mint_authority_ok` are `true` by construction: the protocol definition is the
/// engine's PDA, made at `Init` with mint authority `(K, T)`, which the engine never hands on, so
/// `ProtocolTokenMismatch` / `MintAuthorityMissing` are unreachable.
///
/// # Errors
/// [`debt_precheck`]'s; `auction_core`'s start errors; `Math` on overflow.
pub fn start_debt_op(
    acc: &AccountingState,
    ctx: &SystemCtx,
    buffer: u128,
    reference: u128,
    now_ms: u64,
    nonce: u64,
) -> Result<(AccountingState, DebtAuctionState, u128), EngineError> {
    debt_precheck(acc, nonce, now_ms, ctx.ext.debt_relist_delay_ms)?;
    let (settled, burned) = implicit_settle(acc, buffer);
    let buffer_after = buffer.checked_sub(burned).ok_or(EngineError::Math)?;
    let started = start_debt(
        &settled.core(),
        buffer_after,
        ctx.protocol_token.is_some(),
        true,
        true,
        reference,
        &ctx.system.to_core()?,
        now_ms,
        acc.debt_live,
    )?;
    let state = DebtAuctionState {
        tag: TAG_DEBT,
        config: ctx.config,
        nonce,
        lot_left: 0,
        start_amount: 0,
        start_ms: 0,
        phase: SystemPhase::Live,
    }
    .with_core(&started);
    let booked = settled.core().record_debt_start(started.lot_left);
    let next = AccountingState {
        debt_live: true,
        debt_nonce: nonce.checked_add(1).ok_or(EngineError::Math)?,
        ..AccountingState::with_core(&settled, &booked)
    };
    Ok((next, state, burned))
}

/// v0.2.4 `take_debt` on the auction `d`: the next state, the protocol tokens minted and the
/// stablecoin filled (`old.lot_left − new.lot_left`, at most `amount_coin`, which the taker burns).
///
/// # Errors
/// `auction_core`'s take errors (`NotLive`, `ZeroFill`, `DustRemainder`, `Slippage`); the
/// stored system parameters' validation errors.
pub fn take_debt_op(
    d: &DebtAuctionState,
    ctx: &SystemCtx,
    (amount_coin, min_protocol_out): (u128, u128),
    now_ms: u64,
) -> Result<(DebtAuctionState, u128, u128), EngineError> {
    let sys = ctx.system.to_core()?;
    let (next, minted) = take_debt(&d.core(), amount_coin, min_protocol_out, &sys, now_ms)?;
    let filled = d
        .lot_left
        .checked_sub(next.lot_left)
        .ok_or(EngineError::Math)?;
    Ok((d.with_core(&next), minted, filled))
}

/// v0.2.4 `close_debt_auction` on the auction `d` (after `system_ttl_ms`): the ended state and
/// the released (untaken) lot.
///
/// # Errors
/// `NotLive`, `DelayNotElapsed`; the stored system parameters' validation errors.
pub fn close_debt_op(
    d: &DebtAuctionState,
    ctx: &SystemCtx,
    now_ms: u64,
) -> Result<(DebtAuctionState, u128), EngineError> {
    let (next, released) = close_debt(&d.core(), &ctx.system.to_core()?, now_ms)?;
    Ok((d.with_core(&next), released))
}

/// The accounting's booking of a debt take (v0.2.4 `take_debt`): `record_debt_take(filled)`,
/// `minted` added to `total_protocol_minted`; a take that emptied the lot (`ended`) ends the
/// auction at `now_ms` (ADR-039). The mint is spent from the mint bucket `bucket` (spec 3.7):
/// with `bucket.cap == 0` the bucket is off and the accounting's `ext` is kept.
///
/// # Errors
/// `Math` if `filled` exceeds the reservation (ADR-024 pairing) or a total overflows;
/// `EpochMintCapReached` if `minted` exceeds the bucket's refilled level.
pub fn book_debt_take(
    acc: &AccountingState,
    (filled, minted): (u128, u128),
    ended: bool,
    now_ms: u64,
    bucket: MintBucketArgs,
) -> Result<AccountingState, Refusal> {
    if filled > acc.debt_on_auction {
        return Err(EngineError::Math.into());
    }
    let total_protocol_minted = acc
        .total_protocol_minted
        .checked_add(minted)
        .ok_or(EngineError::Math)?;
    let (level, bucket_ts_ms) =
        bucket::take(acc.ext.bucket, acc.ext.bucket_ts_ms, bucket, now_ms, minted)?;
    let booked = AccountingState {
        total_protocol_minted,
        ext: AccountingExt {
            bucket: level,
            bucket_ts_ms,
        },
        ..AccountingState::with_core(acc, &acc.core().record_debt_take(filled))
    };
    if !ended {
        return Ok(booked);
    }
    Ok(AccountingState {
        debt_live: false,
        last_debt_end_ms: now_ms,
        ..booked
    })
}

/// The accounting's booking of a debt close (v0.2.4 `close_debt_auction`):
/// `record_debt_close(released)`, the auction ended at `now_ms` (ADR-039).
///
/// # Errors
/// `Math` if `released` exceeds the reservation.
pub fn book_debt_close(
    acc: &AccountingState,
    released: u128,
    now_ms: u64,
) -> Result<AccountingState, EngineError> {
    if released > acc.debt_on_auction {
        return Err(EngineError::Math);
    }
    Ok(AccountingState {
        debt_live: false,
        last_debt_end_ms: now_ms,
        ..AccountingState::with_core(acc, &acc.core().record_debt_close(released))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{
        ConfigState, OracleReadingRec, SchedulePointRec,
        fixtures::{actor, config, id},
    };
    use auction_engine_params::args::DEBT_RELIST_DELAY_MS;
    use risk_core::RiskError;

    const RAY: u128 = 1_000_000_000_000_000_000_000_000_000;
    const NOW: u64 = 10_000_000;

    /// v0.2.4 `settle_tests.rs` `debt_accounting`: 1_000 unbacked, 200 of it on auction.
    fn debt_accounting() -> AccountingState {
        AccountingState {
            unbacked_debt: 1_000,
            debt_on_auction: 200,
            ..AccountingState::new()
        }
    }

    /// The fixture config's context with admin price 2 RAY and, if `oracle`, a reference oracle.
    fn ctx(oracle: bool) -> SystemCtx {
        let c = ConfigState {
            protocol_token_ref_price: 2 * RAY,
            protocol_token_oracle: oracle.then(|| actor(30, 31)),
            ..config()
        };
        SystemCtx::from_config(id(40), &c)
    }

    fn reading(price_ray: u128, timestamp_ms: u64) -> Option<RefReading> {
        Some(RefReading::Valid(OracleReadingRec {
            price_raw: price_ray,
            confidence_raw: 0,
            timestamp_ms,
        }))
    }

    /// v0.2.4 `implicit_settle_burns_up_to_the_settleable_debt_and_buffer_balance`.
    #[test]
    fn implicit_settle_matches_v024() {
        let (next, burned) = implicit_settle(&debt_accounting(), 5_000);
        assert_eq!(burned, 800);
        assert_eq!((next.unbacked_debt, next.total_debt_settled), (200, 800));
        assert_eq!(next.debt_on_auction, 200, "the rest is untouched");
        let (_, small) = implicit_settle(&debt_accounting(), 10);
        assert_eq!(small, 10);
        let (same, none) = implicit_settle(&debt_accounting(), 0);
        assert_eq!((same, none), (debt_accounting(), 0));
    }

    #[test]
    fn ref_price_without_oracle_is_the_admin_price() {
        let c = ctx(false);
        assert_eq!(ref_price(&c, None, NOW), 2 * RAY);
        // A reading is ignored when no oracle is configured.
        assert_eq!(ref_price(&c, reading(3 * RAY, NOW), NOW), 2 * RAY);
    }

    #[test]
    fn ref_price_clamps_to_twenty_percent() {
        let c = ctx(true);
        assert_eq!(ref_price(&c, reading(3 * RAY, NOW), NOW), 24 * RAY / 10);
        assert_eq!(
            ref_price(&c, reading(RAY + RAY / 2, NOW), NOW),
            16 * RAY / 10
        );
        assert_eq!(
            ref_price(&c, reading(21 * RAY / 10, NOW), NOW),
            21 * RAY / 10
        );
    }

    /// ADR-058: the feed age is measured against `now_ms + slack_ms`.
    #[test]
    fn stale_or_undecodable_reference_falls_back() {
        let c = ctx(true);
        let oldest = NOW + c.slack_ms - c.ref_max_age_ms;
        let fresh = 21 * RAY / 10;
        assert_eq!(ref_price(&c, reading(fresh, oldest), NOW), fresh);
        assert_eq!(ref_price(&c, reading(fresh, oldest - 1), NOW), 2 * RAY);
        assert_eq!(ref_price(&c, Some(RefReading::Undecodable), NOW), 2 * RAY);
        // Out of the [admin/2, 2·admin] band, or zero: the admin price.
        assert_eq!(ref_price(&c, reading(5 * RAY, NOW), NOW), 2 * RAY);
        assert_eq!(ref_price(&c, reading(0, NOW), NOW), 2 * RAY);
        // No reply at all (the Proceed refuses this first): the admin price, never a panic.
        assert_eq!(ref_price(&c, None, NOW), 2 * RAY);
    }

    /// v0.2.4 `start_surplus_auction`: implicit settle, the core start rules, then the booking.
    #[test]
    fn start_surplus_settles_then_books_the_lot() {
        let c = ctx(false);
        let acc = AccountingState {
            unbacked_debt: 300,
            total_surplus_lots_out: 7,
            ..AccountingState::new()
        };
        let (next, s, burned) = start_surplus_op(&acc, &c, 1_800, 2 * RAY, NOW, 0).expect("starts");
        assert_eq!(burned, 300, "the debt is settled from the buffer first");
        assert_eq!((next.unbacked_debt, next.total_debt_settled), (0, 300));
        assert_eq!(
            (
                next.surplus_live,
                next.surplus_nonce,
                next.total_surplus_lots_out
            ),
            (true, 1, 507)
        );
        assert_eq!(
            (s.config, s.nonce, s.lot_left, s.start_ms, s.ref_ray),
            (c.config, 0, 500, NOW, 2 * RAY)
        );
        assert_eq!((s.phase, s.close), (SystemPhase::Live, None));
        assert_eq!(SurplusAuctionState::decode(&s.encode()), Some(s));
    }

    #[test]
    fn start_surplus_rejections() {
        let c = ctx(false);
        let acc = AccountingState::new();
        let start = |acc: &AccountingState, ctx: &SystemCtx, buffer, nonce| {
            start_surplus_op(acc, ctx, buffer, 2 * RAY, NOW, nonce).map(|_| ())
        };
        assert_eq!(start(&acc, &c, 1_500, 1), Err(EngineError::NonceMismatch));
        assert_eq!(
            start(&acc, &c, 1_499, 0),
            Err(EngineError::BufferBelowTarget)
        );
        let no_token = SystemCtx {
            protocol_token: None,
            ..c.clone()
        };
        assert_eq!(
            start(&acc, &no_token, 1_500, 0),
            Err(EngineError::TokenNotConfigured)
        );
        let live = AccountingState {
            surplus_live: true,
            ..acc.clone()
        };
        assert_eq!(
            start(&live, &c, 1_500, 0),
            Err(EngineError::SurplusAuctionAlreadyLive)
        );
        let indebted = AccountingState {
            unbacked_debt: 2_000,
            ..acc
        };
        assert_eq!(
            start(&indebted, &c, 1_500, 0),
            Err(EngineError::UnbackedDebtPresent)
        );
    }

    /// A started auction, under the fixture's system parameters with v0.2.4's test decay
    /// `[0, 0, 1_000, 2_500]` (none at elapsed 0).
    fn started() -> (SurplusAuctionState, SystemCtx) {
        let mut c = ctx(false);
        c.system.surplus_decay = vec![
            SchedulePointRec {
                elapsed_ms: 0,
                discount_bps: 0,
            },
            SchedulePointRec {
                elapsed_ms: 1_000,
                discount_bps: 2_500,
            },
        ];
        let (_, s, _) =
            start_surplus_op(&AccountingState::new(), &c, 1_500, 2 * RAY, NOW, 0).expect("starts");
        (s, c)
    }

    /// v0.2.4 `partial_take_dust_and_slippage` numbers (the fixture's premium 500 bps, no decay).
    #[test]
    fn take_surplus_fills_and_prices_at_the_snapshot() {
        let (s, c) = started();
        let take = |s: &SurplusAuctionState, amounts| take_surplus_op(s, &c, amounts, NOW);
        assert_eq!(
            take(&s, (495, u128::MAX)).map(|_| ()),
            Err(EngineError::DustRemainder)
        );
        assert_eq!(take(&s, (250, 1)).map(|_| ()), Err(EngineError::Slippage));
        assert_eq!(
            take(&s, (0, u128::MAX)).map(|_| ()),
            Err(EngineError::ZeroFill)
        );
        let (half, tokens, filled) = take(&s, (250, u128::MAX)).expect("a partial take");
        assert_eq!((tokens, filled), (132, 250));
        assert_eq!((half.lot_left, half.phase), (250, SystemPhase::Live));
        let (done, tokens, filled) = take(&half, (u128::MAX, u128::MAX)).expect("the rest");
        assert_eq!((tokens, filled), (132, 250));
        assert_eq!((done.lot_left, done.phase), (0, SystemPhase::Ended));
        assert_eq!(
            take(&done, (1, u128::MAX)).map(|_| ()),
            Err(EngineError::NotLive)
        );
    }

    #[test]
    fn close_surplus_after_the_ttl_ends() {
        let (s, c) = started();
        let ttl = c.system.system_ttl_ms;
        assert_eq!(
            close_surplus_op(&s, &c, NOW + ttl - 1),
            Err(EngineError::DelayNotElapsed)
        );
        let closed = close_surplus_op(&s, &c, NOW + ttl).expect("closes");
        assert_eq!((closed.lot_left, closed.phase), (0, SystemPhase::Ended));
        assert_eq!(
            close_surplus_op(&closed, &c, NOW + ttl),
            Err(EngineError::NotLive)
        );
    }

    /// The fixture context with v0.2.4's test growth `[0, 0, 1_000, 3_000]`.
    fn debt_ctx() -> SystemCtx {
        let mut c = ctx(false);
        c.system.debt_growth = vec![
            SchedulePointRec {
                elapsed_ms: 0,
                discount_bps: 0,
            },
            SchedulePointRec {
                elapsed_ms: 1_000,
                discount_bps: 3_000,
            },
        ];
        c
    }

    fn indebted() -> AccountingState {
        AccountingState {
            unbacked_debt: 2_000,
            ..AccountingState::new()
        }
    }

    /// v0.2.4 `start_debt_auction`: implicit settle, the core start rules, then the reservation.
    #[test]
    fn start_debt_settles_then_reserves_the_lot() {
        let c = debt_ctx();
        let (next, d, burned) =
            start_debt_op(&indebted(), &c, 1_400, 2 * RAY, NOW, 0).expect("starts");
        assert_eq!(burned, 1_400, "the buffer settles what it can first");
        assert_eq!((next.unbacked_debt, next.total_debt_settled), (600, 1_400));
        assert_eq!(
            (next.debt_on_auction, next.debt_live, next.debt_nonce),
            (500, true, 1)
        );
        assert_eq!(
            (d.config, d.nonce, d.lot_left, d.start_amount, d.start_ms),
            (c.config, 0, 500, 250, NOW)
        );
        assert_eq!(d.phase, SystemPhase::Live);
    }

    #[test]
    fn start_debt_rejections() {
        let c = debt_ctx();
        let start = |acc: &AccountingState, ctx: &SystemCtx, buffer, reference, now, nonce| {
            start_debt_op(acc, ctx, buffer, reference, now, nonce).map(|_| ())
        };
        let acc = indebted();
        assert_eq!(
            start(&acc, &c, 0, 2 * RAY, NOW, 1),
            Err(EngineError::NonceMismatch)
        );
        assert_eq!(
            start(&acc, &c, 1_501, 2 * RAY, NOW, 0),
            Err(EngineError::InsufficientBadDebt)
        );
        assert_eq!(
            start(&acc, &c, 0, 2 * RAY / 100, NOW, 0),
            Err(EngineError::MintCapConfig)
        );
        let no_token = SystemCtx {
            protocol_token: None,
            ..c.clone()
        };
        assert_eq!(
            start(&acc, &no_token, 0, 2 * RAY, NOW, 0),
            Err(EngineError::TokenNotConfigured)
        );
        let live = AccountingState {
            debt_live: true,
            ..acc.clone()
        };
        assert_eq!(
            start(&live, &c, 0, 2 * RAY, NOW, 0),
            Err(EngineError::DebtAuctionAlreadyLive)
        );
    }

    /// ADR-039 at the claimed time: `last_end + 600_000 − 1` is refused, `+ 600_000` starts; the
    /// sum saturates; no delay before the first auction ever ended.
    #[test]
    fn debt_relist_delay_boundary() {
        let ended = AccountingState {
            last_debt_end_ms: NOW,
            ..indebted()
        };
        let delay = DEBT_RELIST_DELAY_MS;
        assert_eq!(
            debt_precheck(&ended, 0, NOW + delay - 1, delay),
            Err(EngineError::DelayNotElapsed)
        );
        assert_eq!(debt_precheck(&ended, 0, NOW + delay, delay), Ok(()));
        assert_eq!(debt_precheck(&indebted(), 0, 0, delay), Ok(()));
        let saturated = AccountingState {
            last_debt_end_ms: u64::MAX - 1,
            ..indebted()
        };
        assert_eq!(
            debt_precheck(&saturated, 0, u64::MAX - 1, delay),
            Err(EngineError::DelayNotElapsed)
        );
    }

    fn started_debt() -> (DebtAuctionState, SystemCtx) {
        let c = debt_ctx();
        let (_, d, _) = start_debt_op(&indebted(), &c, 0, 2 * RAY, NOW, 0).expect("starts");
        (d, c)
    }

    /// v0.2.4 `take_debt_guards` and `multi_take` numbers.
    #[test]
    fn take_debt_mints_pro_rata_and_guards() {
        let (d, c) = started_debt();
        let take = |d: &DebtAuctionState, amounts, now| take_debt_op(d, &c, amounts, now);
        assert_eq!(
            take(&d, (500, 251), NOW).map(|_| ()),
            Err(EngineError::Slippage)
        );
        assert_eq!(
            take(&d, (495, 0), NOW).map(|_| ()),
            Err(EngineError::DustRemainder)
        );
        assert_eq!(
            take(&d, (0, 0), NOW).map(|_| ()),
            Err(EngineError::ZeroFill)
        );
        let (part, minted, filled) = take(&d, (300, 150), NOW).expect("a partial take");
        assert_eq!((minted, filled), (150, 300));
        assert_eq!((part.lot_left, part.phase), (200, SystemPhase::Live));
        // t = 1_000: offered floor(250 x 1.3) = 325; floor(325 x 200 / 500) = 130.
        let (done, minted, filled) = take(&part, (u128::MAX, 0), NOW + 1_000).expect("the rest");
        assert_eq!((minted, filled), (130, 200));
        assert_eq!((done.lot_left, done.phase), (0, SystemPhase::Ended));
        assert_eq!(
            take(&done, (1, 0), NOW).map(|_| ()),
            Err(EngineError::NotLive)
        );
    }

    #[test]
    fn close_debt_after_the_ttl_releases_the_rest() {
        let (d, c) = started_debt();
        let ttl = c.system.system_ttl_ms;
        assert_eq!(
            close_debt_op(&d, &c, NOW + ttl - 1),
            Err(EngineError::DelayNotElapsed)
        );
        let (closed, released) = close_debt_op(&d, &c, NOW + ttl).expect("closes");
        assert_eq!(released, 500);
        assert_eq!((closed.lot_left, closed.phase), (0, SystemPhase::Ended));
        assert_eq!(
            close_debt_op(&closed, &c, NOW + ttl),
            Err(EngineError::NotLive)
        );
    }

    const OFF: MintBucketArgs = MintBucketArgs {
        cap: 0,
        period_ms: 0,
    };

    fn bucketed() -> (AccountingState, MintBucketArgs) {
        let (acc, _, _) = start_debt_op(&indebted(), &debt_ctx(), 0, 2 * RAY, NOW, 0).expect("ok");
        let args = MintBucketArgs {
            cap: 4_000,
            period_ms: 3_600_000,
        };
        (acc, args)
    }

    #[test]
    fn book_debt_take_spends_the_bucket() {
        let (acc, args) = bucketed();
        let next = book_debt_take(&acc, (300, 2_250), false, NOW, args).expect("books");
        assert_eq!(
            next.ext,
            AccountingExt {
                bucket: 1_750,
                bucket_ts_ms: NOW
            }
        );
        assert_eq!(next.total_protocol_minted, 2_250);
    }

    #[test]
    fn book_debt_take_refuses_beyond_the_bucket() {
        let (acc, args) = bucketed();
        assert_eq!(
            book_debt_take(&acc, (300, 4_001), false, NOW, args),
            Err(Refusal::from(RiskError::EpochMintCapReached))
        );
    }

    #[test]
    fn book_debt_take_with_the_bucket_off_keeps_the_ext() {
        let (acc, _) = bucketed();
        let kept = AccountingExt {
            bucket: 7,
            bucket_ts_ms: 9,
        };
        let acc = AccountingState { ext: kept, ..acc };
        let next = book_debt_take(&acc, (300, 4_001), false, NOW, OFF).expect("books");
        assert_eq!(next.ext, kept);
    }

    /// ADR-024 pairing at the accounting: a take burns and releases exactly the filled amount; the
    /// reservation can only release what it reserved.
    #[test]
    fn debt_bookings_pair_with_the_reservation() {
        let (acc, _, _) = start_debt_op(&indebted(), &debt_ctx(), 0, 2 * RAY, NOW, 0).expect("ok");
        let part = book_debt_take(&acc, (300, 150), false, NOW, OFF).expect("books");
        assert_eq!(
            (
                part.unbacked_debt,
                part.debt_on_auction,
                part.total_debt_auctioned
            ),
            (1_700, 200, 300)
        );
        assert_eq!((part.total_protocol_minted, part.debt_live), (150, true));
        let done = book_debt_take(&part, (200, 130), true, NOW + 5, OFF).expect("books");
        assert_eq!((done.debt_on_auction, done.debt_live), (0, false));
        assert_eq!(
            (done.last_debt_end_ms, done.total_protocol_minted),
            (NOW + 5, 280)
        );
        assert_eq!(
            book_debt_take(&part, (201, 0), true, NOW, OFF),
            Err(Refusal::from(EngineError::Math))
        );
        let closed = book_debt_close(&part, 200, NOW + 9).expect("books");
        assert_eq!(
            (
                closed.unbacked_debt,
                closed.debt_on_auction,
                closed.debt_live
            ),
            (1_700, 0, false)
        );
        assert_eq!(closed.last_debt_end_ms, NOW + 9);
        assert_eq!(book_debt_close(&part, 201, NOW), Err(EngineError::Math));
    }
}
