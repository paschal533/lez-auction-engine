//! Mock CDP host types (design note §5, option B): the minimal stand-in for the stablecoin until
//! upstream ports it to LEZ 0.4. Its engine-facing messages (`SetLiquidationEngine`,
//! `LiquidatePosition`, the `Seized` report, `EngineFreezeNewDebt`) are the interface the
//! upstream port must provide.
//! The handler lives in the guest (`programs/methods/guest/src/bin/mock_host.rs`).
//!
//! Actors, with `H` the host program and `T` the token program:
//! - params `P = (params, H)`: [`Params`]; the params account is the mock's admin and signs
//!   `Init` and `SetLiquidationEngine`.
//! - owner proxy `(owner, H)`: stateless; forwards an owner action to `P` only if the owner signed.
//! - position `(pda(H, ["POSITION", owner]), H)`: [`Position`], one per owner.
//! - vault `(pda(H, ["VAULT", owner]), T)`: the position's collateral, a holding of the
//!   collateral token that `OpenPosition` initialises (upstream's token, ADR-089).
//! - mint authority `(pda(H, ["MINT", params]), T)`: stateless, one per params actor; the
//!   stablecoin definition names its account as mint authority, and `P` mints through it with
//!   its own MINT seed (the token authorises a mint at the authority's own token actor, and the
//!   host can authorise only its own PDAs). The params account is in the seed because anyone
//!   may initialise a params actor under `H`: a shared authority would let any of them mint a
//!   stablecoin whose definition names it.
//!
//! Each state starts with an 8-byte tag, so its encoding is never empty (empty state deletes an
//! actor state) and params can never be mistaken for a position.

use auction_engine_params::seeds::{combine_seeds, seed_from_str};
use borsh::{BorshDeserialize, BorshSerialize};
use lee_core::{
    account::{AccountId, Actor},
    program::PdaSeed,
};
use risk_core::math::mul_div_floor;

/// Tag of an encoded [`Params`].
pub const TAG_PARAMS: [u8; 8] = *b"MCKPAR01";
/// Tag of an encoded [`Position`].
pub const TAG_POSITION: [u8; 8] = *b"MCKPOS01";
/// Borsh variant index of the engine's `EngineMsg::Seized` (ruling R-P1); see [`Seized`].
pub const SEIZED_INDEX: u8 = 5;
/// Seed literal of a position PDA, `pda(H, ["POSITION", owner])`.
pub const POSITION_SEED: &str = "POSITION";
/// Seed literal of a vault PDA, `pda(H, ["VAULT", owner])`, held under the token program.
pub const VAULT_SEED: &str = "VAULT";
/// Seed literal of a mint-authority PDA, `pda(H, ["MINT", params])`, one per params actor.
pub const MINT_SEED: &str = "MINT";

