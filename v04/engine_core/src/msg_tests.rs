//! The wire-format pins of [`super::EngineMsg`] and its companions: every variant index is
//! part of the wire format (appended only), pinned one by one. A child module of `msg`.

use super::*;
use crate::{host::HostKind, state::fixtures::id};
use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};

#[test]
fn root_variant_indices_are_fixed() {
    let params = Box::new(EngineParamsArgs::defaults_for_tests());
    let roots = [
        EngineMsg::Init {
            salt: 1,
            params,
            host: Actor::new(id(1), id(2)),
            token: id(3),
            stable_def: id(4),
            oracle: Actor::new(id(5), id(6)),
            clock: Actor::new(id(7), id(8)),
            slack_ms: 9,
            ref_oracle: Some(Actor::new(id(10), id(11))),
            protocol_genesis: Some(ProtocolGenesis {
                to: id(12),
                supply: 13,
            }),
            ext: Box::new(EngineExtArgs::legacy()),
            clock_granularity_ms: 1,
            host_kind: HostKind::Mock,
        },
        EngineMsg::SetCollateral {
            salt: 1,
            collateral_def: id(1),
            args: CollateralArgs::defaults_for_tests(),
            now_ms: 2,
            risk: Box::new(RiskArgs::legacy()),
        },
        EngineMsg::Liquidate {
            config: id(1),
            collateral_def: id(2),
            position: id(3),
            nonce: 5,
            now_ms: 4,
        },
        EngineMsg::Bid {
            bidder: id(9),
            collateral_to: id(9),
            config: id(1),
            collateral_def: id(2),
            position: id(3),
            nonce: 4,
            max_debt_in: 5,
            min_collateral_out: 6,
            now_ms: 7,
        },
        EngineMsg::ClaimLeftover {
            config: id(1),
            position: id(2),
            nonce: 3,
            to: id(4),
        },
    ];
    assert_indices(&roots, 0);
}

/// Every message's first byte is its variant index, counted from `first`.
fn assert_indices<T: BorshSerialize + core::fmt::Debug>(messages: &[T], first: usize) {
    for (index, message) in (first..).zip(messages) {
        let bytes = borsh::to_vec(message).expect("encodes");
        assert_eq!(
            usize::from(*bytes.first().expect("non-empty")),
            index,
            "{message:?}"
        );
    }
}

