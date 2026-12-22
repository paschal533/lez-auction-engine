//! Field-position pins of [`super::EngineMsg`] that do not fit `msg_tests.rs`: the recipient
//! fields (Plan 16, T5: the account that pays and the account that is paid are separate fields)
//! and the queueing claim of `SetEngineParams` / `SetSlack`. A child module of `msg`.

use super::*;
use crate::{host::HostKind, state::fixtures::id};
use auction_engine_params::args::EngineParamsArgs;

/// `index`, then each of `ids` as its 32 bytes: the head of a message whose first fields are
/// account ids.
fn head(index: u8, ids: &[u8]) -> Vec<u8> {
    let mut bytes = vec![index];
    for byte in ids {
        bytes.extend_from_slice(&[*byte; 32]);
    }
    bytes
}

fn system_ctx() -> Box<SystemCtx> {
    Box::new(SystemCtx::from_config(
        id(1),
        &crate::state::fixtures::config(),
    ))
}

/// `Bid` carries `collateral_to` directly after `bidder`; the fields after it keep their order.
#[test]
fn bid_carries_collateral_to_after_the_bidder() {
    let msg = EngineMsg::Bid {
        bidder: id(9),
        collateral_to: id(8),
        config: id(1),
        collateral_def: id(2),
        position: id(3),
        nonce: 4,
        max_debt_in: 5,
        min_collateral_out: 6,
        now_ms: 7,
    };
    let mut expected = head(3, &[9, 8, 1, 2, 3]);
    expected.extend_from_slice(&4_u64.to_le_bytes());
    expected.extend_from_slice(&5_u128.to_le_bytes());
    expected.extend_from_slice(&6_u128.to_le_bytes());
    expected.extend_from_slice(&7_u64.to_le_bytes());
    assert_eq!(borsh::to_vec(&msg).expect("encodes"), expected);
    assert_eq!(EngineMsg::try_from_slice(&expected).expect("decodes"), msg);
}

/// `BidCtx` hands `collateral_to` on, directly after `bidder`.
#[test]
fn bid_ctx_carries_collateral_to_after_the_bidder() {
    let msg = EngineMsg::BidCtx {
        bidder: id(3),
        collateral_to: id(8),
        position: id(4),
        nonce: 5,
        max_debt_in: 6,
        min_collateral_out: 7,
        price_ray: 8,
        now_ms: 9,
        paused_total_ms: 10,
        min_bid: 11,
        chost: 12,
        paused_since_ms: None,
        fallback: false,
    };
    let bytes = borsh::to_vec(&msg).expect("encodes");
    assert!(bytes.starts_with(&head(13, &[3, 8, 4])), "{msg:?}");
    assert_eq!(EngineMsg::try_from_slice(&bytes).expect("decodes"), msg);
}

/// `ClaimLeftover` carries the recipient `to` as its last field.
#[test]
fn claim_leftover_carries_to_last() {
    let msg = EngineMsg::ClaimLeftover {
        config: id(1),
        position: id(2),
        nonce: 3,
        to: id(8),
    };
    let mut expected = head(4, &[1, 2]);
    expected.extend_from_slice(&3_u64.to_le_bytes());
    expected.extend_from_slice(&[8; 32]);
    assert_eq!(borsh::to_vec(&msg).expect("encodes"), expected);
    assert_eq!(EngineMsg::try_from_slice(&expected).expect("decodes"), msg);
}

/// `TakeSurplus` and `SurplusTake` carry `coin_to` directly after `taker`.
#[test]
fn surplus_takes_carry_coin_to_after_the_taker() {
    let root = EngineMsg::TakeSurplus {
        taker: id(4),
        coin_to: id(8),
        config: id(1),
        nonce: 2,
        amount_coin: 5,
        max_protocol_in: 6,
        now_ms: 3,
    };
    let mut expected = head(27, &[4, 8, 1]);
    expected.extend_from_slice(&2_u64.to_le_bytes());
    expected.extend_from_slice(&5_u128.to_le_bytes());
    expected.extend_from_slice(&6_u128.to_le_bytes());
    expected.extend_from_slice(&3_u64.to_le_bytes());
    assert_eq!(borsh::to_vec(&root).expect("encodes"), expected);
    assert_eq!(EngineMsg::try_from_slice(&expected).expect("decodes"), root);

    let internal = EngineMsg::SurplusTake {
        taker: id(4),
        coin_to: id(8),
        amount_coin: 5,
        max_protocol_in: 6,
        now_ms: 3,
        ctx: system_ctx(),
    };
    let mut expected = head(30, &[4, 8]);
    expected.extend_from_slice(&5_u128.to_le_bytes());
    expected.extend_from_slice(&6_u128.to_le_bytes());
    expected.extend_from_slice(&3_u64.to_le_bytes());
    let bytes = borsh::to_vec(&internal).expect("encodes");
    assert!(bytes.starts_with(&expected), "{internal:?}");
    assert_eq!(
        EngineMsg::try_from_slice(&bytes).expect("decodes"),
        internal
    );
}

