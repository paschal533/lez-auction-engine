//! The mint bucket (spec §3.7): a token bucket that caps how much protocol token the debt
//! auctions may mint in a rolling period. The bucket level refills linearly to `cap` over
//! `period_ms`; a take spends what it mints. Pure and integer-only.

use crate::error::RiskError;

/// The two engine parameters that shape the bucket. `cap == 0` switches it off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MintBucketArgs {
    /// The most the bucket holds, in protocol-token units; 0 = no cap.
    pub cap: u128,
    /// The time a drained bucket takes to refill completely, ms.
    pub period_ms: u64,
}

/// The bucket after the time up to `now_ms` is credited: `(level, timestamp)`. The level gains
/// `cap * elapsed / period_ms` (floor), up to `cap`. The timestamp never moves back, so a claim
/// behind it credits nothing and cannot count the same refill twice (Review Focus 1).
///
/// With `cap == 0` the bucket is off and both values come back unchanged.
#[must_use]
pub fn refill(bucket: u128, bucket_ts_ms: u64, args: MintBucketArgs, now_ms: u64) -> (u128, u64) {
    if args.cap == 0 {
        return (bucket, bucket_ts_ms);
    }
    let elapsed = now_ms.saturating_sub(bucket_ts_ms);
    // Below one period, `cap < 2^90` times `elapsed < 2^30` fits a u128, so no `mul_div`.
    let add = if elapsed >= args.period_ms {
        args.cap
    } else {
        args.cap
            .checked_mul(u128::from(elapsed))
            .and_then(|x| x.checked_div(u128::from(args.period_ms)))
            // Unreachable: the product fits (above) and `validate` keeps `period_ms` at least one
            // hour whenever `cap > 0`, so neither step returns `None`; `cap` is the safe ceiling.
            .unwrap_or(args.cap)
    };
    (
        bucket.saturating_add(add).min(args.cap),
        bucket_ts_ms.max(now_ms),
    )
}

/// Spends `minted` from the refilled bucket: the new `(level, timestamp)`.
///
/// # Errors
/// [`RiskError::EpochMintCapReached`] if `minted` exceeds the refilled level. With the bucket
/// off nothing is spent and nothing is refused.
pub fn take(
    bucket: u128,
    bucket_ts_ms: u64,
    args: MintBucketArgs,
    now_ms: u64,
    minted: u128,
) -> Result<(u128, u64), RiskError> {
    if args.cap == 0 {
        return Ok((bucket, bucket_ts_ms));
    }
    let (level, ts) = refill(bucket, bucket_ts_ms, args, now_ms);
    let left = level
        .checked_sub(minted)
        .ok_or(RiskError::EpochMintCapReached)?;
    Ok((left, ts))
}

/// The most a take at `now_ms` may mint: `None` with the bucket off (no limit).
#[must_use]
pub fn room(bucket: u128, bucket_ts_ms: u64, args: MintBucketArgs, now_ms: u64) -> Option<u128> {
    if args.cap == 0 {
        return None;
    }
    Some(refill(bucket, bucket_ts_ms, args, now_ms).0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use auction_core::system::MAX_MINT_HARD_CAP;
    use proptest::prelude::*;

    const A: MintBucketArgs = MintBucketArgs {
        cap: 4_000,
        period_ms: 3_600_000,
    };
    const T: u64 = 1_000_000;

    #[test]
    fn mint_bucket_refills_linearly() {
        assert_eq!(refill(0, T, A, T + 900_000), (1_000, T + 900_000));
        assert_eq!(refill(0, T, A, T + 1_800_000), (2_000, T + 1_800_000));
        assert_eq!(refill(0, T, A, T + 899), (0, T + 899)); // floor
    }

    #[test]
    fn mint_bucket_caps_at_cap() {
        assert_eq!(refill(3_500, T, A, T + 3_600_000).0, 4_000);
        assert_eq!(refill(0, 0, A, u64::MAX).0, 4_000);
        // the largest product the native path meets: cap 1e27, elapsed period - 1; no overflow
        let big = MintBucketArgs {
            cap: MAX_MINT_HARD_CAP,
            period_ms: 604_800_000,
        };
        let want = MAX_MINT_HARD_CAP
            .checked_mul(604_799_999)
            .and_then(|x| x.checked_div(604_800_000))
            .expect("fits");
        assert_eq!(refill(0, 0, big, 604_799_999).0, want);
        assert!(want < MAX_MINT_HARD_CAP);
    }

    #[test]
    fn bucket_take_refuses_beyond_the_level() {
        assert_eq!(
            take(4_000, T, A, T, 4_001),
            Err(RiskError::EpochMintCapReached)
        );
        assert_eq!(take(4_000, T, A, T, 4_000), Ok((0, T)));
    }

    #[test]
    fn bucket_off_changes_nothing() {
        let off = MintBucketArgs {
            cap: 0,
            period_ms: 0,
        };
        assert_eq!(take(7, 9, off, T, u128::MAX), Ok((7, 9)));
        assert_eq!(room(7, 9, off, T), None);
    }

    #[test]
    fn bucket_ignores_a_claim_behind_its_timestamp() {
        // Review Focus 1
        assert_eq!(refill(1_000, 2_000_000, A, 1_999_000), (1_000, 2_000_000));
    }

    proptest! {
        #[test]
        fn bucket_minting_within_any_period_at_most_twice_cap_prop(
            bucket in any::<u128>(),
            ts in any::<u64>(),
            cap in 1..=u64::MAX,
            period in 3_600_000u64..=604_800_000,
            w in 0u64..=(u64::MAX / 2),
            offsets in proptest::array::uniform3(0u64..=604_800_000),
            wanted in proptest::array::uniform3(any::<u128>()),
        ) {
            let args = MintBucketArgs { cap: u128::from(cap), period_ms: period };
            let (mut level, mut stamp) = (bucket, ts);
            let mut total: u128 = 0;
            for (offset, want) in offsets.into_iter().zip(wanted) {
                let now = w.saturating_add(offset.min(period));
                let taken = room(level, stamp, args, now).unwrap_or(0).min(want);
                let (l, s) = take(level, stamp, args, now, taken).expect("within the room");
                (level, stamp) = (l, s);
                total = total.saturating_add(taken);
            }
            prop_assert!(total <= args.cap.saturating_mul(2));
        }
    }
}
