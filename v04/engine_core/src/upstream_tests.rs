//! Tests of [`super`] and of [`crate::upstream_math`]: the message bytes, the mirrors' layouts
//! (hand-built bytes, field by field in upstream's order), the price reading and the host view.
//! The arithmetic vectors are upstream's own (`stablecoin_core::math` tests), copied by value.

use auction_core::{
    error::PauseReason,
    price::{FeedParams, OracleScale, validate_feed},
    units::RAY,
};
use risk_core::{EngineExtArgs, REF_SCALE_STANDARD};
use sha2::{Digest as _, Sha256};

use super::*;
use crate::{
    ext::ConfigExt,
    state::{
        ConfigState,
        fixtures::{actor, config, id},
    },
    system::ref_price,
    upstream_math::{
        MAX_COMPOUNDING_WINDOW_MS, compound_rate, confidence_to_ray, inverse_q64_to_ray, project,
        q64_to_ray,
    },
};

const Q64_ONE: u128 = 1 << 64;
const STABLE: u8 = 4;
const COLLATERAL: u8 = 5;
/// The encoded length of the head of the stablecoin's engine state, its index byte included.
const HEAD_LEN: usize = 434;

fn push_id(bytes: &mut Vec<u8>, byte: u8) {
    bytes.extend_from_slice(&[byte; 32]);
}

/// A `StablecoinState::Engine` up to and including its redemption state, in upstream's field
/// order, every field a different value.
fn engine_head_bytes() -> Vec<u8> {
    let mut b = vec![0_u8];
    // ProtocolParameters
    for byte in [1, 2, 3, STABLE, COLLATERAL, 6, 7] {
        push_id(&mut b, byte);
    }
    b.extend_from_slice(&(RAY + 8).to_le_bytes());
    b.extend_from_slice(&(-9_i128).to_le_bytes());
    b.extend_from_slice(&10_i128.to_le_bytes());
    b.extend_from_slice(&(RAY * 3 / 2).to_le_bytes());
    b.extend_from_slice(&11_u64.to_le_bytes());
    b.extend_from_slice(&12_u64.to_le_bytes());
    b.push(1);
    b.extend_from_slice(&13_u128.to_le_bytes());
    b.extend_from_slice(&14_u128.to_le_bytes());
    // StabilityFeeAccumulator
    b.extend_from_slice(&(RAY + 15).to_le_bytes());
    b.extend_from_slice(&16_u64.to_le_bytes());
    b.extend_from_slice(&17_u128.to_le_bytes());
    // RedemptionPriceState
    b.extend_from_slice(&(RAY / 2).to_le_bytes());
    b.extend_from_slice(&(RAY + 18).to_le_bytes());
    b.extend_from_slice(&(-19_i128).to_le_bytes());
    b.extend_from_slice(&20_u64.to_le_bytes());
    b
}

fn head() -> EngineHead {
    EngineHead::decode(&engine_head_bytes()).expect("the head decodes")
}

/// A `PriceReply` in upstream's field order.
fn price_reply_bytes(base: u8, quote: u8, price: u128, confidence: u128) -> Vec<u8> {
    let mut b = Vec::new();
    push_id(&mut b, base);
    push_id(&mut b, quote);
    b.extend_from_slice(&price.to_le_bytes());
    b.extend_from_slice(&77_u64.to_le_bytes());
    push_id(&mut b, 9);
    b.extend_from_slice(&confidence.to_le_bytes());
    b
}

fn quote(base: u8, quote: u8, price: u128, confidence: u128) -> OraclePrice {
    OraclePrice::decode(&price_reply_bytes(base, quote, price, confidence)).expect("decodes")
}

fn read(base: u8, quote_asset: u8, price: u128, confidence: u128) -> OracleReadingRec {
    reading(
        &quote(base, quote_asset, price, confidence),
        id(STABLE),
        id(COLLATERAL),
    )
    .expect("the pair is the config's")
}

#[test]
fn liquidate_position_is_index_22_three_ids_and_two_amounts_129_bytes() {
    let bytes = liquidate_position(id(7), actor(8, 9), 0x0102_0304, u128::MAX - 1);
    let mut expected = vec![22_u8];
    for byte in [7, 8, 9] {
        push_id(&mut expected, byte);
    }
    expected.extend_from_slice(&0x0102_0304_u128.to_le_bytes());
    expected.extend_from_slice(&(u128::MAX - 1).to_le_bytes());
    assert_eq!(bytes, expected);
    assert_eq!(bytes.len(), 129);
}

