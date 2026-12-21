//! Every mirror in `engine_core::upstream` against the real upstream types (Plan 16 step 5): a
//! state or a reply is encoded by upstream's own crate and decoded by ours, a message is encoded
//! by ours and decoded by upstream's (and the reverse), and the arithmetic the engine repeats is
//! compared with upstream's functions. An upstream layout or rounding change fails here, not in
//! a liquidation. No chain is involved.

use std::num::NonZeroU128;

use borsh::BorshDeserialize;
use engine_core::{
    msg::EngineMsg,
    upstream::{self, EngineHead, OraclePrice},
    upstream_math,
};
use lee::{AccountId, Actor};
use stablecoin_core::{
    Engine, LiquidationEngine, Message, Pending, Position, ProtocolParameters,
    RedemptionPriceState, StabilityFeeAccumulator, StablecoinState,
    debt_limits::meets_debt_floor,
    liquidation::{
        SEIZED_REPORT_INDEX, SeizeOrder, SeizeParts, nominal_debt_rounded_up, seize_parts,
        seized_report,
    },
    math,
};
use twap_oracle_core::{PriceReply, ReadPrice};
use upstream_host_tests::{Q64, RAY};

const fn id(byte: u8) -> AccountId {
    AccountId::new([byte; 32])
}

/// An engine state with a different value in every field the mirror reads.
fn engine() -> Engine {
    Engine {
        parameters: ProtocolParameters {
            admin_account_id: id(1),
            freeze_authority_account_id: id(2),
            token_program_id: id(3),
            stablecoin_definition_id: id(4),
            collateral_definition_id: id(5),
            market_price_oracle_id: id(6),
            market_price_oracle_program_id: id(7),
            stability_fee_per_millisecond: RAY + 8,
            controller_proportional_gain: -9,
            controller_integral_gain: 10,
            minimum_collateralization_ratio: RAY * 3 / 2,
            minimum_milliseconds_between_rate_updates: 12,
            maximum_oracle_price_age_milliseconds: 13,
            is_frozen: true,
            minimum_debt_amount: 14,
            debt_ceiling: 15,
        },
        fee: StabilityFeeAccumulator {
            accumulated_rate_at_last_accrual: RAY + 16,
            last_accrued_at: 17,
            total_normalized_debt: 18,
        },
        redemption: RedemptionPriceState {
            redemption_price_at_last_update: RAY / 2,
            redemption_rate_per_millisecond: RAY + 20,
            controller_integral_term: -21,
            last_updated_at: 22,
        },
        pending: None,
        liquidation_engine: None,
    }
}

fn assert_head_is(head: &EngineHead, engine: &Engine) {
    let (p, q) = (&head.parameters, &engine.parameters);
    assert_eq!(p.admin_account_id, q.admin_account_id);
    assert_eq!(p.freeze_authority_account_id, q.freeze_authority_account_id);
    assert_eq!(p.token_program_id, q.token_program_id);
    assert_eq!(p.stablecoin_definition_id, q.stablecoin_definition_id);
    assert_eq!(p.collateral_definition_id, q.collateral_definition_id);
    assert_eq!(p.market_price_oracle_id, q.market_price_oracle_id);
    assert_eq!(
        p.market_price_oracle_program_id,
        q.market_price_oracle_program_id
    );
    assert_eq!(
        p.stability_fee_per_millisecond,
        q.stability_fee_per_millisecond
    );
    assert_eq!(
        p.controller_proportional_gain,
        q.controller_proportional_gain
    );
    assert_eq!(p.controller_integral_gain, q.controller_integral_gain);
    assert_eq!(
        p.minimum_collateralization_ratio,
        q.minimum_collateralization_ratio
    );
    assert_eq!(
        p.minimum_milliseconds_between_rate_updates,
        q.minimum_milliseconds_between_rate_updates
    );
    assert_eq!(
        p.maximum_oracle_price_age_milliseconds,
        q.maximum_oracle_price_age_milliseconds
    );
    assert_eq!(p.is_frozen, q.is_frozen);
    assert_eq!(p.minimum_debt_amount, q.minimum_debt_amount);
    assert_eq!(p.debt_ceiling, q.debt_ceiling);
    let (f, g) = (&head.fee, &engine.fee);
    assert_eq!(
        f.accumulated_rate_at_last_accrual,
        g.accumulated_rate_at_last_accrual
    );
    assert_eq!(f.last_accrued_at, g.last_accrued_at);
    assert_eq!(f.total_normalized_debt, g.total_normalized_debt);
    let (r, s) = (&head.redemption, &engine.redemption);
    assert_eq!(
        r.redemption_price_at_last_update,
        s.redemption_price_at_last_update
    );
    assert_eq!(
        r.redemption_rate_per_millisecond,
        s.redemption_rate_per_millisecond
    );
    assert_eq!(r.controller_integral_term, s.controller_integral_term);
    assert_eq!(r.last_updated_at, s.last_updated_at);
}