/// The variants 5..=25 are wire format too (appended only): pinned one by one.
#[test]
fn internal_variant_indices_are_fixed() {
    use crate::state::fixtures::{actor, coll};
    let (position, nonce) = (id(1), 2);
    let internals = [
        EngineMsg::Seized {
            position,
            owner: id(2),
            collateral: 3,
            normalized_debt: 4,
            nominal_debt: 5,
        },
        EngineMsg::LiqCtx {
            position,
            nonce,
            keeper: id(3),
            now_ms: 4,
            price_ray: 5,
            collateral: Box::new(coll()),
            min_cr_ray: 6,
            host_seen: None,
        },
        EngineMsg::Bump { position, nonce },
        EngineMsg::Open {
            position,
            nonce,
            keeper: id(3),
            host: actor(4, 5),
            token: id(6),
            stable_def: id(7),
            now_ms: 8,
            price_ray: 9,
            collateral: Box::new(coll()),
            global_cap: 10,
            global_reserved: 11,
            min_cr_ray: 12,
        },
        EngineMsg::Reserve {
            position,
            nonce,
            amount: 3,
        },
        EngineMsg::Release {
            position,
            nonce,
            amount: 3,
            shortfall: 4,
        },
        EngineMsg::Settled {
            config: id(3),
            position,
            nonce,
            debt_raised: 4,
            penalty_raised: 5,
            shortfall: 6,
            release: 7,
            leftover: 8,
        },
        EngineMsg::Finish,
        EngineMsg::BidCtx {
            bidder: id(3),
            collateral_to: id(3),
            position,
            nonce,
            max_debt_in: 4,
            min_collateral_out: 5,
            price_ray: 6,
            now_ms: 7,
            paused_total_ms: 8,
            min_bid: 9,
            chost: 10,
            paused_since_ms: None,
            fallback: false,
        },
        EngineMsg::Proceed,
        EngineMsg::Configure {
            collateral_def: id(3),
            args: CollateralArgs::defaults_for_tests(),
            ctx: ObserveCtx {
                host: actor(4, 5),
                oracle: actor(6, 7),
                clock: actor(8, 9),
                slack_ms: 10,
                clock_granularity_ms: 1,
                host_kind: HostKind::Mock,
            },
            risk: Box::new(RiskArgs::legacy()),
            now_ms: 11,
            loosen_delay_ms: 12,
        },
        EngineMsg::Probe {
            kind: ProbeKind::Config,
        },
        EngineMsg::InitReads,
        EngineMsg::Observe { now_ms: 3 },
        EngineMsg::SettleEmpty {
            config: id(3),
            position,
            nonce,
        },
        EngineMsg::SetEngineParams {
            salt: 1,
            params: Box::new(EngineParamsArgs::defaults_for_tests()),
            ref_oracle: Some(actor(4, 5)),
            ext: Box::new(EngineExtArgs::legacy()),
            now_ms: 6,
        },
        EngineMsg::ObserveFeed {
            config: id(3),
            collateral_def: id(4),
            now_ms: 5,
        },
        EngineMsg::AssertCapAtMost { global_cap: 3 },
        EngineMsg::AssertSystemIdle,
        EngineMsg::SettleDebt {
            config: id(3),
            amount: 4,
        },
        EngineMsg::System {
            op: SystemOp::CheckSolvency,
            now_ms: 5,
            ctx: Box::new(SystemCtx::from_config(
                id(3),
                &crate::state::fixtures::config(),
            )),
        },
    ];
    assert_eq!(internals.len(), 21, "variants 5..=25");
    assert_indices(&internals, usize::from(SEIZED_INDEX));
}

/// The surplus auction's variants 26..=33 (Plan 6 Task 4), pinned one by one.
#[test]
fn surplus_variant_indices_are_fixed() {
    let (config, nonce, now_ms) = (id(1), 2, 3);
    let ctx = || {
        Box::new(SystemCtx::from_config(
            config,
            &crate::state::fixtures::config(),
        ))
    };
    let surplus = [
        EngineMsg::StartSurplus {
            config,
            nonce,
            now_ms,
        },
        EngineMsg::TakeSurplus {
            taker: id(4),
            coin_to: id(4),
            config,
            nonce,
            amount_coin: 5,
            max_protocol_in: 6,
            now_ms,
        },
        EngineMsg::CloseSurplus {
            config,
            nonce,
            now_ms,
        },
        EngineMsg::SurplusOpen {
            config,
            nonce,
            lot: 4,
            start_ms: 5,
            ref_ray: 6,
        },
        EngineMsg::SurplusTake {
            taker: id(4),
            coin_to: id(4),
            amount_coin: 5,
            max_protocol_in: 6,
            now_ms,
            ctx: ctx(),
        },
        EngineMsg::SurplusClose { now_ms, ctx: ctx() },
        EngineMsg::SurplusTaken {
            config,
            nonce,
            protocol_burned: 4,
            ended: true,
            now_ms,
        },
        EngineMsg::SurplusReturned {
            config,
            nonce,
            amount: 4,
            now_ms,
        },
    ];
    assert_indices(&surplus, 26);
}

#[test]
fn probe_kind_indices_are_fixed() {
    assert_indices(
        &[
            ProbeKind::Config,
            ProbeKind::Collateral,
            ProbeKind::Auction,
            ProbeKind::Surplus,
            ProbeKind::Debt,
        ],
        0,
    );
}