#[test]
fn the_fixed_messages_are_upstreams_bytes() {
    assert_eq!(FREEZE, [23]);
    assert_eq!(READ_STATE, [24]);
    let digest = Sha256::digest(b"lez_oracle::ReadPrice");
    assert_eq!(digest.get(..8), Some(&READ_PRICE[..]));
}

#[test]
fn the_engine_head_decodes_field_by_field() {
    let bytes = engine_head_bytes();
    assert_eq!(bytes.len(), HEAD_LEN);
    let EngineHead {
        parameters: p,
        fee,
        redemption,
    } = head();
    assert_eq!(
        [
            p.admin_account_id,
            p.freeze_authority_account_id,
            p.token_program_id,
            p.stablecoin_definition_id,
            p.collateral_definition_id,
            p.market_price_oracle_id,
            p.market_price_oracle_program_id,
        ],
        [1, 2, 3, STABLE, COLLATERAL, 6, 7].map(id)
    );
    assert_eq!(p.stability_fee_per_millisecond, RAY + 8);
    assert_eq!(p.controller_proportional_gain, -9);
    assert_eq!(p.controller_integral_gain, 10);
    assert_eq!(p.minimum_collateralization_ratio, RAY * 3 / 2);
    assert_eq!(p.minimum_milliseconds_between_rate_updates, 11);
    assert_eq!(p.maximum_oracle_price_age_milliseconds, 12);
    assert!(p.is_frozen);
    assert_eq!(p.minimum_debt_amount, 13);
    assert_eq!(p.debt_ceiling, 14);
    assert_eq!(fee.accumulated_rate_at_last_accrual, RAY + 15);
    assert_eq!(fee.last_accrued_at, 16);
    assert_eq!(fee.total_normalized_debt, 17);
    assert_eq!(redemption.redemption_price_at_last_update, RAY / 2);
    assert_eq!(redemption.redemption_rate_per_millisecond, RAY + 18);
    assert_eq!(redemption.controller_integral_term, -19);
    assert_eq!(redemption.last_updated_at, 20);
}

#[test]
fn the_engine_head_ignores_what_follows_it() {
    let mut bytes = engine_head_bytes();
    // `pending: None`, `liquidation_engine: Some(..)`, then a field upstream might append.
    bytes.push(0);
    bytes.push(1);
    push_id(&mut bytes, 30);
    push_id(&mut bytes, 31);
    bytes.extend_from_slice(&[0xEE; 40]);
    assert_eq!(EngineHead::decode(&bytes), Some(head()));
}

#[test]
fn a_state_that_is_not_an_engine_head_is_refused() {
    let bytes = engine_head_bytes();
    assert_eq!(EngineHead::decode(&[]), None, "an empty state");
    let mut position = bytes.clone();
    if let Some(index) = position.first_mut() {
        *index = 1;
    }
    assert_eq!(EngineHead::decode(&position), None, "a position");
    let short = bytes.get(..HEAD_LEN - 1).expect("the head is longer");
    assert_eq!(EngineHead::decode(short), None, "a short state");
    assert_eq!(EngineHead::decode(&[0]), None, "the index alone");
}

#[test]
fn a_price_reply_is_exactly_136_bytes() {
    let bytes = price_reply_bytes(STABLE, COLLATERAL, 3 * Q64_ONE, 21);
    assert_eq!(bytes.len(), 136);
    let price = OraclePrice::decode(&bytes).expect("decodes");
    assert_eq!(price.base_asset, id(STABLE));
    assert_eq!(price.quote_asset, id(COLLATERAL));
    assert_eq!(price.price, 3 * Q64_ONE);
    assert_eq!(price.timestamp, 77);
    assert_eq!(price.source_id, id(9));
    assert_eq!(price.confidence_interval, 21);
    let mut longer = bytes.clone();
    longer.push(0);
    assert_eq!(OraclePrice::decode(&longer), None, "a longer reply");
    let shorter = bytes.get(..135).expect("136 bytes");
    assert_eq!(OraclePrice::decode(shorter), None, "a shorter reply");
    assert_eq!(OraclePrice::decode(&[]), None, "an empty reply");
}

