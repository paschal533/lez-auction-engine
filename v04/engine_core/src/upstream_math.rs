//! The arithmetic of upstream's stablecoin (lez-programs, ADR-089) that the engine must repeat
//! to turn the host's numbers into its own: an oracle quote (`Q64.64`) as a RAY price in either
//! direction, a lazily compounded value projected to a time, and the seizure limits in
//! normalized debt. Upstream's fixed-point one is RAY. Nothing here panics: a value that does
//! not fit is [`EngineError::Math`].

use auction_core::{
    math::{MathError, mul_div_ceil, mul_div_floor},
    units::RAY,
};
use auction_engine_params::EngineError;

/// One, in `Q64.64`.
const Q64_ONE: u128 = 1 << 64;

/// The longest window a value is compounded over, ms (seven days): past it a projection stands
/// still, as upstream's does.
pub const MAX_COMPOUNDING_WINDOW_MS: u64 = 604_800_000;

/// A `Q64.64` quote of collateral per coin as a RAY price, rounded down.
///
/// # Errors
/// [`EngineError::Math`] if the price does not fit (upstream saturates there).
pub fn q64_to_ray(price: u128) -> Result<u128, EngineError> {
    mul_div_floor(price, RAY, Q64_ONE).map_err(|_| EngineError::Math)
}

/// A `Q64.64` quote of coin per collateral as a RAY price of collateral per coin, rounded down
/// once.
///
/// # Errors
/// [`EngineError::Math`] for a zero quote, or if the price does not fit (upstream saturates
/// there).
pub fn inverse_q64_to_ray(price: u128) -> Result<u128, EngineError> {
    mul_div_floor(RAY, Q64_ONE, price).map_err(|_| EngineError::Math)
}

/// A confidence interval quoted beside the `Q64.64` price `price_q64`, in the unit of the RAY
/// price `price_ray` that quote became: its ratio to the price is kept, rounded up. Zero stays
/// zero; one that cannot be expressed is the widest there is, which the feed check refuses.
#[must_use]
pub fn confidence_to_ray(confidence: u128, price_ray: u128, price_q64: u128) -> u128 {
    if confidence == 0 {
        return 0;
    }
    mul_div_ceil(confidence, price_ray, price_q64).unwrap_or(u128::MAX)
}

/// `rate_ray` to the power `elapsed_ms`, in RAY, by squaring, each product rounded down.
///
/// # Errors
/// [`EngineError::Math`] if a product does not fit.
pub fn compound_rate(rate_ray: u128, elapsed_ms: u64) -> Result<u128, EngineError> {
    if elapsed_ms == 0 || rate_ray == RAY {
        return Ok(RAY);
    }
    let product = |a: u128, b: u128| mul_div_floor(a, b, RAY).map_err(|_| EngineError::Math);
    let (mut result, mut base, mut exponent) = (RAY, rate_ray, elapsed_ms);
    while exponent > 0 {
        if exponent % 2 == 1 {
            result = product(result, base)?;
        }
        exponent /= 2;
        if exponent > 0 {
            base = product(base, base)?;
        }
    }
    Ok(result)
}

/// A value anchored at `anchored_at_ms` and growing by `rate_ray` each millisecond, at `now_ms`:
/// `anchor x rate^elapsed`, with the elapsed time zero when `now_ms` is before the anchor and at
/// most [`MAX_COMPOUNDING_WINDOW_MS`]. Upstream projects its redemption price and its fee
/// accumulator this way.
///
/// # Errors
/// [`EngineError::Math`] if the result does not fit.
pub fn project(
    anchor_ray: u128,
    rate_ray: u128,
    anchored_at_ms: u64,
    now_ms: u64,
) -> Result<u128, EngineError> {
    let elapsed = now_ms
        .saturating_sub(anchored_at_ms)
        .min(MAX_COMPOUNDING_WINDOW_MS);
    let factor = compound_rate(rate_ray, elapsed)?;
    mul_div_floor(anchor_ray, factor, RAY).map_err(|_| EngineError::Math)
}

/// The most normalized debt a seizure may take so that its nominal debt, at an accumulator of at
/// most `accumulator_hi_ray` and rounded up, is at most `max_debt`: `max_debt x RAY /
/// accumulator`, rounded down. `u128::MAX` ("the whole position") stays `u128::MAX`.
///
/// # Errors
/// [`EngineError::CapacityExhausted`] if not even one unit fits (the host refuses a limit of
/// zero); [`EngineError::Math`] for a zero accumulator.
pub fn max_normalized(max_debt: u128, accumulator_hi_ray: u128) -> Result<u128, EngineError> {
    if max_debt == u128::MAX {
        return Ok(u128::MAX);
    }
    match mul_div_floor(max_debt, RAY, accumulator_hi_ray) {
        Ok(0) => Err(EngineError::CapacityExhausted),
        Ok(limit) => Ok(limit),
        // Every normalized debt a position can hold is then within `max_debt`.
        Err(MathError::Overflow) => Ok(u128::MAX),
        Err(MathError::DivByZero) => Err(EngineError::Math),
    }
}

/// The least normalized debt a position may keep so that its nominal debt, at an accumulator of
/// at least `accumulator_lo_ray`, is at least `debt_floor`: `debt_floor x RAY / accumulator`,
/// rounded up.
///
/// # Errors
/// [`EngineError::Math`] for a zero accumulator, or if the result does not fit.
pub fn min_remainder_normalized(
    debt_floor: u128,
    accumulator_lo_ray: u128,
) -> Result<u128, EngineError> {
    mul_div_ceil(debt_floor, RAY, accumulator_lo_ray).map_err(|_| EngineError::Math)
}