/// The debt auction's variants 34..=42 (Plan 6 Task 5), pinned one by one.
#[test]
fn debt_variant_indices_are_fixed() {
    let (config, nonce, now_ms) = (id(1), 2, 3);
    let ctx = || {
        Box::new(SystemCtx::from_config(
            config,
            &crate::state::fixtures::config(),
        ))
    };
    let (taker, amount_coin, min_protocol_out) = (id(4), 5, 6);
    let debt = [
        EngineMsg::StartDebt {
            config,
            nonce,
            now_ms,
        },
        EngineMsg::TakeDebt {
            taker,
            protocol_to: taker,
            config,
            nonce,
            amount_coin,
            min_protocol_out,
            now_ms,
        },
        EngineMsg::CloseDebt {
            config,
            nonce,
            now_ms,
        },
        EngineMsg::DebtOpen {
            config,
            nonce,
            lot: 4,
            start_amount: 5,
            start_ms: 6,
        },
        EngineMsg::DebtTake {
            taker,
            protocol_to: taker,
            amount_coin,
            min_protocol_out,
            now_ms,
            ctx: ctx(),
        },
        EngineMsg::DebtClose { now_ms, ctx: ctx() },
        EngineMsg::DebtTaken {
            config,
            nonce,
            filled: 4,
            minted: 5,
            ended: true,
            now_ms,
            mint_bucket_cap: 6,
            mint_bucket_period_ms: 7,
        },
        EngineMsg::DebtClosed {
            config,
            nonce,
            lot_left: 4,
            now_ms,
        },
        EngineMsg::Mint {
            nonce,
            to: id(4),
            amount: 5,
        },
    ];
    assert_indices(&debt, 34);
}

/// `check_solvency`'s variants 43..=44 (Plan 6 Task 6), pinned one by one.
#[test]
fn solvency_variant_indices_are_fixed() {
    let solvency = [
        EngineMsg::CheckSolvency {
            config: id(1),
            now_ms: 2,
        },
        EngineMsg::Freeze,
    ];
    assert_indices(&solvency, 43);
    assert_eq!(borsh::to_vec(&EngineMsg::Freeze).expect("encodes"), [44]);
}

#[test]
fn system_op_indices_are_fixed() {
    assert_indices(
        &[
            SystemOp::SettleDebt { amount: 1 },
            SystemOp::StartSurplus { nonce: 2 },
            SystemOp::StartDebt { nonce: 3 },
            SystemOp::CheckSolvency,
        ],
        0,
    );
}

/// Ruling R13-3: our `ClockMsg` is `clock_core::Message` byte for byte, every variant.
#[test]
fn clock_msg_matches_clock_core() {
    use clock_core::Message;
    let pairs = [
        (
            ClockMsg::Tick {
                timestamp: 5,
                block_id: 9,
            },
            Message::Tick {
                timestamp: 5,
                block_id: 9,
            },
        ),
        (
            ClockMsg::ReadBlockId { granularity: 50 },
            Message::ReadBlockId { granularity: 50 },
        ),
        (
            ClockMsg::ReadTimestamp {
                granularity: 60_000,
            },
            Message::ReadTimestamp {
                granularity: 60_000,
            },
        ),
    ];
    for (ours, theirs) in pairs {
        assert_eq!(
            borsh::to_vec(&ours).expect("encodes"),
            borsh::to_vec(&theirs).expect("encodes"),
            "{ours:?}"
        );
    }
}

/// Ruling R13-3: our `ClockReply` is `clock_core::Reply` byte for byte, every variant.
#[test]
fn clock_reply_matches_clock_core() {
    use clock_core::Reply;
    let pairs = [
        (ClockReply::BlockId(57), Reply::BlockId(57)),
        (ClockReply::Timestamp(125_000), Reply::Timestamp(125_000)),
    ];
    for (ours, theirs) in pairs {
        let bytes = borsh::to_vec(&theirs).expect("encodes");
        assert_eq!(borsh::to_vec(&ours).expect("encodes"), bytes, "{ours:?}");
        assert_eq!(ClockReply::try_from_slice(&bytes).expect("decodes"), ours);
    }
}