/// What the host accepts. Variant order is part of the wire format: variants 0-5 are the
/// interface; 6-10 are the owner proxy and host-internal messages; variants are only appended
/// (11, `EngineFreezeNewDebt`, is interface again).
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum HostMsg {
    /// At `P` (empty state); `P` signs and `admin` must be `P` itself.
    Init {
        admin: Actor,
        token: AccountId,
        stable_def: AccountId,
        collateral_def: AccountId,
        oracle: Actor,
        redemption_price_ray: u128,
        min_cr_ray: u128,
    },
    /// At `P`, root only; `P` signs. Binds (or rebinds) the engine actor.
    SetLiquidationEngine { engine_actor: Actor },
    /// At `P`, forwarded by the owner's proxy. Creates the position, initialises its vault as a
    /// collateral holding and moves `collateral` from the owner's own token actor `(owner, T)`
    /// to it. `owner` must be the proxy's account.
    OpenPosition { owner: AccountId, collateral: u128 },
    /// At `P`, forwarded by the owner's proxy. Adds debt to the owner's position and mints that
    /// much stablecoin to `to`, an existing stablecoin holding, through the host's mint
    /// authority [`mint_authority_id`] (accumulator = 1, so nominal = normalized).
    GenerateDebt {
        normalized_debt: u128,
        to: AccountId,
    },
    /// At `P`, only from exactly the bound engine actor. Reads the oracle; if the position is
    /// unsafe at `min_cr_ray`, moves the collateral of [`seize_parts`] from the vault to
    /// `(custody, T)`, takes that part of the position's debt (all of it, zeroing the position,
    /// unless `max_debt` and `min_remainder` leave a remainder) and then reports [`Seized`] to
    /// `reply_to`.
    LiquidatePosition {
        position: AccountId,
        custody: AccountId,
        reply_to: Actor,
        /// The most debt to seize, fees included; nonzero. `u128::MAX` seizes the whole position.
        /// This host has no fee, so its debt is the same number either way.
        max_debt: u128,
        /// The least debt, fees included, the position may keep: a remainder below it is seized
        /// too, so a seizure never leaves dust.
        min_remainder: u128,
    },
    /// At any host actor; replies `StateReply` to `from`.
    ReadState,
    /// Root at the owner's proxy `(owner, H)`; the owner signs. Forwards `message`
    /// (`OpenPosition` or `GenerateDebt`) to `(params, H)`.
    Proxy {
        params: AccountId,
        message: Box<HostMsg>,
    },
    /// `P` → a fresh position (POSITION seed granted). Creates it, bound to the sending `P`.
    CreatePosition {
        owner: AccountId,
        vault: AccountId,
        collateral: u128,
    },
    /// `P` → its position. Adds normalized debt.
    AddDebt { normalized_debt: u128 },
    /// `P` → its position, after the oracle read. Refuses a safe position; else moves exactly
    /// the seized part of the vault to `custody` (VAULT seed; a donation stays in the vault),
    /// takes that part of the debt, then sends `Seized` to `reply_to`.
    Seize(SeizeOrder),
    /// `P` → `P`, the last message of `LiquidatePosition` (Sentinel): the oracle read completed.
    Finish,
    /// 11. At `P`, only from exactly the bound engine actor (the engine's `check_solvency`
    ///     freeze, ADR-017): sets [`Params::is_frozen`]; idempotent; sends nothing. There is no
    ///     unfreeze message: unfreezing is the real host's freeze authority's.
    EngineFreezeNewDebt,
}

/// What `P` tells a position to seize: where to, whom to report to, the reading to judge by and
/// how much of the position to take.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct SeizeOrder {
    pub custody: AccountId,
    pub reply_to: Actor,
    pub token: AccountId,
    pub collateral_def: AccountId,
    pub price_ray: u128,
    pub min_cr_ray: u128,
    pub max_debt: u128,
    pub min_remainder: u128,
}

/// A liquidation waiting for the oracle's `StateReply` (Read block scratch).
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct PendingLiquidation {
    pub position: AccountId,
    pub custody: AccountId,
    pub reply_to: Actor,
    pub max_debt: u128,
    pub min_remainder: u128,
}

/// The host's parameters, at `P`. The redemption price is read by the engine via `ReadState`.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Params {
    pub tag: [u8; 8],
    pub admin: Actor,
    pub token: AccountId,
    pub stable_def: AccountId,
    pub collateral_def: AccountId,
    pub oracle: Actor,
    pub redemption_price_ray: u128,
    pub min_cr_ray: u128,
    pub engine_actor: Option<Actor>,
    pub pending: Option<PendingLiquidation>,
    /// Set by the engine's `EngineFreezeNewDebt`: `GenerateDebt` is refused (`host: Frozen`).
    pub is_frozen: bool,
}

/// One owner's position. `params` is the `P` that created it, the only actor it obeys.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Position {
    pub tag: [u8; 8],
    pub params: Actor,
    pub owner: AccountId,
    pub collateral: u128,
    pub normalized_debt: u128,
    pub vault: AccountId,
}