/// `TakeDebt` and `DebtTake` carry `protocol_to` directly after `taker`.
#[test]
fn debt_takes_carry_protocol_to_after_the_taker() {
    let root = EngineMsg::TakeDebt {
        taker: id(4),
        protocol_to: id(8),
        config: id(1),
        nonce: 2,
        amount_coin: 5,
        min_protocol_out: 6,
        now_ms: 3,
    };
    let mut expected = head(35, &[4, 8, 1]);
    expected.extend_from_slice(&2_u64.to_le_bytes());
    expected.extend_from_slice(&5_u128.to_le_bytes());
    expected.extend_from_slice(&6_u128.to_le_bytes());
    expected.extend_from_slice(&3_u64.to_le_bytes());
    assert_eq!(borsh::to_vec(&root).expect("encodes"), expected);
    assert_eq!(EngineMsg::try_from_slice(&expected).expect("decodes"), root);

    let internal = EngineMsg::DebtTake {
        taker: id(4),
        protocol_to: id(8),
        amount_coin: 5,
        min_protocol_out: 6,
        now_ms: 3,
        ctx: system_ctx(),
    };
    let mut expected = head(38, &[4, 8]);
    expected.extend_from_slice(&5_u128.to_le_bytes());
    expected.extend_from_slice(&6_u128.to_le_bytes());
    expected.extend_from_slice(&3_u64.to_le_bytes());
    let bytes = borsh::to_vec(&internal).expect("encodes");
    assert!(bytes.starts_with(&expected), "{internal:?}");
    assert_eq!(
        EngineMsg::try_from_slice(&bytes).expect("decodes"),
        internal
    );
}

/// `SetEngineParams` and `SetSlack` carry the queueing claim `now_ms` as their last field, so the
/// fields before it keep their layout (`SetSlack`'s granularity is then last but one).
#[test]
fn set_engine_params_and_set_slack_carry_now_ms_last() {
    let now_ms = 0x0102_0304_0506_0708_u64;
    let g = 0x1112_1314_1516_1718_u64;
    let set = EngineMsg::SetEngineParams {
        salt: 1,
        params: Box::new(EngineParamsArgs::defaults_for_tests()),
        ref_oracle: None,
        ext: Box::new(EngineExtArgs::legacy()),
        now_ms,
    };
    let slack = EngineMsg::SetSlack {
        salt: 1,
        slack_ms: 2,
        clock_granularity_ms: g,
        now_ms,
    };
    let mut slack_tail = g.to_le_bytes().to_vec();
    slack_tail.extend_from_slice(&now_ms.to_le_bytes());
    for (msg, index, tail) in [
        (set, 20, now_ms.to_le_bytes().to_vec()),
        (slack, 45, slack_tail),
    ] {
        let bytes = borsh::to_vec(&msg).expect("encodes");
        assert_eq!(bytes.first(), Some(&index), "{msg:?}");
        assert!(bytes.ends_with(&tail), "{msg:?}");
        assert_eq!(EngineMsg::try_from_slice(&bytes).expect("decodes"), msg);
    }
}

/// `Init` carries `host_kind` as its last byte (Plan 16 step 5), after `clock_granularity_ms`, so
/// the fields before it keep their layout; a kind the engine does not know does not decode.
#[test]
fn init_carries_the_host_kind_last() {
    let g = 0x0102_0304_0506_0708_u64;
    for (host_kind, byte) in [(HostKind::Mock, 0_u8), (HostKind::UpstreamStablecoin, 1)] {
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
            host_kind,
        };
        let mut bytes = borsh::to_vec(&init).expect("encodes");
        let mut tail = g.to_le_bytes().to_vec();
        tail.push(byte);
        assert!(bytes.ends_with(&tail), "{host_kind:?}");
        assert_eq!(EngineMsg::try_from_slice(&bytes).expect("decodes"), init);
        if let Some(last) = bytes.last_mut() {
            *last = 2;
        }
        assert!(EngineMsg::try_from_slice(&bytes).is_err(), "kind 2");
    }
}