#[test]
fn seized_index_matches_the_host_encoding() {
    let (position, owner) = (id(1), id(2));
    let ours = EngineMsg::Seized {
        position,
        owner,
        collateral: 100,
        normalized_debt: 60,
        nominal_debt: 61,
    };
    let mut host = vec![mock_host_core::SEIZED_INDEX];
    host.extend(
        borsh::to_vec(&mock_host_core::Seized {
            position,
            owner,
            collateral: 100,
            normalized_debt: 60,
            nominal_debt: 61,
        })
        .expect("encodes"),
    );
    assert_eq!(SEIZED_INDEX, mock_host_core::SEIZED_INDEX);
    assert_eq!(borsh::to_vec(&ours).expect("encodes"), host);
    assert_eq!(EngineMsg::try_from_slice(&host).expect("decodes"), ours);
}

/// `SetSlack` (Plan 7 Task 2) is appended after `Freeze`: variant 45.
#[test]
fn set_slack_round_trips_at_index_45() {
    let msg = EngineMsg::SetSlack {
        salt: 7,
        slack_ms: 30_000,
        clock_granularity_ms: 1,
        now_ms: 8,
    };
    let bytes = borsh::to_vec(&msg).expect("encodes");
    assert_eq!(bytes.first(), Some(&45));
    assert_eq!(
        borsh::from_slice::<EngineMsg>(&bytes).expect("decodes"),
        msg
    );
}

/// `SlackUpdate` (Plan 7 fix round 1) is appended after `SetSlack`: variant 46.
#[test]
fn slack_update_round_trips_at_index_46() {
    let msg = EngineMsg::SlackUpdate {
        slack_ms: 30_000,
        clock_granularity_ms: 1,
    };
    let bytes = borsh::to_vec(&msg).expect("encodes");
    assert_eq!(bytes.first(), Some(&46));
    assert_eq!(
        borsh::from_slice::<EngineMsg>(&bytes).expect("decodes"),
        msg
    );
}

/// `SetPauseLevel` (Plan 9 Task 8, ADR-073) is appended after `SlackUpdate`: variant 47.
#[test]
fn set_pause_level_round_trips_at_index_47() {
    let msg = EngineMsg::SetPauseLevel {
        salt: 7,
        collateral_def: id(1),
        level: 2,
        now_ms: 9,
    };
    let bytes = borsh::to_vec(&msg).expect("encodes");
    assert_eq!(bytes.first(), Some(&47));
    assert_eq!(
        borsh::from_slice::<EngineMsg>(&bytes).expect("decodes"),
        msg
    );
}

/// `PauseLevelUpdate` (Plan 9 Task 8) is appended after `SetPauseLevel`: variant 48.
#[test]
fn pause_level_update_round_trips_at_index_48() {
    let msg = EngineMsg::PauseLevelUpdate { level: 3 };
    let bytes = borsh::to_vec(&msg).expect("encodes");
    assert_eq!(bytes, [48, 3]);
    assert_eq!(
        borsh::from_slice::<EngineMsg>(&bytes).expect("decodes"),
        msg
    );
}

#[test]
fn set_collateral_and_bid_ctx_carry_the_appended_fields() {
    let set = EngineMsg::SetCollateral {
        salt: 1,
        collateral_def: id(1),
        args: CollateralArgs::defaults_for_tests(),
        now_ms: 2,
        risk: Box::new(RiskArgs::recommended()),
    };
    let ctx = EngineMsg::BidCtx {
        bidder: id(3),
        collateral_to: id(3),
        position: id(4),
        nonce: 5,
        max_debt_in: 6,
        min_collateral_out: 7,
        price_ray: 8,
        now_ms: 9,
        paused_total_ms: 10,
        min_bid: 11,
        chost: 12,
        paused_since_ms: Some(13),
        fallback: true,
    };
    for (msg, index) in [(set, 1), (ctx, 13)] {
        let bytes = borsh::to_vec(&msg).expect("encodes");
        assert_eq!(bytes.first(), Some(&index), "{msg:?}");
        assert_eq!(EngineMsg::try_from_slice(&bytes).expect("decodes"), msg);
    }
}

