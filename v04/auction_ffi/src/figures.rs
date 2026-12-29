//! How figures cross the boundary: amounts as decimal strings (a JSON number loses precision above
//! 2^53), and the slippage bounds every quote and plan share.

use auction_core::math::{mul_div_ceil, mul_div_floor};
use serde_json::Value;

use crate::error::{Error, Result};

const BPS: u128 = 10_000;
pub const DEFAULT_SLIPPAGE_BPS: u32 = 50;
/// Slippage stays below 100 % (10 000 bps would remove the bound).
const MAX_SLIPPAGE_BPS: u32 = 9_999;

#[must_use]
pub const fn default_slippage() -> u32 {
    DEFAULT_SLIPPAGE_BPS
}

pub fn slippage(bps: u32) -> Result<u32> {
    if bps > MAX_SLIPPAGE_BPS {
        return Err(Error::bad(format!(
            "slippage_bps must be below 10000, got {bps}"
        )));
    }
    Ok(bps)
}

/// `amount` as a decimal string.
#[must_use]
pub fn dec(amount: u128) -> Value {
    Value::String(amount.to_string())
}

#[must_use]
pub fn dec_opt(amount: Option<u128>) -> Value {
    amount.map_or(Value::Null, dec)
}

/// The least acceptable output after `slippage_bps`, rounded down.
#[must_use]
pub fn min_out(amount: u128, slippage_bps: u32) -> u128 {
    let keep = BPS.saturating_sub(u128::from(slippage_bps));
    mul_div_floor(amount, keep, BPS).unwrap_or(0)
}

/// The most acceptable input after `slippage_bps`, rounded up.
#[must_use]
pub fn max_in(amount: u128, slippage_bps: u32) -> u128 {
    let most = BPS.saturating_add(u128::from(slippage_bps));
    mul_div_ceil(amount, most, BPS).unwrap_or(u128::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slippage_bounds_round_against_the_user_s_worst_case() {
        assert_eq!((min_out(1_000, 50), max_in(1_000, 50)), (995, 1_005));
        assert_eq!((min_out(1, 50), max_in(1, 50)), (0, 2));
        assert_eq!(max_in(u128::MAX, 50), u128::MAX);
        assert_eq!(slippage(9_999), Ok(9_999));
        assert!(slippage(10_000).is_err());
    }
}
