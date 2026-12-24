//! Upstream's stablecoin and the standard price read (lez-programs, ADR-089) as the engine
//! speaks to them: the bytes of the messages it sends, mirrors of the state and of the reply it
//! reads, and what the engine takes from each. The engine guest does not depend on upstream's
//! crates, so every byte and every layout here is pinned against the real ones by a harness
//! test.

use auction_core::units::RAY;
use auction_engine_params::EngineError;
use borsh::BorshDeserialize;
use lee_core::{
    account::{AccountId, Actor},
    program::SystemProgramName,
};

use crate::{
    host::HostView,
    state::OracleReadingRec,
    system_state::{RefReading, SystemCtx},
    upstream_math,
};

/// Borsh index of the stablecoin's `Message::LiquidatePosition`.
pub const LIQUIDATE_POSITION_INDEX: u8 = 22;

/// The stablecoin's `Message::LiquidationEngineFreeze`.
pub const FREEZE: [u8; 1] = [23];

/// The stablecoin's `Message::ReadState`.
pub const READ_STATE: [u8; 1] = [24];

/// The standard price read `ReadPrice`: the first 8 bytes of `sha256("lez_oracle::ReadPrice")`.
pub const READ_PRICE: [u8; 8] = [79, 122, 236, 94, 108, 240, 101, 249];

/// The clock the stablecoin reads: the chain's one clock actor, `clock_core::clock_actor()` at
/// LEZ v0.4.1 (the clock account under the clock system program), mirrored so the guest does
/// not depend on `clock_core`. The stablecoin reads it unrounded (`stablecoin/src/clock.rs`).
/// The engine's bounds on what the stablecoin sees at a seizure (the accumulator, the
/// redemption price) hold only if the config's clock is this one, so `Init` of this kind
/// refuses any other ([`crate::host::HostKind::check_clock`]).
#[must_use]
pub fn clock() -> Actor {
    Actor::new(
        AccountId::new(*b"/LEZ/ClockProgramAccount/0000000"),
        AccountId::from_system_program_name(&SystemProgramName::new(b"clock")),
    )
}

/// Borsh index of `StablecoinState::Engine`.
const ENGINE_STATE_INDEX: u8 = 0;

/// The stablecoin's `Message::LiquidatePosition`, sent to the position's own actor: the
/// collateral holding the seized part is paid to, the actor the report goes to, and the two
/// limits in debt with the fees included (the stablecoin converts them after its accrual).
#[must_use]
pub fn liquidate_position(
    custody: AccountId,
    reply_to: Actor,
    max_debt: u128,
    min_remainder: u128,
) -> Vec<u8> {
    let mut bytes = vec![LIQUIDATE_POSITION_INDEX];
    bytes.extend_from_slice(custody.value());
    bytes.extend_from_slice(reply_to.account_id.value());
    bytes.extend_from_slice(reply_to.program_account_id.value());
    bytes.extend_from_slice(&max_debt.to_le_bytes());
    bytes.extend_from_slice(&min_remainder.to_le_bytes());
    bytes
}

/// Mirror of the stablecoin's `ProtocolParameters`.
#[derive(Debug, Clone, PartialEq, Eq, BorshDeserialize)]
pub struct ProtocolParameters {
    pub admin_account_id: AccountId,
    pub freeze_authority_account_id: AccountId,
    pub token_program_id: AccountId,
    pub stablecoin_definition_id: AccountId,
    pub collateral_definition_id: AccountId,
    pub market_price_oracle_id: AccountId,
    pub market_price_oracle_program_id: AccountId,
    pub stability_fee_per_millisecond: u128,
    pub controller_proportional_gain: i128,
    pub controller_integral_gain: i128,
    pub minimum_collateralization_ratio: u128,
    pub minimum_milliseconds_between_rate_updates: u64,
    pub maximum_oracle_price_age_milliseconds: u64,
    pub is_frozen: bool,
    pub minimum_debt_amount: u128,
    pub debt_ceiling: u128,
}

/// Mirror of the stablecoin's `StabilityFeeAccumulator`.
#[derive(Debug, Clone, PartialEq, Eq, BorshDeserialize)]
pub struct StabilityFeeAccumulator {
    pub accumulated_rate_at_last_accrual: u128,
    pub last_accrued_at: u64,
    pub total_normalized_debt: u128,
}

/// Mirror of the stablecoin's `RedemptionPriceState`.
#[derive(Debug, Clone, PartialEq, Eq, BorshDeserialize)]
pub struct RedemptionPriceState {
    pub redemption_price_at_last_update: u128,
    pub redemption_rate_per_millisecond: u128,
    pub controller_integral_term: i128,
    pub last_updated_at: u64,
}

/// The head of the stablecoin's `Engine` state: the three fields the engine reads. What follows
/// them is not decoded, so a field appended upstream does not break the read.
#[derive(Debug, Clone, PartialEq, Eq, BorshDeserialize)]
pub struct EngineHead {
    pub parameters: ProtocolParameters,
    pub fee: StabilityFeeAccumulator,
    pub redemption: RedemptionPriceState,
}