#[test]
fn min_cr_ray_is_the_last_field_of_liq_ctx_and_open() {
    use crate::state::fixtures::{actor, coll};
    let min_cr_ray = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10_u128;
    let liq_ctx = EngineMsg::LiqCtx {
        position: id(1),
        nonce: 2,
        keeper: id(3),
        now_ms: 4,
        price_ray: 5,
        collateral: Box::new(coll()),
        min_cr_ray,
        host_seen: None,
    };
    let open = EngineMsg::Open {
        position: id(1),
        nonce: 2,
        keeper: id(3),
        host: actor(4, 5),
        token: id(6),
        stable_def: id(7),
        now_ms: 8,
        price_ray: 9,
        collateral: Box::new(coll()),
        global_cap: 10,
        global_reserved: 11,
        min_cr_ray,
    };
    // `LiqCtx` ends with the ratio and then what the host told beside it (Plan 16 step 5),
    // absent on the mock: one zero byte. `Open` ends with the ratio.
    for (msg, after) in [(liq_ctx, &[0_u8][..]), (open, &[][..])] {
        let bytes = borsh::to_vec(&msg).expect("encodes");
        let tail = [&min_cr_ray.to_le_bytes()[..], after].concat();
        assert!(bytes.ends_with(&tail), "{msg:?}");
        assert_eq!(EngineMsg::try_from_slice(&bytes).expect("decodes"), msg);
    }
}

#[test]
fn init_and_set_engine_params_carry_the_ext() {
    let ext = EngineExtArgs {
        ref_clamp_bps: 1_500,
        ..EngineExtArgs::legacy()
    };
    let init = EngineMsg::Init {
        salt: 1,
        params: Box::new(EngineParamsArgs::defaults_for_tests()),
        host: Actor::new(id(1), id(2)),
        token: id(3),
        stable_def: id(4),
        oracle: Actor::new(id(5), id(6)),
        clock: Actor::new(id(7), id(8)),
        slack_ms: 9,
        ref_oracle: None,
        protocol_genesis: None,
        ext: Box::new(ext),
        clock_granularity_ms: 1,
        host_kind: HostKind::Mock,
    };
    let set = EngineMsg::SetEngineParams {
        salt: 1,
        params: Box::new(EngineParamsArgs::defaults_for_tests()),
        ref_oracle: None,
        ext: Box::new(ext),
        now_ms: 2,
    };
    for (msg, index) in [(init, 0), (set, 20)] {
        let bytes = borsh::to_vec(&msg).expect("encodes");
        assert_eq!(bytes.first(), Some(&index), "{msg:?}");
        assert_eq!(EngineMsg::try_from_slice(&bytes).expect("decodes"), msg);
    }
}

