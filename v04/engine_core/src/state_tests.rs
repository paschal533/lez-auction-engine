//! The state layout tests of [`super`]: encodings, tags, round trips and core views.

use super::{fixtures::*, *};

#[test]
fn every_state_encodes_non_empty() {
    let encodings = [
        config().encode(),
        coll().encode(),
        AccountingState::new().encode(),
        liqrec().encode(),
        auction(AuctionPhase::AwaitingSeize).encode(),
    ];
    for bytes in &encodings {
        assert!(bytes.len() > 8, "tag plus fields");
    }
    let tags = [
        TAG_CONFIG,
        TAG_COLL,
        TAG_ACCOUNTING,
        TAG_LIQREC,
        TAG_AUCTION,
    ];
    for (bytes, tag) in encodings.iter().zip(tags) {
        assert_eq!(bytes.get(..8), Some(&tag[..]), "tag is the 8-byte prefix");
    }
}

#[test]
fn every_state_round_trips_and_rejects_foreign_tags() {
    let (c, k, a, l, u) = (
        config(),
        coll(),
        AccountingState::new(),
        liqrec(),
        auction(AuctionPhase::Auctioning),
    );
    assert_eq!(ConfigState::decode(&c.encode()), Some(c.clone()));
    assert_eq!(CollateralState::decode(&k.encode()), Some(k.clone()));
    assert_eq!(AccountingState::decode(&a.encode()), Some(a.clone()));
    assert_eq!(LiquidationRecordState::decode(&l.encode()), Some(l.clone()));
    assert_eq!(AuctionState::decode(&u.encode()), Some(u.clone()));
    // A correctly sized buffer with the wrong tag is rejected by the tag check, not by length.
    let wrong = LiquidationRecordState {
        tag: TAG_AUCTION,
        ..l
    };
    assert_eq!(LiquidationRecordState::decode(&wrong.encode()), None);
    let wrong = ConfigState {
        tag: TAG_COLL,
        ..c.clone()
    };
    assert_eq!(ConfigState::decode(&wrong.encode()), None);
    // Cross-kind and empty decoding fail.
    assert_eq!(ConfigState::decode(&k.encode()), None);
    assert_eq!(AuctionState::decode(&c.encode()), None);
    assert_eq!(ConfigState::decode(&[]), None);
}

#[test]
fn pause_clock_round_trips() {
    let k = coll();
    let clock = k.pause_clock();
    assert_eq!(clock.paused_since_ms, Some(5));
    assert_eq!(clock.paused_total_ms, 6);
    assert_eq!(clock.last_seen_oracle_ts, Some(7));
    let moved = k.with_pause_clock(PauseClock {
        paused_since_ms: None,
        paused_total_ms: 60,
        last_seen_oracle_ts: Some(70),
    });
    assert_eq!(moved.paused_since_ms, None);
    assert_eq!(moved.paused_total_ms, 60);
    assert_eq!(moved.last_seen_oracle_ts, Some(70));
    assert_eq!(moved.penalty_bps, k.penalty_bps, "other fields untouched");
    assert_eq!(k.with_pause_clock(clock), k);
}

#[test]
fn system_params_rec_converts_and_validates() {
    let rec = sys();
    let core = rec.to_core().expect("valid");
    assert_eq!(core.debt_lot, 500);
    assert_eq!(SystemParamsRec::from_core(&core), rec);
    let bad = SystemParamsRec {
        surplus_lot: 0,
        ..rec.clone()
    };
    assert_eq!(bad.to_core(), Err(EngineError::InvalidConfig));
    let empty = SystemParamsRec {
        debt_growth: vec![],
        ..rec
    };
    assert!(empty.to_core().is_err());
}

#[test]
fn core_views_round_trip() {
    let a = AccountingState::new();
    assert_eq!(AccountingState::with_core(&a, &a.core()), a);
    let k = coll();
    assert_eq!(k.collateral_params().expect("valid").penalty_bps, 1_000);
    assert!(k.feed_params().is_ok());
    let bad = CollateralState {
        oracle_scale: 2,
        ..k
    };
    assert_eq!(bad.feed_params(), Err(EngineError::InvalidConfig));
}

#[test]
fn auction_core_view_follows_the_phase() {
    let live = auction(AuctionPhase::Auctioning);
    let core = live.to_core().expect("auctioning has a core view");
    assert_eq!(core.status, Status::Auctioning);
    assert_eq!(AuctionState::from_core(&live, &core), live);
    let settled = Auction {
        status: Status::Settled,
        ..core
    };
    let after = AuctionState::from_core(&live, &settled);
    assert_eq!(after.phase, AuctionPhase::Settled);
    assert_eq!(after.host, live.host, "identity fields are kept");
    assert_eq!(
        auction(AuctionPhase::AwaitingSeize).to_core(),
        Err(EngineError::NotAuctioning)
    );
}

/// Ruling R13-2/R13-4: the clock fields are appended after every field that existed then, so the
/// layout before them is unchanged; only the host kind follows them
/// (`the_host_kind_is_appended_last`).
#[test]
fn the_clock_fields_are_appended_last() {
    let g = 0x0102_0304_0506_0708_u64;
    let c = ConfigState {
        clock_granularity_ms: g,
        pending_clock: Some(9),
        ..config()
    };
    let mut tail = g.to_le_bytes().to_vec();
    tail.push(1);
    tail.extend(9_u64.to_le_bytes());
    tail.push(0);
    assert!(c.encode().ends_with(&tail));
    let ctx = ObserveCtx {
        clock_granularity_ms: g,
        ..coll().ctx
    };
    let bytes = borsh::to_vec(&ctx).expect("encodes");
    let mut tail = g.to_le_bytes().to_vec();
    tail.push(0);
    assert!(bytes.ends_with(&tail));
}

/// Plan 16 step 5: the host kind is appended after every existing field of the config and of
/// the observe context, one byte, so the layout before it is unchanged.
#[test]
fn the_host_kind_is_appended_last() {
    use crate::host::HostKind;
    let g = 0x0102_0304_0506_0708_u64;
    for (host_kind, byte) in [(HostKind::Mock, 0_u8), (HostKind::UpstreamStablecoin, 1)] {
        let c = ConfigState {
            pending_clock: Some(9),
            host_kind,
            ..config()
        };
        let mut tail = vec![1];
        tail.extend(9_u64.to_le_bytes());
        tail.push(byte);
        assert!(c.encode().ends_with(&tail), "{host_kind:?}");
        assert_eq!(ConfigState::decode(&c.encode()), Some(c));
        let ctx = ObserveCtx {
            clock_granularity_ms: g,
            host_kind,
            ..coll().ctx
        };
        let bytes = borsh::to_vec(&ctx).expect("encodes");
        let mut tail = g.to_le_bytes().to_vec();
        tail.push(byte);
        assert!(bytes.ends_with(&tail), "{host_kind:?}");
    }
    assert_eq!(config().host_kind, HostKind::Mock);
    assert_eq!(coll().ctx.host_kind, HostKind::Mock);
}
