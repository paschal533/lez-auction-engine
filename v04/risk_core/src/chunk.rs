//! The size of one liquidation chunk (Plan 11, spec §3.5, ADR-078): the configured chunk,
//! shrunk to the room the debt caps still have, so a big position is liquidated in pieces that
//! each fit.

use crate::math::mul_div_floor;

/// 100 % in basis points.
const BPS: u128 = 10_000;

/// The caps a new auction's target (debt plus penalty) has to fit under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    pub type_cap: u128,
    pub type_reserved: u128,
    pub global_cap: u128,
    pub global_reserved: u128,
}

impl Room {
    /// The free room: the smaller headroom of the two caps. A reservation above its cap counts
    /// as no room.
    #[must_use]
    pub fn free(&self) -> u128 {
        self.type_cap
            .saturating_sub(self.type_reserved)
            .min(self.global_cap.saturating_sub(self.global_reserved))
    }

    const fn is_empty_of_reservations(&self) -> bool {
        self.type_reserved == 0 && self.global_reserved == 0
    }
}

/// How much debt the host may seize in one liquidation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkLimit {
    /// The whole position (no chunking, or the "alone" rule).
    Unlimited,
    /// At most this much normalized debt.
    Debt(u128),
}

/// No room for a `debt_floor` chunk while something is reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoRoom;