impl EngineHead {
    /// The head of a `StablecoinState::Engine`; `None` for an empty state, a position, or bytes
    /// too short to hold the head.
    #[must_use]
    pub fn decode(state: &[u8]) -> Option<Self> {
        let (&index, mut rest) = state.split_first()?;
        if index != ENGINE_STATE_INDEX {
            return None;
        }
        Self::deserialize(&mut rest).ok()
    }
}

/// Mirror of the standard price shape `OraclePrice`, which is the whole of a `PriceReply`.
#[derive(Debug, Clone, PartialEq, Eq, BorshDeserialize)]
pub struct OraclePrice {
    pub base_asset: AccountId,
    pub quote_asset: AccountId,
    /// `quote_asset` per `base_asset`, `Q64.64`.
    pub price: u128,
    pub timestamp: u64,
    pub source_id: AccountId,
    pub confidence_interval: u128,
}

impl OraclePrice {
    /// A `PriceReply`; `None` unless the bytes are exactly one.
    #[must_use]
    pub fn decode(reply: &[u8]) -> Option<Self> {
        borsh::from_slice(reply).ok()
    }
}

/// What the engine takes from the stablecoin's engine state for a claim `now_ms` the clock
/// holds within `slack_ms`. The stablecoin reads the clock itself, later in the same
/// transaction, at a time from `now_ms` to `now_ms + slack_ms`; its redemption price is monotone
/// over that window, and the engine takes the least it can project (ADR-089): at `now_ms` while
/// its rate is one or more, at `now_ms + slack_ms` while it is below one. The price band is then
/// never above the stablecoin's own, so collateral is never sold for less.
///
/// `Init` claims no time and reads only the three ids and the oracle: it passes `(0, 0)`.
///
/// # Errors
/// [`EngineError::Math`] if a projection does not fit.
pub fn host_view(head: &EngineHead, now_ms: u64, slack_ms: u64) -> Result<HostView, EngineError> {
    let (parameters, redemption) = (&head.parameters, &head.redemption);
    let latest_ms = now_ms.saturating_add(slack_ms);
    let rate = redemption.redemption_rate_per_millisecond;
    let redemption_ray = upstream_math::project(
        redemption.redemption_price_at_last_update,
        rate,
        redemption.last_updated_at,
        if rate < RAY { latest_ms } else { now_ms },
    )?;
    Ok(HostView {
        stable_def: parameters.stablecoin_definition_id,
        token: parameters.token_program_id,
        collateral_def: parameters.collateral_definition_id,
        oracle: Actor::new(
            parameters.market_price_oracle_id,
            parameters.market_price_oracle_program_id,
        ),
        redemption_ray,
        min_cr_ray: parameters.minimum_collateralization_ratio,
    })
}

/// A price reply as the engine's reading, in RAY, collateral per coin: the quote as it is when
/// the pair is `(stable_def, collateral_def)`, inverted when it is the other way round, as the
/// stablecoin itself reads it. A zero price stays zero and a price too large for RAY becomes the
/// largest one, so the feed check refuses either. The confidence keeps its ratio to the price,
/// rounded up.
///
/// # Errors
/// [`EngineError::OracleMismatch`] if the reply prices any other pair.
pub fn reading(
    price: &OraclePrice,
    stable_def: AccountId,
    collateral_def: AccountId,
) -> Result<OracleReadingRec, EngineError> {
    let pair = (price.base_asset, price.quote_asset);
    let converted = if pair == (stable_def, collateral_def) {
        upstream_math::q64_to_ray(price.price)
    } else if pair == (collateral_def, stable_def) {
        upstream_math::inverse_q64_to_ray(price.price)
    } else {
        return Err(EngineError::OracleMismatch);
    };
    let price_raw = match price.price {
        0 => 0,
        _ => converted.unwrap_or(u128::MAX),
    };
    Ok(OracleReadingRec {
        price_raw,
        confidence_raw: upstream_math::confidence_to_ray(
            price.confidence_interval,
            price_raw,
            price.price,
        ),
        timestamp_ms: price.timestamp,
    })
}

/// The reference oracle's reply to the standard price read, as the protocol token's price: RAY,
/// stablecoin per protocol token, whichever way round the reply names that pair. Anything else (a
/// reply that is not a price, another pair, a config without a protocol token) is
/// [`RefReading::Undecodable`], so the operation prices at the admin price and never fails on the
/// oracle's word. Zero and too large a price are readings the feed check refuses, as in
/// [`reading`].
#[must_use]
pub fn reference(ctx: &SystemCtx, reply: &[u8]) -> RefReading {
    ctx.protocol_token
        .zip(OraclePrice::decode(reply))
        .and_then(|(token, price)| reading(&price, token, ctx.stable_def).ok())
        .map_or(RefReading::Undecodable, RefReading::Valid)
}

#[cfg(test)]
#[path = "upstream_tests.rs"]
mod tests;