#[test]
fn q64_to_ray_converts_and_rounds_down() {
    assert_eq!(q64_to_ray(Q64_ONE), Ok(RAY));
    assert_eq!(q64_to_ray(1 << 63), Ok(RAY / 2));
    assert_eq!(q64_to_ray(3 << 63), Ok(RAY * 3 / 2));
    assert_eq!(q64_to_ray(0), Ok(0));
    // One unit of Q64.64 is 54_210_108.62.. RAY units.
    assert_eq!(q64_to_ray(1), Ok(54_210_108));
    assert_eq!(q64_to_ray(1), Ok(RAY >> 64));
    assert_eq!(q64_to_ray(3), Ok(162_630_325));
}

#[test]
fn a_price_too_large_for_ray_is_an_error_not_a_saturated_value() {
    assert_eq!(q64_to_ray(u128::MAX), Err(EngineError::Math));
    assert_eq!(inverse_q64_to_ray(1), Err(EngineError::Math));
    assert_eq!(inverse_q64_to_ray(0), Err(EngineError::Math));
}

#[test]
fn inverse_q64_to_ray_inverts_and_rounds_down_once() {
    assert_eq!(inverse_q64_to_ray(Q64_ONE), Ok(RAY));
    assert_eq!(inverse_q64_to_ray(2 << 64), Ok(RAY / 2));
    assert_eq!(inverse_q64_to_ray(3 << 64), Ok(RAY / 3));
    assert_eq!(inverse_q64_to_ray(u128::MAX), Ok(RAY >> 64));
}

/// Upstream's `reciprocal_quotes_produce_the_same_controller_update`: 0.5 collateral per coin
/// and 2 coins per collateral are one price.
#[test]
fn reciprocal_quotes_are_one_price() {
    assert_eq!(q64_to_ray(1 << 63), inverse_q64_to_ray(2 << 64));
    assert_eq!(
        read(STABLE, COLLATERAL, 1 << 63, 0),
        read(COLLATERAL, STABLE, 2 << 64, 0)
    );
}

#[test]
fn a_reading_takes_the_pair_in_either_order() {
    let direct = read(STABLE, COLLATERAL, 1 << 63, 0);
    assert_eq!(
        direct,
        OracleReadingRec {
            price_raw: RAY / 2,
            confidence_raw: 0,
            timestamp_ms: 77,
        }
    );
    assert_eq!(read(COLLATERAL, STABLE, 4 << 64, 0).price_raw, RAY / 4);
}

#[test]
fn a_reading_of_any_other_pair_is_an_oracle_mismatch() {
    for (base, quote_asset) in [
        (STABLE, 6),
        (6, COLLATERAL),
        (COLLATERAL, 6),
        (6, STABLE),
        (STABLE, STABLE),
        (COLLATERAL, COLLATERAL),
        (6, 7),
    ] {
        assert_eq!(
            reading(
                &quote(base, quote_asset, Q64_ONE, 0),
                id(STABLE),
                id(COLLATERAL)
            ),
            Err(EngineError::OracleMismatch),
            "{base} per {quote_asset}"
        );
    }
}

fn feed() -> FeedParams {
    FeedParams {
        scale: OracleScale::Ray,
        max_age_ms: 3_600_000,
        max_conf_bps: 100,
        band_lo_bps: 9_000,
        band_hi_bps: 11_000,
    }
}

#[test]
fn a_zero_price_is_a_reading_the_feed_check_refuses() {
    for base in [STABLE, COLLATERAL] {
        let other = STABLE + COLLATERAL - base;
        let zero = read(base, other, 0, 5);
        assert_eq!(zero.price_raw, 0);
        assert_eq!(
            validate_feed(&zero.to_core(), &feed(), RAY, 100),
            Err(PauseReason::ZeroPrice)
        );
    }
}

#[test]
fn a_price_too_large_is_a_reading_the_feed_check_refuses() {
    let huge = read(STABLE, COLLATERAL, u128::MAX, 0);
    assert_eq!(huge.price_raw, u128::MAX);
    assert_eq!(
        validate_feed(&huge.to_core(), &feed(), RAY, 100),
        Err(PauseReason::OutOfRange)
    );
    assert_eq!(read(COLLATERAL, STABLE, 1, 0).price_raw, u128::MAX);
}