#[test]
fn the_engine_head_reads_upstream_s_engine_state_field_by_field() {
    let engine = engine();
    let bytes = StablecoinState::Engine(engine.clone()).encode();
    let head = EngineHead::decode(&bytes).expect("the head decodes");
    assert_head_is(&head, &engine);
}

/// The fields after the head (a parked operation, the binding) do not disturb the read.
#[test]
fn the_engine_head_reads_a_bound_engine_with_an_operation_parked() {
    let engine = Engine {
        pending: Some(Pending::RefreshGlobals {
            consult_oracle: true,
        }),
        liquidation_engine: Some(LiquidationEngine {
            account_id: id(30),
            program_id: id(31),
        }),
        ..engine()
    };
    let bytes = StablecoinState::Engine(engine.clone()).encode();
    let head = EngineHead::decode(&bytes).expect("the head decodes");
    assert_head_is(&head, &engine);
}

#[test]
fn a_position_is_not_an_engine_head() {
    let position = StablecoinState::Position(Position {
        token_program_id: id(1),
        collateral_definition_id: id(2),
        collateral_amount: 3,
        normalized_debt_amount: 4,
        pending_burn: None,
    });
    assert_eq!(EngineHead::decode(&position.encode()), None);
}

#[test]
fn the_price_mirror_reads_upstream_s_price_reply_field_by_field() {
    let price = twap_oracle_core::OraclePrice {
        base_asset: id(1),
        quote_asset: id(2),
        price: Q64 * 3,
        timestamp: 4,
        source_id: id(5),
        confidence_interval: 6,
    };
    let bytes = borsh::to_vec(&PriceReply {
        price: price.clone(),
    })
    .expect("the reply encodes");
    assert_eq!(bytes.len(), 136);
    let ours = OraclePrice::decode(&bytes).expect("our mirror reads it");
    assert_eq!(ours.base_asset, price.base_asset);
    assert_eq!(ours.quote_asset, price.quote_asset);
    assert_eq!(ours.price, price.price);
    assert_eq!(ours.timestamp, price.timestamp);
    assert_eq!(ours.source_id, price.source_id);
    assert_eq!(ours.confidence_interval, price.confidence_interval);
}

#[test]
fn the_seizure_request_is_upstream_s_message_both_ways() {
    let (custody, reply_to) = (id(7), Actor::new(id(8), id(9)));
    let (max_debt, min_remainder) = (0x0102_0304_u128, u128::MAX - 1);
    let theirs = Message::LiquidatePosition {
        custody,
        reply_to_account_id: reply_to.account_id,
        reply_to_program_id: reply_to.program_account_id,
        max_debt,
        min_remainder,
    };
    let ours = upstream::liquidate_position(custody, reply_to, max_debt, min_remainder);
    assert_eq!(ours, borsh::to_vec(&theirs).expect("the message encodes"));
    assert_eq!(Message::try_from_slice(&ours).ok(), Some(theirs));
}

#[test]
fn the_freeze_and_the_state_read_are_upstream_s_messages_both_ways() {
    let encode = |message: &Message| borsh::to_vec(message).expect("the message encodes");
    assert_eq!(
        upstream::FREEZE.to_vec(),
        encode(&Message::LiquidationEngineFreeze)
    );
    assert_eq!(upstream::READ_STATE.to_vec(), encode(&Message::ReadState));
    assert_eq!(
        Message::try_from_slice(&upstream::FREEZE).ok(),
        Some(Message::LiquidationEngineFreeze)
    );
    assert_eq!(
        Message::try_from_slice(&upstream::READ_STATE).ok(),
        Some(Message::ReadState)
    );
}

#[test]
fn the_price_read_is_the_standard_one_both_ways() {
    assert_eq!(upstream::READ_PRICE, ReadPrice::BYTES);
    assert!(ReadPrice::matches(&upstream::READ_PRICE));
    assert_eq!(
        borsh::to_vec(&ReadPrice).expect("the read encodes"),
        upstream::READ_PRICE
    );
    assert!(ReadPrice::try_from_slice(&upstream::READ_PRICE).is_ok());
}

/// The stablecoin's report is the engine's `Seized`, byte for byte, both ways.
#[test]
fn the_seizure_report_is_the_engine_s_seized_message_both_ways() {
    let order = SeizeOrder {
        custody: id(1),
        reply_to_account_id: id(2),
        reply_to_program_id: id(3),
        collateral_amount: 4,
        normalized_debt_amount: 5,
        nominal_debt_amount: 6,
    };
    let report = seized_report(id(7), id(8), &order);
    let seized = EngineMsg::Seized {
        position: id(7),
        owner: id(8),
        collateral: 4,
        normalized_debt: 5,
        nominal_debt: 6,
    };
    assert_eq!(report.first(), Some(&SEIZED_REPORT_INDEX));
    assert_eq!(
        EngineMsg::try_from_slice(&report).ok(),
        Some(seized.clone())
    );
    assert_eq!(borsh::to_vec(&seized).expect("the message encodes"), report);
}