/// The chunk limit for the next liquidation.
///
/// - `max_liquidation_debt == 0`: chunking is off, [`ChunkLimit::Unlimited`] (R11-3).
/// - Otherwise the limit is the smaller of `max_liquidation_debt` and the largest debt whose
///   target `ceil(debt * (10_000 + penalty_bps) / 10_000)` fits the free room.
/// - A limit below `debt_floor`, or a limit of 0 (a zero floor with a full room, or a room
///   smaller than one unit of debt), is no chunk: with nothing reserved the whole position goes
///   and the "alone" rule decides (R11-4), else [`NoRoom`]. The engine therefore never sends
///   `max_debt = 0`, which the host refuses.
/// - Units: the result is sized in normalized debt, as the host's `max_debt` is, but the room is
///   nominal, so it assumes the host's accumulator is 1. On a host with a stability fee
///   (accumulator above 1) the seized nominal target is larger by the accumulator, so a binding
///   room is exceeded (alone) or the quote refuses with 6033 (not alone). A known limit of the
///   mock-host interface (ADR-078, Trade-offs).
///
/// # Errors
/// [`NoRoom`] as above.
pub fn chunk_limit(
    room: &Room,
    penalty_bps: u16,
    max_liquidation_debt: u128,
    debt_floor: u128,
) -> Result<ChunkLimit, NoRoom> {
    if max_liquidation_debt == 0 {
        return Ok(ChunkLimit::Unlimited);
    }
    let factor = BPS.saturating_add(u128::from(penalty_bps));
    // The quotient is at most `free` and `factor` is nonzero, so the division cannot fail; a
    // failure would read as no room, the safe side.
    let fits = mul_div_floor(room.free(), BPS, factor).unwrap_or(0);
    let limit = max_liquidation_debt.min(fits);
    // A zero limit is never a chunk, even when `debt_floor` is 0: the host refuses `max_debt = 0`.
    if limit >= debt_floor && limit > 0 {
        Ok(ChunkLimit::Debt(limit))
    } else if room.is_empty_of_reservations() {
        Ok(ChunkLimit::Unlimited)
    } else {
        Err(NoRoom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::mul_div_ceil;
    use proptest::prelude::*;

    fn room(type_reserved: u128, global_reserved: u128) -> Room {
        Room {
            type_cap: 1_130_000,
            type_reserved,
            global_cap: 5_000_000,
            global_reserved,
        }
    }

    #[test]
    fn legacy_is_unlimited() {
        assert_eq!(
            chunk_limit(&room(900_000, 900_000), 1_300, 0, 1_000),
            Ok(ChunkLimit::Unlimited)
        );
    }

    #[test]
    fn the_configured_size_binds() {
        assert_eq!(
            chunk_limit(&room(0, 0), 1_300, 400_000, 1_000),
            Ok(ChunkLimit::Debt(400_000))
        );
    }

    #[test]
    fn the_room_binds() {
        // 1_130_000 - 565_000 = 565_000; floor(565_000 * 10_000 / 11_300) = 500_000
        assert_eq!(
            chunk_limit(&room(565_000, 565_000), 1_300, 800_000, 1_000),
            Ok(ChunkLimit::Debt(500_000))
        );
    }

    #[test]
    fn the_global_cap_can_bind() {
        let r = Room {
            type_cap: 1_130_000,
            type_reserved: 0,
            global_cap: 565_000,
            global_reserved: 0,
        };
        assert_eq!(
            chunk_limit(&r, 1_300, 800_000, 1_000),
            Ok(ChunkLimit::Debt(500_000))
        );
    }

    #[test]
    fn no_room_for_a_floor_chunk_while_something_is_reserved() {
        assert_eq!(
            chunk_limit(&room(1_129_500, 1_129_500), 1_300, 800_000, 1_000),
            Err(NoRoom)
        );
    }

    #[test]
    fn a_reservation_above_its_cap_is_no_room() {
        assert_eq!(
            chunk_limit(&room(2_000_000, 2_000_000), 1_300, 800_000, 1_000),
            Err(NoRoom)
        );
    }

    #[test]
    fn alone_with_no_room_the_whole_position_goes() {
        let tiny = Room {
            type_cap: 500,
            type_reserved: 0,
            global_cap: 500,
            global_reserved: 0,
        };
        assert_eq!(
            chunk_limit(&tiny, 1_300, 800_000, 1_000),
            Ok(ChunkLimit::Unlimited)
        );
    }

    #[test]
    fn a_zero_floor_with_a_full_room_is_no_room() {
        // free = 0, so the fitted limit is 0: not a chunk, and something is reserved.
        assert_eq!(
            chunk_limit(&room(1_130_000, 1_130_000), 1_300, 800_000, 0),
            Err(NoRoom)
        );
    }

    #[test]
    fn a_zero_floor_with_nothing_reserved_is_unlimited() {
        // free = 1 and the fitted limit is floor(1 * 10_000 / 11_300) = 0: never `Debt(0)`.
        let tiny = Room {
            type_cap: 1,
            type_reserved: 0,
            global_cap: 5_000_000,
            global_reserved: 0,
        };
        assert_eq!(
            chunk_limit(&tiny, 1_300, 800_000, 0),
            Ok(ChunkLimit::Unlimited)
        );
    }

    proptest! {
        #[test]
        fn any_unsafe_position_partly_liquidatable_when_room_at_least_chost(
            type_reserved in any::<u128>(),
            type_headroom in 1_u128..,
            global_reserved in any::<u128>(),
            global_headroom in 1_u128..,
            penalty in 0_u16..=3_000,
            floor_seed in any::<u128>(),
            extra in any::<u128>(),
        ) {
            let r = Room {
                type_cap: type_reserved.saturating_add(type_headroom),
                type_reserved,
                global_cap: global_reserved.saturating_add(global_headroom),
                global_reserved,
            };
            let factor = 10_000_u128 + u128::from(penalty);
            let fits = mul_div_floor(r.free(), 10_000, factor).expect("fits");
            // A floor from 0 up to what the room can hold (0 is a valid floor); skip a room too
            // small for any chunk (the limit would be 0, which is never a chunk).
            prop_assume!(fits >= 1);
            let debt_floor = floor_seed.checked_rem(fits.saturating_add(1)).expect("divisor >= 2");
            // Chunking is on (R11-3) only when the configured size is nonzero.
            let max_liquidation_debt = debt_floor.saturating_add(extra).max(1);
            match chunk_limit(&r, penalty, max_liquidation_debt, debt_floor) {
                Ok(ChunkLimit::Debt(m)) => {
                    prop_assert!(m >= debt_floor);
                    prop_assert!(m > 0);
                    prop_assert!(m <= max_liquidation_debt);
                    prop_assert!(mul_div_ceil(m, factor, 10_000).expect("fits") <= r.free());
                }
                Ok(ChunkLimit::Unlimited) | Err(NoRoom) => {
                    prop_assert!(false, "expected a chunk, got {:?}", chunk_limit(
                        &r, penalty, max_liquidation_debt, debt_floor));
                }
            }
        }
    }
}