#[test]
fn a_confidence_keeps_its_ratio_to_the_price_rounded_up() {
    assert_eq!(read(STABLE, COLLATERAL, Q64_ONE, 0).confidence_raw, 0);
    assert_eq!(read(COLLATERAL, STABLE, Q64_ONE, 0).confidence_raw, 0);
    // 1/128 of the price in both directions.
    assert_eq!(
        read(STABLE, COLLATERAL, 1 << 63, 1 << 56).confidence_raw,
        RAY / 256
    );
    assert_eq!(
        read(COLLATERAL, STABLE, 2 << 64, 2 << 57).confidence_raw,
        RAY / 256
    );
    // One Q64.64 unit is 54_210_108.62.. RAY units: rounded up.
    assert_eq!(
        read(STABLE, COLLATERAL, Q64_ONE, 1).confidence_raw,
        54_210_109
    );
    assert_eq!(confidence_to_ray(1, u128::MAX, 1), u128::MAX);
    assert_eq!(confidence_to_ray(2, u128::MAX, 1), u128::MAX, "widest");
    assert_eq!(confidence_to_ray(7, 0, 0), u128::MAX, "no price");
}

#[test]
fn compound_rate_is_upstreams() {
    assert_eq!(compound_rate(RAY * 2, 0), Ok(RAY));
    assert_eq!(compound_rate(123, 0), Ok(RAY));
    for ms in [0_u64, 1, 1_000, 86_400_000, 31_536_000_000] {
        assert_eq!(compound_rate(RAY, ms), Ok(RAY));
    }
    let thousandth = RAY + 1_000_000_000_000_000_000;
    assert_eq!(compound_rate(thousandth, 1), Ok(thousandth));
    let hundredth = RAY + 10_u128.pow(25);
    assert_eq!(
        compound_rate(hundredth, 2),
        Ok(1_020_100_000_000_000_000_000_000_000)
    );
    assert_eq!(
        compound_rate(hundredth, 3),
        Ok(1_030_301_000_000_000_000_000_000_000)
    );
    let mut previous = RAY;
    for ms in 0..20_u64 {
        let now = compound_rate(hundredth, ms).expect("fits");
        assert!(now >= previous, "not monotonic at {ms} ms");
        previous = now;
    }
    let decayed = compound_rate(RAY - 10_u128.pow(25), 100).expect("fits");
    assert!(decayed < RAY && decayed > 0);
}

#[test]
fn a_projection_is_upstreams() {
    assert_eq!(MAX_COMPOUNDING_WINDOW_MS, 7 * 24 * 60 * 60 * 1_000);
    let anchor = RAY * 12_345 / 10_000;
    let drift = RAY + 10_u128.pow(20);
    assert_eq!(project(anchor, drift, 100, 100), Ok(anchor), "zero elapsed");
    for (last, now) in [
        (0_u64, 60_u64),
        (1_000, 86_400),
        (1_700_000_000, 1_700_000_000 + 31_536_000),
    ] {
        assert_eq!(project(anchor, RAY, last, now), Ok(anchor), "rate one");
    }
    assert_eq!(
        project(RAY, RAY * 2, 1_000_000, 100),
        Ok(RAY),
        "now before the anchor is zero elapsed"
    );
    assert_eq!(project(RAY, drift, 0, 1), Ok(drift), "one millisecond");
    let mut previous = RAY;
    for ms in 0..30_u64 {
        let now = project(RAY, drift, 0, ms).expect("fits");
        assert!(now >= previous, "not monotonic at {ms} ms");
        previous = now;
    }
    let half = RAY / 2;
    assert!(project(half, RAY - 10_u128.pow(20), 0, 100).expect("fits") < half);
    assert!(project(half, drift, 0, 100).expect("fits") > half);
}