/// Rates from one to the top of upstream's two bands, and below one for the redemption rate.
const RATES: [u128; 5] = [
    RAY,
    RAY + 1,
    RAY + 10_000_000_000_000_000,
    RAY + 21_965_000_000_000_000,
    RAY - 10_000_000_000_000_000,
];
const ELAPSED: [u64; 7] = [0, 1, 999, 86_400_000, 604_799_999, 604_800_000, 900_000_000];
const ANCHORS: [u128; 4] = [1_000_000_000, RAY / 3, RAY, RAY * 1_000 + 7];

#[test]
fn compounding_and_projection_are_upstream_s() {
    assert_eq!(
        upstream_math::MAX_COMPOUNDING_WINDOW_MS,
        math::MAXIMUM_COMPOUNDING_WINDOW_MILLISECONDS
    );
    for rate in RATES {
        for elapsed in ELAPSED {
            assert_eq!(
                upstream_math::compound_rate(rate, elapsed),
                Ok(math::compound_rate(rate, elapsed)),
                "rate {rate} over {elapsed} ms"
            );
            for anchor in ANCHORS {
                let (last, now) = (5_000_u64, 5_000_u64.saturating_add(elapsed));
                assert_eq!(
                    upstream_math::project(anchor, rate, last, now),
                    Ok(math::compute_current_redemption_price(
                        anchor, rate, last, now
                    )),
                    "redemption price {anchor} at {rate} over {elapsed} ms"
                );
                assert_eq!(
                    upstream_math::project(anchor, rate, last, now),
                    Ok(math::compute_current_accumulated_rate(
                        anchor, rate, last, now
                    )),
                    "accumulator {anchor} at {rate} over {elapsed} ms"
                );
            }
        }
    }
    // A reading before the anchor is zero elapsed on both sides.
    assert_eq!(
        upstream_math::project(RAY, RAY + 1, 10, 3),
        Ok(math::compute_current_redemption_price(RAY, RAY + 1, 10, 3))
    );
}

#[test]
fn the_two_price_conversions_are_upstream_s() {
    let quotes = [
        1,
        Q64 / 3,
        Q64 - 1,
        Q64,
        Q64 + 1,
        Q64 * 2,
        Q64 * 12_345 + 6_789,
    ];
    for quote in quotes {
        assert_eq!(
            upstream_math::q64_to_ray(quote),
            Ok(math::oracle_price_to_fixed_point(quote)),
            "direct {quote}"
        );
        let nonzero = NonZeroU128::new(quote).expect("nonzero");
        // Upstream saturates where ours is an error; none of these quotes saturates.
        assert_eq!(
            upstream_math::inverse_q64_to_ray(quote).ok(),
            Some(math::inverse_oracle_price_to_fixed_point(nonzero)).filter(|p| *p != u128::MAX),
            "inverse {quote}"
        );
    }
}

/// D3: the limits the engine sends hold against upstream's own rounding of the nominal debt and
/// upstream's own debt floor test.
#[test]
fn the_seizure_limits_hold_against_upstream_s_rounding() {
    let accumulators = [RAY, RAY + 1, RAY * 11 / 10, RAY * 2 + 3, RAY * 7];
    for accumulator in accumulators {
        for chunk in [1_u128, 7, 100, 400_000, 999_999_999_999] {
            match upstream_math::max_normalized(chunk, accumulator) {
                Ok(limit) => {
                    assert!(nominal_debt_rounded_up(limit, accumulator) <= chunk);
                    let next = limit.saturating_add(1);
                    assert!(nominal_debt_rounded_up(next, accumulator) > chunk);
                }
                Err(_) => assert!(nominal_debt_rounded_up(1, accumulator) > chunk),
            }
            let floor = chunk;
            let least = upstream_math::min_remainder_normalized(floor, accumulator)
                .expect("the remainder fits");
            assert!(meets_debt_floor(least, accumulator, floor));
        }
    }
}

/// The clock the stablecoin reads (`clock_core::clock_actor()`, `stablecoin/src/clock.rs`) is
/// the one a config of this kind must name.
#[test]
fn the_clock_mirror_is_the_clock_the_stablecoin_reads() {
    assert_eq!(upstream::clock(), clock_core::clock_actor());
}

/// Beside the two floors, upstream takes the whole position when the part's collateral would
/// floor to zero (debt with no collateral behind it). The engine sees it as it sees the
/// floors' widening: a report above the limit it sent, which the quote's cap check books or
/// refuses (`host_kind_limits.rs`).
#[test]
fn a_part_whose_collateral_floors_to_zero_is_the_whole_position() {
    let whole = SeizeParts {
        collateral: 1,
        normalized_debt: 100_000,
    };
    assert_eq!(seize_parts(1, 100_000, 40_000, 0), whole);
    let part = SeizeParts {
        collateral: 1,
        normalized_debt: 40_000,
    };
    assert_eq!(seize_parts(3, 100_000, 40_000, 0), part);
}