/// The host's report to the engine after a seizure: the engine's `EngineMsg::Seized`, encoded
/// as borsh variant [`SEIZED_INDEX`] followed by these fields in this order (ruling R-P1).
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct Seized {
    pub position: AccountId,
    pub owner: AccountId,
    pub collateral: u128,
    pub normalized_debt: u128,
    pub nominal_debt: u128,
}

impl Params {
    /// Decodes params, `None` if the bytes are not exactly encoded params.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        borsh::from_slice::<Self>(bytes)
            .ok()
            .filter(|state| state.tag == TAG_PARAMS)
    }
}

impl Position {
    /// Decodes a position, `None` if the bytes are not exactly an encoded position.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        borsh::from_slice::<Self>(bytes)
            .ok()
            .filter(|state| state.tag == TAG_POSITION)
    }
}

impl Seized {
    /// The engine message bytes: `SEIZED_INDEX`, then the borsh fields.
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = vec![SEIZED_INDEX];
        self.serialize(&mut bytes).expect("Seized encodes");
        bytes
    }

    /// Decodes engine message bytes, `None` unless they are exactly an encoded `Seized`.
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        match bytes.split_first() {
            Some((&SEIZED_INDEX, fields)) => borsh::from_slice(fields).ok(),
            _ => None,
        }
    }
}

fn owner_seed(literal: &str, owner: AccountId) -> PdaSeed {
    PdaSeed::new(combine_seeds(&[&seed_from_str(literal), owner.value()]))
}

/// The seed of `owner`'s position PDA under the host program.
pub fn position_seed(owner: AccountId) -> PdaSeed {
    owner_seed(POSITION_SEED, owner)
}

/// The seed of `owner`'s vault PDA under the host program.
pub fn vault_seed(owner: AccountId) -> PdaSeed {
    owner_seed(VAULT_SEED, owner)
}

/// `owner`'s position account under host program `host`.
pub fn position_id(host: AccountId, owner: AccountId) -> AccountId {
    AccountId::for_public_pda(&host, &position_seed(owner))
}

/// `owner`'s vault account under host program `host` (its holding lives under the token program).
pub fn vault_id(host: AccountId, owner: AccountId) -> AccountId {
    AccountId::for_public_pda(&host, &vault_seed(owner))
}

/// The seed of the mint-authority PDA of the params actor at `params`. Only that params actor
/// attaches it.
pub fn mint_authority_seed(params: AccountId) -> PdaSeed {
    owner_seed(MINT_SEED, params)
}

/// The account the stablecoin definition names as its mint authority when the params actor
/// `(params, host)` mints it: `pda(host, ["MINT", params])`. That params actor mints by a
/// message to this account's token actor; no other params actor of the program can.
pub fn mint_authority_id(host: AccountId, params: AccountId) -> AccountId {
    AccountId::for_public_pda(&host, &mint_authority_seed(params))
}

/// The part of a position one seizure takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeizeParts {
    pub collateral: u128,
    pub debt: u128,
}

/// What a seizure of at most `max_debt` takes from a position of `collateral` and `debt`: all of
/// it when `debt <= max_debt` or the remainder `debt - max_debt` would be below `min_remainder`;
/// otherwise `max_debt` of the debt with the proportional collateral, rounded down (the owner
/// keeps the rounding, so the rest is never less collateralised than the whole was). A part
/// whose collateral floors to 0 would be a debt with no collateral, a pure shortfall auction, so
/// that too seizes the whole position.
pub fn seize_parts(
    collateral: u128,
    debt: u128,
    max_debt: u128,
    min_remainder: u128,
) -> SeizeParts {
    let all = SeizeParts { collateral, debt };
    let Some(remainder) = debt.checked_sub(max_debt) else {
        return all;
    };
    if remainder < min_remainder {
        return all;
    }
    // `max_debt < debt` here, so the quotient is below `collateral` and cannot overflow; a zero
    // `debt` is the only way to divide by zero, and then `debt <= max_debt` returned above.
    let part = mul_div_floor(collateral, max_debt, debt).expect("host: SeizeMath");
    if part == 0 {
        return all;
    }
    SeizeParts {
        collateral: part,
        debt: max_debt,
    }
}