#[test]
fn a_projection_stands_still_past_seven_days() {
    let growing = RAY + 1_500_000_000_000_000;
    let at_window = project(RAY, growing, 0, MAX_COMPOUNDING_WINDOW_MS).expect("fits");
    assert!(at_window > RAY);
    for now in [
        MAX_COMPOUNDING_WINDOW_MS + 1,
        MAX_COMPOUNDING_WINDOW_MS * 1_000,
        u64::MAX,
    ] {
        assert_eq!(project(RAY, growing, 0, now), Ok(at_window), "at {now}");
    }
    let decaying = RAY - 1_500_000_000_000_000;
    let decayed = project(RAY, decaying, 0, MAX_COMPOUNDING_WINDOW_MS).expect("fits");
    assert!(decayed < RAY);
    assert_eq!(project(RAY, decaying, 0, u64::MAX), Ok(decayed));
}

#[test]
fn an_overflow_is_a_math_error_never_a_panic() {
    assert_eq!(compound_rate(RAY * 2, 200), Err(EngineError::Math));
    assert_eq!(compound_rate(u128::MAX, 2), Err(EngineError::Math));
    assert_eq!(project(u128::MAX, RAY * 2, 0, 1), Err(EngineError::Math));
    assert_eq!(
        project(RAY, RAY * 2, 0, u64::MAX),
        Err(EngineError::Math),
        "two to the power of seven days"
    );
}

#[test]
fn the_host_view_is_the_engine_head_at_the_claim() {
    let head = head();
    let (now_ms, slack_ms) = (1_000_u64, 50_u64);
    let view = host_view(&head, now_ms, slack_ms).expect("fits");
    assert_eq!(view.stable_def, id(STABLE));
    assert_eq!(view.token, id(3));
    assert_eq!(view.collateral_def, id(COLLATERAL));
    assert_eq!(view.oracle, actor(6, 7));
    assert_eq!(view.min_cr_ray, RAY * 3 / 2);
    assert_eq!(
        Ok(view.redemption_ray),
        project(RAY / 2, RAY + 18, 20, now_ms)
    );
    assert!(view.redemption_ray > RAY / 2, "projected, not the anchor");
}

#[test]
fn the_host_view_of_a_still_engine_is_its_stored_values() {
    let mut head = head();
    head.parameters.stability_fee_per_millisecond = RAY;
    head.redemption.redemption_rate_per_millisecond = RAY;
    let view = host_view(&head, u64::MAX, u64::MAX).expect("fits");
    assert_eq!(view.redemption_ray, RAY / 2);
}

/// The stablecoin projects its redemption price to its own clock read, anywhere from the claim
/// to the claim plus the slack. The engine takes the lower end of what that can be: the claim
/// while the price rises, the claim plus the slack while it falls.
#[test]
fn the_redemption_price_is_the_least_the_stablecoin_can_project() {
    let mut head = head();
    let (now_ms, slack_ms) = (1_000_u64, 50_u64);
    let rising = host_view(&head, now_ms, slack_ms).expect("fits");
    assert_eq!(
        Ok(rising.redemption_ray),
        project(RAY / 2, RAY + 18, 20, now_ms)
    );
    let falling_rate = RAY - RAY / 1_000_000;
    head.redemption.redemption_rate_per_millisecond = falling_rate;
    let falling = host_view(&head, now_ms, slack_ms).expect("fits");
    assert_eq!(
        Ok(falling.redemption_ray),
        project(RAY / 2, falling_rate, 20, now_ms + slack_ms)
    );
    let at_the_claim = project(RAY / 2, falling_rate, 20, now_ms).expect("fits");
    assert!(falling.redemption_ray < at_the_claim);
}

#[test]
fn a_host_view_that_does_not_fit_is_a_math_error() {
    let mut head = head();
    head.redemption.redemption_price_at_last_update = u128::MAX;
    assert_eq!(host_view(&head, 1_000, 0), Err(EngineError::Math));
}

/// The protocol token's definition in the reference tests.
const PROTOCOL: u8 = 6;

/// A system context whose reference oracle answers the standard price read (D7): admin price
/// 2 RAY, stablecoin definition `STABLE`, protocol token `PROTOCOL`.
fn standard_ctx() -> SystemCtx {
    let c = ConfigState {
        stablecoin_definition_id: id(STABLE),
        protocol_token: Some(id(PROTOCOL)),
        protocol_token_ref_price: 2 * RAY,
        protocol_token_oracle: Some(actor(30, 31)),
        ref_oracle_max_age_ms: 1_000,
        slack_ms: 0,
        ext: ConfigExt::new(EngineExtArgs {
            ref_scale: REF_SCALE_STANDARD,
            ..EngineExtArgs::legacy()
        }),
        ..config()
    };
    SystemCtx::from_config(id(40), &c)
}

