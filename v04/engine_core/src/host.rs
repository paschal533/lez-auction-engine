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

    /// Whether a config of this kind may read time from `clock`. Upstream's stablecoin reads
    /// the chain's one clock actor ([`crate::upstream::clock`]); what the engine concludes
    /// from its own clock claim about the time the stablecoin will see holds only if both
    /// read the same clock, so that kind takes no other. The mock kind takes any clock.
    ///
    /// # Errors
    /// [`EngineError::WrongAccount`]`("clock")` on upstream's kind for any other actor.
    pub fn check_clock(self, clock: Actor) -> Result<(), EngineError> {
        match self {
            Self::Mock => Ok(()),
            Self::UpstreamStablecoin if clock == crate::upstream::clock() => Ok(()),
            Self::UpstreamStablecoin => Err(EngineError::WrongAccount("clock")),
        }
    }

    /// Whether a config of this kind may take a new price oracle from its host
    /// (`AcceptHostOracle`, ADR-092). Upstream's stablecoin lets its admin name another oracle
    /// (`SetMarketPriceOracle`), and a collateral type on that kind keeps no price history
    /// ([`HostKind::check_collateral`]), so the engine's admin can follow it. On the mock kind
    /// the oracle named at `Init` stays: the ring and the breaker hold prices of that oracle.
    ///
    /// # Errors
    /// [`EngineError::InvalidConfig`] on the mock kind.
    pub const fn check_oracle_change(self) -> Result<(), EngineError> {
        match self {
            Self::Mock => Err(EngineError::InvalidConfig),
            Self::UpstreamStablecoin => Ok(()),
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

    /// What an observation keeps of the host's reply travels as one presence byte and then
    /// the definition and the two bounds, 65 bytes, at the end of the pending observation
    /// and of `LiqCtx`; absent it is the one byte 0. The in-memory form of the field (boxed
    /// or inline) is not part of the layout.
    #[test]
    fn what_the_host_told_is_a_presence_byte_and_64_bytes() {
        use crate::{
            msg::EngineMsg,
            state::{ObserveThen, PendingObserve, fixtures::coll},
        };
        let seen = HostSeen {
            stable_def: AccountId::new([7; 32]),
            accumulator_lo_ray: 0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10,
            accumulator_hi_ray: 0x1112_1314_1516_1718_191a_1b1c_1d1e_1f20,
        };
        let mut tail = vec![1];
        tail.extend([7; 32]);
        tail.extend(seen.accumulator_lo_ray.to_le_bytes());
        tail.extend(seen.accumulator_hi_ray.to_le_bytes());
        assert_eq!(tail.len(), 65);
        let pending = |host_seen| PendingObserve {
            now_ms: 1,
            redemption_ray: Some(2),
            reading: None,
            then: ObserveThen::Record,
            min_cr_ray: Some(3),
            clock_ok: true,
            host_seen,
        };
        let liq_ctx = |host_seen| EngineMsg::LiqCtx {
            position: AccountId::new([1; 32]),
            nonce: 2,
            keeper: AccountId::new([3; 32]),
            now_ms: 4,
            price_ray: 5,
            collateral: Box::new(coll()),
            min_cr_ray: 6,
            host_seen,
        };
        let with = borsh::to_vec(&pending(Some(seen.into()))).expect("encodes");
        let without = borsh::to_vec(&pending(None)).expect("encodes");
        assert!(with.ends_with(&tail));
        assert_eq!(with.len(), without.len() + 64);
        assert_eq!(without.last(), Some(&0));
        assert_eq!(
            borsh::from_slice::<PendingObserve>(&with).ok(),
            Some(pending(Some(seen.into())))
        );
        let with = borsh::to_vec(&liq_ctx(Some(seen.into()))).expect("encodes");
        let without = borsh::to_vec(&liq_ctx(None)).expect("encodes");
        assert!(with.ends_with(&tail));
        assert_eq!(with.len(), without.len() + 64);
        assert_eq!(without.last(), Some(&0));
        assert_eq!(
            borsh::from_slice::<EngineMsg>(&with).ok(),
            Some(liq_ctx(Some(seen.into())))
        );
    }

    /// The engine's bounds on what the stablecoin will see hold only if both read one clock:
    /// a config of upstream's kind names the chain's clock actor or is refused. The mock kind
    /// takes any clock, as before.
    #[test]
    fn the_upstream_kind_takes_only_the_chain_s_clock() {
        let chain = crate::upstream::clock();
        let other = Actor::new(chain.account_id, AccountId::new([9; 32]));
        let twin = Actor::new(AccountId::new([9; 32]), chain.program_account_id);
        let kind = HostKind::UpstreamStablecoin;
        assert_eq!(kind.check_clock(chain), Ok(()));
        for clock in [other, twin] {
            assert_eq!(
                kind.check_clock(clock),
                Err(EngineError::WrongAccount("clock"))
            );
            assert_eq!(HostKind::Mock.check_clock(clock), Ok(()));
        }
        assert_eq!(HostKind::Mock.check_clock(chain), Ok(()));
    }

    /// An oracle change is the stablecoin's own (`SetMarketPriceOracle`); the mock kind keeps
    /// the oracle named at `Init`, with the ring and the breaker that were built on it.
    #[test]
    fn only_the_upstream_kind_accepts_a_new_oracle() {
        assert_eq!(HostKind::UpstreamStablecoin.check_oracle_change(), Ok(()));
        assert_eq!(
            HostKind::Mock.check_oracle_change(),
            Err(EngineError::InvalidConfig)
        );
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