/// 1e27, the fixed-point unit of every ratio and price.
const RAY: u128 = 1_000_000_000_000_000_000_000_000_000;

/// Whether a position is unsafe: `collateral × RAY² < normalized_debt × min_cr_ray × price_ray`.
/// The oracle's `price_ray` is collateral per coin (the engine's convention), so the collateral
/// ratio is `collateral / (debt × price)`; the accumulator is one (nominal = normalized debt).
/// Both sides are exact 384-bit products, compared as three 128-bit limbs, no rounding.
pub fn is_unsafe(
    collateral: u128,
    normalized_debt: u128,
    price_ray: u128,
    min_cr_ray: u128,
) -> bool {
    mul3_wide(collateral, RAY, RAY) < mul3_wide(normalized_debt, min_cr_ray, price_ray)
}

/// The exact product `a × b × c` as three 128-bit limbs, most significant first, which compare
/// as the product does.
fn mul3_wide(a: u128, b: u128, c: u128) -> [u128; 3] {
    let (ab_high, ab_low) = mul_wide(a, b);
    let (low_high, low_low) = mul_wide(ab_low, c);
    // The full product is below 2^384, so `ab_high × c` is below 2^256 and the top limb cannot
    // overflow.
    let (high_high, high_low) = mul_wide(ab_high, c);
    let (middle, carry) = low_high.overflowing_add(high_low);
    let top = high_high.wrapping_add(u128::from(carry));
    [top, middle, low_low]
}