/// `SlackUpdate` carries `clock_granularity_ms` as its last field (ruling R13-2) and `Init` as
/// its last but one, before the appended `host_kind` (`init_carries_the_host_kind_last`), so the
/// fields before it keep their layout.
#[test]
fn the_clock_granularity_is_the_last_field() {
    let g = 0x0102_0304_0506_0708_u64;
    let init = EngineMsg::Init {
        salt: 1,
        params: Box::new(EngineParamsArgs::defaults_for_tests()),
        host: Actor::new(id(1), id(2)),
        token: id(3),
        stable_def: id(4),
        oracle: Actor::new(id(5), id(6)),
        clock: Actor::new(id(7), id(8)),
        slack_ms: 9,
        ref_oracle: None,
        protocol_genesis: None,
        ext: Box::new(EngineExtArgs::legacy()),
        clock_granularity_ms: g,
        host_kind: HostKind::Mock,
    };
    let update = EngineMsg::SlackUpdate {
        slack_ms: 2,
        clock_granularity_ms: g,
    };
    let mut init_tail = g.to_le_bytes().to_vec();
    init_tail.push(0);
    // `SetSlack` carries it last but one, before the appended `now_ms`
    // (`set_engine_params_and_set_slack_carry_now_ms_last`).
    for (msg, index, tail) in [(init, 0, init_tail), (update, 46, g.to_le_bytes().to_vec())] {
        let bytes = borsh::to_vec(&msg).expect("encodes");
        assert_eq!(bytes.first(), Some(&index), "{msg:?}");
        assert!(bytes.ends_with(&tail), "{msg:?}");
        assert_eq!(EngineMsg::try_from_slice(&bytes).expect("decodes"), msg);
    }
}

/// `Release` carries the booked shortfall as its last field, so the fields before it keep their
/// layout.
#[test]
fn release_carries_the_shortfall_last() {
    let shortfall = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10_u128;
    let msg = EngineMsg::Release {
        position: id(1),
        nonce: 7,
        amount: 9,
        shortfall,
    };
    let bytes = borsh::to_vec(&msg).expect("encodes");
    assert_eq!(bytes.first(), Some(&10));
    assert!(bytes.ends_with(&shortfall.to_le_bytes()));
    assert_eq!(EngineMsg::try_from_slice(&bytes).expect("decodes"), msg);
}

/// `DebtTaken` carries the mint-bucket parameters as its last two fields, so the fields before
/// them keep their layout.
#[test]
fn debt_taken_carries_the_bucket_last() {
    let cap = 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10_u128;
    let period = 0x1112_1314_1516_1718_u64;
    let msg = EngineMsg::DebtTaken {
        config: id(1),
        nonce: 7,
        filled: 4,
        minted: 5,
        ended: true,
        now_ms: 3,
        mint_bucket_cap: cap,
        mint_bucket_period_ms: period,
    };
    let bytes = borsh::to_vec(&msg).expect("encodes");
    assert_eq!(bytes.first(), Some(&40));
    let mut tail = cap.to_le_bytes().to_vec();
    tail.extend_from_slice(&period.to_le_bytes());
    assert!(bytes.ends_with(&tail));
    assert_eq!(EngineMsg::try_from_slice(&bytes).expect("decodes"), msg);
}

/// `ApplyPending` (Plan 12, spec §3.8) is appended after `PauseLevelUpdate`: variant 49.
#[test]
fn apply_pending_round_trips_at_index_49() {
    let msg = EngineMsg::ApplyPending {
        config: id(1),
        target: PendingTarget::Collateral,
        now_ms: 0x0102_0304_0506_0708,
    };
    let bytes = borsh::to_vec(&msg).expect("encodes");
    let mut expected = vec![49];
    expected.extend_from_slice(&[1; 32]);
    expected.push(1);
    expected.extend_from_slice(&0x0102_0304_0506_0708_u64.to_le_bytes());
    assert_eq!(bytes, expected);
    assert_eq!(EngineMsg::try_from_slice(&bytes).expect("decodes"), msg);
}

