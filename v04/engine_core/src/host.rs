//! What the engine takes from its host, whichever program the host is.

use auction_core::units::RAY;
use borsh::{BorshDeserialize, BorshSerialize};
use lee_core::account::{AccountId, Actor};

/// Which program a config's host is, named at `Init` and fixed for the config's life: it
/// selects the encodings of the host's and the price oracle's messages and replies. One byte on
/// the wire; variants are only ever appended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum HostKind {
    /// 0. The mock host (`mock_host_core`) and our own oracle (`oracle_core`).
    Mock,
    /// 1. Upstream's stablecoin (lez-programs, ADR-089) and the standard price read.
    UpstreamStablecoin,
}

/// The debt accumulator of a host that has none: one, in RAY.
pub const NO_ACCUMULATOR_RAY: u128 = RAY;

/// The host's state as the engine reads it: the three values `Init` checks against the config
/// (ADR-065), the collateral definition (ruling R-F2), the oracle the host judges health by
/// (ADR-028), and the numbers an observation uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostView {
    pub stable_def: AccountId,
    pub token: AccountId,
    pub collateral_def: AccountId,
    pub oracle: Actor,
    /// The redemption price at the time of the read, RAY, collateral per coin.
    pub redemption_ray: u128,
    /// The host's minimum collateral ratio, RAY.
    pub min_cr_ray: u128,
    /// The least the host's debt accumulator can be when it seizes, RAY (one on a host that has
    /// none).
    pub accumulator_lo_ray: u128,
    /// The most the host's debt accumulator can be when it seizes, RAY.
    pub accumulator_hi_ray: u128,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_kind_is_one_byte() {
        assert_eq!(borsh::to_vec(&HostKind::Mock).expect("encodes"), [0]);
        assert_eq!(
            borsh::to_vec(&HostKind::UpstreamStablecoin).expect("encodes"),
            [1]
        );
        assert_eq!(
            borsh::from_slice::<HostKind>(&[0]).ok(),
            Some(HostKind::Mock)
        );
        assert_eq!(
            borsh::from_slice::<HostKind>(&[1]).ok(),
            Some(HostKind::UpstreamStablecoin)
        );
        assert_eq!(borsh::from_slice::<HostKind>(&[2]).ok(), None);
    }
}
