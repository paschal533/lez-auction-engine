//! What the engine takes from its host, whichever program the host is.

use auction_core::units::RAY;
use auction_engine_params::EngineError;
use borsh::{BorshDeserialize, BorshSerialize};
use lee_core::account::{AccountId, Actor};
use risk_core::RiskArgs;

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

impl HostKind {
    /// Whether a collateral type with this feed scale and these risk parameters can be honoured
    /// on this kind (Plan 16 step 5, decision D5). Upstream's price read is already a
    /// time-weighted price in one fixed format, with no second source to compare it with: a type
    /// there must leave the TWAP ring, the spot-versus-TWAP breaker and stale bids off and read
    /// RAY, so that no config claims a defence it does not have. The mock kind takes anything
    /// the type's own validation takes.
    ///
    /// # Errors
    /// [`EngineError::InvalidConfig`] if this kind cannot honour them.
    pub const fn check_collateral(
        self,
        oracle_scale: u8,
        risk: &RiskArgs,
    ) -> Result<(), EngineError> {
        let honoured = match self {
            Self::Mock => true,
            Self::UpstreamStablecoin => {
                oracle_scale == 0
                    && risk.twap_window_ms == 0
                    && risk.max_spot_twap_dev_bps == 0
                    && risk.stale_bid_max_age_ms == 0
            }
        };
        if honoured {
            Ok(())
        } else {
            Err(EngineError::InvalidConfig)
        }
    }
}

/// What an observation keeps of the host's reply, beside the redemption price and the minimum
/// ratio, on a host kind whose later steps need it (upstream's stablecoin; `None` on the mock):
/// the stablecoin definition, which tells which way round the price's pair is, and the bounds of
/// the debt accumulator a seizure's limits are converted with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct HostSeen {
    pub stable_def: AccountId,
    pub accumulator_lo_ray: u128,
    pub accumulator_hi_ray: u128,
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

    /// D5: each of the three parameters and the feed scale is refused alone on upstream's
    /// kind; the same arguments pass the type's own validation, so the kind is what refuses.
    #[test]
    fn the_upstream_kind_refuses_the_ring_the_breaker_stale_bids_and_a_scale() {
        let args = auction_engine_params::args::CollateralArgs {
            max_oracle_age_ms: 600_000,
            band_hi_bps: 15_000,
            ..auction_engine_params::args::CollateralArgs::defaults_for_tests()
        };
        let on = RiskArgs::recommended();
        assert_eq!(crate::ext::validate_risk(&on, &args), Ok(()));
        let off = RiskArgs {
            twap_window_ms: 0,
            twap_min_spacing_ms: 0,
            twap_min_obs: 0,
            max_spot_twap_dev_bps: 0,
            stale_bid_max_age_ms: 0,
            ..on
        };
        assert_eq!(crate::ext::validate_risk(&off, &args), Ok(()));
        let kind = HostKind::UpstreamStablecoin;
        assert_eq!(
            kind.check_collateral(0, &off),
            Ok(()),
            "grace and the health cap stay"
        );
        assert_eq!(kind.check_collateral(0, &RiskArgs::legacy()), Ok(()));
        let refused = Err(EngineError::InvalidConfig);
        assert_eq!(kind.check_collateral(1, &off), refused);
        assert_eq!(kind.check_collateral(0, &on), refused);
        let ring = RiskArgs {
            twap_window_ms: 1,
            ..off
        };
        let breaker = RiskArgs {
            max_spot_twap_dev_bps: 1,
            ..off
        };
        let stale = RiskArgs {
            stale_bid_max_age_ms: 1,
            ..off
        };
        for risk in [ring, breaker, stale] {
            assert_eq!(kind.check_collateral(0, &risk), refused);
            assert_eq!(HostKind::Mock.check_collateral(1, &risk), Ok(()));
        }
    }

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