/// `CancelPending` (Plan 12, spec §3.8) is appended after `ApplyPending`: variant 50.
#[test]
fn cancel_pending_round_trips_at_index_50() {
    let msg = EngineMsg::CancelPending {
        salt: 7,
        target: PendingTarget::Config,
    };
    let bytes = borsh::to_vec(&msg).expect("encodes");
    assert_eq!(bytes, [50, 7, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(EngineMsg::try_from_slice(&bytes).expect("decodes"), msg);
}

#[test]
fn pending_target_indices_are_fixed() {
    for (target, index) in [(PendingTarget::Config, 0), (PendingTarget::Collateral, 1)] {
        let bytes = borsh::to_vec(&target).expect("encodes");
        assert_eq!(bytes, [index]);
        assert_eq!(
            borsh::from_slice::<PendingTarget>(&bytes).expect("decodes"),
            target
        );
    }
}

/// `CollateralPending` (Plan 12) is variant 51; its op `Apply` = 0 and `Cancel` = 1.
#[test]
fn collateral_pending_round_trips_at_index_51() {
    let now_ms = 0x0102_0304_0506_0708_u64;
    let global_cap = 0x1112_1314_1516_1718_191a_1b1c_1d1e_1f20_u128;
    let apply = EngineMsg::CollateralPending {
        op: CollateralPendingOp::Apply { now_ms, global_cap },
    };
    let mut expected = vec![51, 0];
    expected.extend_from_slice(&now_ms.to_le_bytes());
    expected.extend_from_slice(&global_cap.to_le_bytes());
    let op = CollateralPendingOp::Cancel;
    for (msg, bytes) in [
        (apply, expected),
        (EngineMsg::CollateralPending { op }, vec![51, 1]),
    ] {
        assert_eq!(borsh::to_vec(&msg).expect("encodes"), bytes, "{msg:?}");
        assert_eq!(EngineMsg::try_from_slice(&bytes).expect("decodes"), msg);
    }
}

/// `Configure` carries `now_ms` and `loosen_delay_ms` last, so earlier fields keep their layout.
#[test]
fn configure_carries_now_and_delay_last() {
    let now_ms = 0x0102_0304_0506_0708_u64;
    let delay = 0x1112_1314_1516_1718_u64;
    let msg = EngineMsg::Configure {
        collateral_def: id(3),
        args: CollateralArgs::defaults_for_tests(),
        ctx: crate::state::fixtures::coll().ctx,
        risk: Box::new(RiskArgs::legacy()),
        now_ms,
        loosen_delay_ms: delay,
    };
    let bytes = borsh::to_vec(&msg).expect("encodes");
    assert_eq!(bytes.first(), Some(&15));
    let mut tail = now_ms.to_le_bytes().to_vec();
    tail.extend_from_slice(&delay.to_le_bytes());
    assert!(bytes.ends_with(&tail));
    assert_eq!(EngineMsg::try_from_slice(&bytes).expect("decodes"), msg);
}

/// `AcceptHostOracle` (ADR-092, decision D2 as ruled) is appended after `CollateralPending`:
/// variant 52, the salt and then the oracle's two ids.
#[test]
fn accept_host_oracle_round_trips_at_index_52() {
    let msg = EngineMsg::AcceptHostOracle {
        salt: 7,
        oracle: Actor::new(id(3), id(4)),
    };
    let bytes = borsh::to_vec(&msg).expect("encodes");
    let mut expected = vec![52, 7, 0, 0, 0, 0, 0, 0, 0];
    expected.extend_from_slice(&[3; 32]);
    expected.extend_from_slice(&[4; 32]);
    assert_eq!(bytes, expected);
    assert_eq!(EngineMsg::try_from_slice(&bytes).expect("decodes"), msg);
}

/// `OracleUpdate` is appended after `AcceptHostOracle`: variant 53, the oracle's two ids.
#[test]
fn oracle_update_round_trips_at_index_53() {
    let msg = EngineMsg::OracleUpdate {
        oracle: Actor::new(id(3), id(4)),
    };
    let bytes = borsh::to_vec(&msg).expect("encodes");
    let mut expected = vec![53];
    expected.extend_from_slice(&[3; 32]);
    expected.extend_from_slice(&[4; 32]);
    assert_eq!(bytes, expected);
    assert_eq!(EngineMsg::try_from_slice(&bytes).expect("decodes"), msg);
}