/// The price the engine uses at `now_ms` for a reply of `quote_asset` per `base`.
fn standard_price(base: u8, quote_asset: u8, price: u128, confidence: u128, now_ms: u64) -> u128 {
    let ctx = standard_ctx();
    let reply = price_reply_bytes(base, quote_asset, price, confidence);
    ref_price(&ctx, Some(reference(&ctx, &reply)), now_ms)
}

/// D7: a standard price of the protocol token overrides the admin price whichever way round its
/// pair is, inside the same 20 % clamp as our own oracle's.
#[test]
fn a_standard_reference_price_is_read_either_way_round_and_clamped() {
    let q64 = 1_u128 << 64;
    let direct = |price| standard_price(PROTOCOL, STABLE, price, 0, 77);
    let inverse = |price| standard_price(STABLE, PROTOCOL, price, 0, 77);
    assert_eq!(direct(q64 * 9 / 4), 9 * RAY / 4, "2.25 coins per token");
    assert_eq!(inverse(q64 / 2), 2 * RAY, "half a token per coin");
    assert_eq!(inverse(q64 * 5 / 8), 16 * RAY / 10, "1.6 coins per token");
    assert_eq!(direct(q64 * 3), 24 * RAY / 10, "clamped to +20 %");
    assert_eq!(direct(q64 * 5 / 4), 16 * RAY / 10, "clamped to -20 %");
}

/// D7: everything a feed can get wrong prices at the admin price, and nothing panics.
#[test]
fn a_standard_reference_price_that_cannot_be_trusted_is_the_admin_price() {
    let q64 = 1_u128 << 64;
    let good = q64 * 9 / 4;
    let trillion = 1_000_000_000_000;
    for (what, price) in [
        (
            "another token",
            standard_price(COLLATERAL, STABLE, good, 0, 77),
        ),
        (
            "another coin",
            standard_price(PROTOCOL, COLLATERAL, good, 0, 77),
        ),
        (
            "the token against itself",
            standard_price(PROTOCOL, PROTOCOL, good, 0, 77),
        ),
        (
            "twelve decimals too many",
            standard_price(PROTOCOL, STABLE, good * trillion, 0, 77),
        ),
        (
            "twelve decimals too few",
            standard_price(PROTOCOL, STABLE, good / trillion, 0, 77),
        ),
        ("zero", standard_price(PROTOCOL, STABLE, 0, 0, 77)),
        (
            "zero, the other way round",
            standard_price(STABLE, PROTOCOL, 0, 0, 77),
        ),
        (
            "the largest number",
            standard_price(PROTOCOL, STABLE, u128::MAX, 0, 77),
        ),
        (
            "the largest inverse",
            standard_price(STABLE, PROTOCOL, 1, 0, 77),
        ),
        (
            "a confidence of half the price",
            standard_price(PROTOCOL, STABLE, good, good / 2, 77),
        ),
        (
            "too old",
            standard_price(PROTOCOL, STABLE, good, 0, 77 + 1_001),
        ),
    ] {
        assert_eq!(price, 2 * RAY, "{what}");
    }
    assert_eq!(
        standard_price(PROTOCOL, STABLE, good, 0, 77 + 1_000),
        9 * RAY / 4
    );

    let ctx = standard_ctx();
    let reply = price_reply_bytes(PROTOCOL, STABLE, good, 0);
    let long = [&reply[..], &[0]].concat();
    let (_, short) = reply.split_last().expect("a reply has bytes");
    for bytes in [&[][..], &[0; 8], short, &long] {
        assert_eq!(reference(&ctx, bytes), RefReading::Undecodable);
    }
    let without = SystemCtx {
        protocol_token: None,
        ..standard_ctx()
    };
    assert_eq!(reference(&without, &reply), RefReading::Undecodable);
}

/// The clock upstream's stablecoin reads is the chain's one clock actor
/// (`clock_core::clock_actor()`, `stablecoin/src/clock.rs`); the mirror is that actor.
#[test]
fn the_clock_is_the_chain_s_clock_actor() {
    assert_eq!(crate::upstream::clock(), clock_core::clock_actor());
}