/// The exact product `a × b` as `(high, low)` 128-bit halves, which compare as the product does.
fn mul_wide(a: u128, b: u128) -> (u128, u128) {
    const LOW: u128 = 0xFFFF_FFFF_FFFF_FFFF;
    let (a_hi, a_lo) = (a.wrapping_shr(64), a & LOW);
    let (b_hi, b_lo) = (b.wrapping_shr(64), b & LOW);
    // Each factor is below 2^64, so no partial product overflows.
    let lo_lo = a_lo.wrapping_mul(b_lo);
    let lo_hi = a_lo.wrapping_mul(b_hi);
    let hi_lo = a_hi.wrapping_mul(b_lo);
    let hi_hi = a_hi.wrapping_mul(b_hi);
    // Three terms below 2^64 each: the sum is below 2^66.
    let middle = lo_lo
        .wrapping_shr(64)
        .wrapping_add(lo_hi & LOW)
        .wrapping_add(hi_lo & LOW);
    let low = (lo_lo & LOW) | (middle & LOW).wrapping_shl(64);
    // The full product is below 2^256, so the high half cannot overflow.
    let high = hi_hi
        .wrapping_add(lo_hi.wrapping_shr(64))
        .wrapping_add(hi_lo.wrapping_shr(64))
        .wrapping_add(middle.wrapping_shr(64));
    (high, low)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(byte: u8) -> AccountId {
        AccountId::new([byte; 32])
    }

    #[test]
    fn generate_debt_encoding_is_variant_three_then_the_debt_and_the_recipient() {
        let msg = HostMsg::GenerateDebt {
            normalized_debt: 7,
            to: account(9),
        };
        let mut expected = vec![3_u8];
        expected.extend_from_slice(&7_u128.to_le_bytes());
        expected.extend_from_slice(&[9; 32]);
        assert_eq!(borsh::to_vec(&msg).expect("encodes"), expected);
    }

    #[test]
    fn seized_encoding_is_variant_five_then_the_fields_in_order() {
        let seized = Seized {
            position: account(1),
            owner: account(2),
            collateral: 3,
            normalized_debt: 4,
            nominal_debt: 5,
        };
        let bytes = seized.encode();
        let mut expected = vec![5_u8];
        expected.extend_from_slice(&[1; 32]);
        expected.extend_from_slice(&[2; 32]);
        for field in [3_u128, 4, 5] {
            expected.extend_from_slice(&field.to_le_bytes());
        }
        assert_eq!(SEIZED_INDEX, 5);
        assert_eq!(bytes, expected);
        assert_eq!(Seized::decode(&bytes), Some(seized));
        assert_eq!(Seized::decode(&[4]), None);
    }

    #[test]
    fn states_round_trip_and_do_not_decode_as_each_other() {
        let actor = Actor::new(account(1), account(2));
        let params = Params {
            tag: TAG_PARAMS,
            admin: actor,
            token: account(3),
            stable_def: account(4),
            collateral_def: account(5),
            oracle: actor,
            redemption_price_ray: RAY,
            min_cr_ray: RAY,
            engine_actor: None,
            pending: None,
            is_frozen: false,
        };
        let position = Position {
            tag: TAG_POSITION,
            params: actor,
            owner: account(6),
            collateral: 7,
            normalized_debt: 8,
            vault: account(9),
        };
        let params_bytes = borsh::to_vec(&params).expect("encodes");
        let position_bytes = borsh::to_vec(&position).expect("encodes");
        assert_eq!(Params::decode(&params_bytes), Some(params));
        assert_eq!(Position::decode(&position_bytes), Some(position));
        assert_eq!(Params::decode(&position_bytes), None);
        assert_eq!(Position::decode(&params_bytes), None);
        assert_eq!(Params::decode(&[]), None);
    }

    /// Appended after `Finish` (index 10): the engine's freeze is index 11.
    #[test]
    fn engine_freeze_index_is_fixed() {
        assert_eq!(borsh::to_vec(&HostMsg::Finish).expect("encodes"), [10_u8]);
        assert_eq!(
            borsh::to_vec(&HostMsg::EngineFreezeNewDebt).expect("encodes"),
            [11_u8]
        );
    }

    #[test]
    fn mul_wide_is_exact() {
        assert_eq!(mul_wide(0, u128::MAX), (0, 0));
        assert_eq!(mul_wide(6, 7), (0, 42));
        assert_eq!(mul_wide(1 << 64, 1 << 64), (1, 0));
        // (2^128 - 1)^2 = 2^256 - 2^129 + 1.
        assert_eq!(mul_wide(u128::MAX, u128::MAX), (u128::MAX - 1, 1));
    }

    #[test]
    fn mul3_wide_is_exact() {
        assert_eq!(mul3_wide(0, u128::MAX, u128::MAX), [0, 0, 0]);
        assert_eq!(mul3_wide(2, 3, 7), [0, 0, 42]);
        assert_eq!(mul3_wide(1 << 64, 1 << 64, 1 << 64), [0, 1 << 64, 0]);
        // (2^128 - 1)^3 = 2^384 - 3 * 2^256 + 3 * 2^128 - 1.
        assert_eq!(
            mul3_wide(u128::MAX, u128::MAX, u128::MAX),
            [u128::MAX - 2, 2, u128::MAX]
        );
    }

    /// The product `a × b × c` by 64-bit-limb schoolbook multiplication, as three 128-bit limbs
    /// (most significant first). Independent of `mul_wide`/`mul3_wide`.
    fn reference_mul3(a: u128, b: u128, c: u128) -> [u128; 3] {
        const LOW: u128 = 0xFFFF_FFFF_FFFF_FFFF;
        fn limbs(x: u128) -> [u128; 2] {
            [x & LOW, x.wrapping_shr(64)]
        }
        fn mul(x: &[u128], y: &[u128]) -> Vec<u128> {
            let mut out = vec![0u128; x.len().wrapping_add(y.len())];
            for (i, xi) in x.iter().enumerate() {
                let mut carry = 0u128;
                for (j, yj) in y.iter().enumerate() {
                    // xi * yj + out + carry < 2^128, so nothing wraps.
                    let slot = i.wrapping_add(j);
                    let cell = out.get_mut(slot).expect("in range");
                    let total = xi.wrapping_mul(*yj).wrapping_add(*cell).wrapping_add(carry);
                    *cell = total & LOW;
                    carry = total.wrapping_shr(64);
                }
                *out.get_mut(i.wrapping_add(y.len())).expect("in range") = carry;
            }
            out
        }
        let ab = mul(&limbs(a), &limbs(b));
        let abc = mul(&ab, &limbs(c));
        let pair = |lo: usize| {
            abc.get(lo).copied().unwrap_or(0)
                | abc
                    .get(lo.wrapping_add(1))
                    .copied()
                    .unwrap_or(0)
                    .wrapping_shl(64)
        };
        [pair(4), pair(2), pair(0)]
    }

    #[test]
    fn mul3_wide_matches_a_schoolbook_reference_including_the_middle_carry() {
        // A fixed full-width triple; the carry into the top limb is exercised by the spread below.
        let (a, b, c) = (u128::MAX, u128::MAX, 3);
        assert_eq!(mul3_wide(a, b, c), reference_mul3(a, b, c));
        // A deterministic spread of full-width triples (an LCG): about a quarter of them carry.
        let mut state: u128 = 0x9E37_79B9_7F4A_7C15_F39C_C060_5CED_C834;
        let mut next = || {
            state = state
                .wrapping_mul(0x2360_ED05_1FC6_5DA4_4385_DF64_9FCC_F645)
                .wrapping_add(0x5851_F42D_4C95_7F2D_1405_7B7E_F767_814F);
            state
        };
        let mut carries = 0u32;
        for _ in 0..4_000 {
            let (a, b, c) = (next(), next(), next());
            let expected = reference_mul3(a, b, c);
            assert_eq!(mul3_wide(a, b, c), expected, "{a} * {b} * {c}");
            let (low_high, _) = mul_wide(mul_wide(a, b).1, c);
            let (_, high_low) = mul_wide(mul_wide(a, b).0, c);
            carries = carries.saturating_add(u32::from(low_high.checked_add(high_low).is_none()));
        }
        assert!(
            carries > 100,
            "the sample must exercise the carry: {carries}"
        );
    }

    #[test]
    fn unsafe_reads_the_price_as_collateral_per_coin() {
        let min = RAY * 3 / 2;
        assert!(!is_unsafe(500_000, 600_000, RAY / 2, min)); // ratio 1.67
        assert!(is_unsafe(500_000, 600_000, RAY / 2, 2 * RAY));
        assert!(is_unsafe(500_000, 600_000, RAY * 9 / 10, min)); // ratio 0.93
        assert!(!is_unsafe(1_500, 1_000, RAY, min)); // exactly at the ratio
        assert!(is_unsafe(1_499, 1_000, RAY, min));
        assert!(!is_unsafe(0, 0, 0, min));
        assert!(is_unsafe(u128::MAX / 2, u128::MAX, RAY, min));
        assert!(is_unsafe(
            50_000_000_000,
            600_000,
            2_000_000 * RAY,
            u128::MAX
        ));
        assert!(!is_unsafe(u128::MAX, 1, 1, u128::MAX));
    }

    #[test]
    fn partial_seize_is_proportional() {
        assert_eq!(
            seize_parts(1_000_000, 600_000, 200_000, 50_000),
            SeizeParts {
                collateral: 333_333,
                debt: 200_000
            }
        );
    }

    #[test]
    fn dust_remainder_seizes_fully() {
        assert_eq!(
            seize_parts(1_000_000, 600_000, 580_000, 50_000),
            SeizeParts {
                collateral: 1_000_000,
                debt: 600_000
            }
        );
    }

    #[test]
    fn the_remainder_at_min_remainder_exactly_stays_partial() {
        // remainder 50_000 == min_remainder: partial; one less (49_999) is dust: whole
        assert_eq!(
            seize_parts(1_000_000, 600_000, 550_000, 50_000),
            SeizeParts {
                collateral: 916_666,
                debt: 550_000
            }
        );
        assert_eq!(
            seize_parts(1_000_000, 600_000, 550_001, 50_000),
            SeizeParts {
                collateral: 1_000_000,
                debt: 600_000
            }
        );
    }

    #[test]
    fn a_part_with_no_collateral_seizes_fully() {
        // floor(2 * 1 / 3) = 0: a chunk of debt with no collateral is not seized
        assert_eq!(
            seize_parts(2, 3, 1, 0),
            SeizeParts {
                collateral: 2,
                debt: 3
            }
        );
        assert_eq!(
            seize_parts(0, 5, 2, 0),
            SeizeParts {
                collateral: 0,
                debt: 5
            }
        );
    }

    #[test]
    fn max_debt_max_reproduces_full_seizure() {
        assert_eq!(
            seize_parts(7, 3, u128::MAX, 0),
            SeizeParts {
                collateral: 7,
                debt: 3
            }
        );
    }

    #[test]
    fn rounding_favours_the_owner() {
        assert_eq!(
            seize_parts(10, 3, 1, 1),
            SeizeParts {
                collateral: 3,
                debt: 1
            }
        );
    }

    proptest::proptest! {
        #[test]
        fn the_rest_is_never_less_collateralised(
            c in 0_u128..(1 << 60),
            d in 2_u128..(1 << 60),
            cut in 1_u128..(1 << 60),
            min_seed in 0_u128..(1 << 60),
        ) {
            let min_remainder = min_seed.checked_rem(d).expect("d >= 2"); // in 0..d
            // Every operand is below 2^60, so no operation here can wrap (products below 2^120).
            let max_debt = cut.checked_rem(d.wrapping_sub(1)).expect("d >= 2").wrapping_add(1); // in 1..d
            let part = seize_parts(c, d, max_debt, min_remainder);
            proptest::prop_assert!(part.collateral <= c && part.debt <= d);
            // (c - part.collateral) / (d - part.debt) >= c / d, cross-multiplied (< 2^120).
            let kept = c.wrapping_sub(part.collateral).wrapping_mul(d);
            let owed = c.wrapping_mul(d.wrapping_sub(part.debt));
            proptest::prop_assert!(kept >= owed);
        }
    }

    #[test]
    fn position_and_vault_differ_per_owner_and_seed() {
        let host = account(7);
        assert_ne!(position_id(host, account(1)), vault_id(host, account(1)));
        assert_ne!(position_id(host, account(1)), position_id(host, account(2)));
        assert_eq!(
            position_id(host, account(1)),
            AccountId::for_public_pda(&host, &position_seed(account(1)))
        );
    }

    #[test]
    fn mint_authority_seed_is_the_hash_of_its_literal_and_the_params_account() {
        let params = account(3);
        assert_eq!(
            mint_authority_seed(params).as_bytes(),
            &combine_seeds(&[&seed_from_str("MINT"), params.value()])
        );
        assert_ne!(mint_authority_seed(params), mint_authority_seed(account(4)));
        assert_ne!(mint_authority_seed(params), vault_seed(params));
        assert_ne!(mint_authority_seed(params), position_seed(params));
    }

    #[test]
    fn mint_authority_is_one_pda_per_params_actor() {
        let (host, other) = (account(7), account(8));
        let (params, rogue) = (account(3), account(4));
        assert_eq!(
            mint_authority_id(host, params),
            AccountId::for_public_pda(&host, &mint_authority_seed(params))
        );
        assert_ne!(
            mint_authority_id(host, params),
            mint_authority_id(host, rogue),
            "another params actor of the same program has another authority"
        );
        assert_ne!(
            mint_authority_id(host, params),
            mint_authority_id(other, params)
        );
        assert_ne!(mint_authority_id(host, params), vault_id(host, params));
        assert_ne!(mint_authority_id(host, params), position_id(host, params));
    }
}
