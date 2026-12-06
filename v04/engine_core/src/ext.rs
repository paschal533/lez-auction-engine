//! The Tier 2 state extensions (spec §3.0): `ConfigState.ext` and `CollateralState.ext`, each
//! appended last so every earlier field keeps its offset.

use auction_engine_params::{EngineError, args::CollateralArgs};
use borsh::{BorshDeserialize, BorshSerialize};
use risk_core::{EngineExtArgs, RiskArgs, TwapRing, grace::GraceState};

use crate::{
    pending::{PendingCollateralChange, PendingConfigChange},
    state::CollateralState,
};

/// Engine-level Tier 2 state on the config. No `Default`: a zeroed [`EngineExtArgs`] is not a
/// valid configuration (Plan 10 ruling R10-4).
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct ConfigExt {
    /// The system pause level (spec §3.2.1): 0 = none.
    pub system_level: u8,
    /// The validated engine parameters of the last `Init` or `SetEngineParams` (R10-1).
    pub engine: EngineExtArgs,
    /// The config's pending slot (spec §3.8): a loosening change waiting `loosen_delay_ms`.
    pub pending_change: Option<PendingConfigChange>,
}

impl ConfigExt {
    /// A fresh extension: system level 0, the engine parameters `engine` and an empty slot.
    #[must_use]
    pub const fn new(engine: EngineExtArgs) -> Self {
        Self {
            system_level: 0,
            engine,
            pending_change: None,
        }
    }
}

/// Per-type Tier 2 state on the collateral actor.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct CollateralExt {
    /// The validated risk parameters of the last `SetCollateral`.
    pub risk: RiskArgs,
    /// The type's pause level (spec §3.2.1), 0..=3; `admin_paused` counts as 3.
    pub pause_level: u8,
    /// The TWAP observation ring (spec §3.1.1).
    pub ring: TwapRing,
    /// The reading timestamp (clamped to `now`) of the newest valid observation (ruling R10-10).
    pub last_good_ts_ms: Option<u64>,
    /// When the current feed outage began, if one has been observed since the last valid
    /// reading.
    pub feed_invalid_since_ms: Option<u64>,
    /// `Liquidate` waits while `now_ms < grace_until_ms` (ADR-075, ruling R10-12); 0 = never.
    pub grace_until_ms: u64,
    /// The per-type deficit ledger (spec §3.7) and pending slot (§3.8). `None` until the first
    /// shortfall or queued change, and again once both are empty: the quote copy and an
    /// untouched type carry one byte for it (`for_quote` strips it).
    pub ledger: Option<TypeLedger>,
}

/// What the collateral actor records per type (spec §3.7, §3.8). A struct so later fields append.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct TypeLedger {
    /// The cumulative shortfall booked against this type, in stablecoin units.
    pub deficit_booked: u128,
    /// The type's pending slot: a loosening `SetCollateral` waiting `loosen_delay_ms`.
    pub pending_change: Option<PendingCollateralChange>,
}

/// Engine-level Tier 2 state on the accounting (spec 3.7). A struct so later fields append.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct AccountingExt {
    /// The mint bucket's level at `bucket_ts_ms`, in protocol-token units. Starts at 0. While the
    /// bucket is off (cap 0) it is neither refilled nor spent: it keeps its last level, which a
    /// later switch-on clamps to the new cap.
    pub bucket: u128,
    /// The newest time the bucket has been credited up to, ms. Never moves back.
    pub bucket_ts_ms: u64,
}

impl CollateralExt {
    /// A fresh extension: level 0, an empty ring and no grace history.
    #[must_use]
    pub fn new(risk: RiskArgs) -> Self {
        Self {
            risk,
            pause_level: 0,
            ring: TwapRing::default(),
            last_good_ts_ms: None,
            feed_invalid_since_ms: None,
            grace_until_ms: 0,
            ledger: None,
        }
    }

    /// The cumulative shortfall booked against this type (0 before the first).
    #[must_use]
    pub fn deficit_booked(&self) -> u128 {
        self.ledger.as_ref().map_or(0, |l| l.deficit_booked)
    }

    /// The extension with `shortfall` added to the ledger (a queued change is kept). A zero
    /// shortfall returns a clone (the ledger stays `None` if it was); an overflow is `Math`.
    pub fn with_shortfall(&self, shortfall: u128) -> Result<Self, EngineError> {
        if shortfall == 0 {
            return Ok(self.clone());
        }
        let deficit_booked = self
            .deficit_booked()
            .checked_add(shortfall)
            .ok_or(EngineError::Math)?;
        Ok(Self {
            ledger: Some(TypeLedger {
                deficit_booked,
                pending_change: self.pending_change().cloned(),
            }),
            ..self.clone()
        })
    }

    /// The type's queued `SetCollateral`, if any.
    #[must_use]
    pub fn pending_change(&self) -> Option<&PendingCollateralChange> {
        self.ledger.as_ref()?.pending_change.as_ref()
    }

    /// The extension with its slot set to `pending_change`, the deficit kept. With no deficit
    /// and an empty slot the ledger is `None` again.
    #[must_use]
    pub fn with_pending_change(&self, pending_change: Option<PendingCollateralChange>) -> Self {
        let deficit_booked = self.deficit_booked();
        let ledger = (deficit_booked != 0 || pending_change.is_some()).then_some(TypeLedger {
            deficit_booked,
            pending_change,
        });
        Self {
            ledger,
            ..self.clone()
        }
    }

    /// The three grace fields as the pure rule's state (`risk_core::grace`).
    #[must_use]
    pub const fn grace(&self) -> GraceState {
        GraceState {
            last_good_ts_ms: self.last_good_ts_ms,
            feed_invalid_since_ms: self.feed_invalid_since_ms,
            grace_until_ms: self.grace_until_ms,
        }
    }
}

impl CollateralState {
    /// The level the gates use: the pause level, or 3 while the admin flag is set.
    #[must_use]
    pub fn effective_level(&self) -> u8 {
        let admin = if self.admin_paused { 3 } else { 0 };
        self.ext.pause_level.max(admin)
    }

    /// The state as a quote carries it: the ring and the ledger are dropped, everything else is
    /// kept.
    #[must_use]
    pub fn for_quote(&self) -> Self {
        // One deep clone, then the ring reset in place on the copy (the original is untouched).
        let mut quoted = self.clone();
        quoted.ext.ring = TwapRing::default();
        quoted.ext.ledger = None;
        quoted
    }
}

/// `RiskArgs::validate` as an engine refusal: any out-of-bound field is `InvalidConfig`.
pub fn validate_risk(risk: &RiskArgs, args: &CollateralArgs) -> Result<(), EngineError> {
    risk.validate(
        args.max_oracle_age_ms,
        args.band_lo_bps,
        args.band_hi_bps,
        args.debt_floor,
    )
    .map_err(|_| EngineError::InvalidConfig)
}

/// `EngineExtArgs::validate` as an engine refusal: any out-of-bound field is `InvalidConfig`.
pub fn validate_engine_ext(ext: &EngineExtArgs) -> Result<(), EngineError> {
    ext.validate().map_err(|_| EngineError::InvalidConfig)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::fixtures::coll;
    use risk_core::record;

    #[test]
    fn for_quote_strips_the_ring() {
        let base = coll();
        let ring = [1_000, 2_000, 3_000]
            .iter()
            .fold(TwapRing::default(), |r, &ts| record(&r, ts, 5, 1, ts, 0));
        assert_eq!(ring.samples.len(), 3);
        let full = CollateralState {
            ext: CollateralExt {
                ring,
                ..base.ext.clone()
            },
            ..base.clone()
        };
        let quoted = full.for_quote();
        assert_eq!(quoted.ext.ring, TwapRing::default());
        assert_eq!(
            CollateralState {
                ext: CollateralExt {
                    ring: full.ext.ring.clone(),
                    ..quoted.ext.clone()
                },
                ..quoted
            },
            full
        );
    }

    #[test]
    fn for_quote_strips_the_ledger() {
        let base = coll();
        let ledger = Some(TypeLedger {
            deficit_booked: 77,
            pending_change: None,
        });
        let full = CollateralState {
            ext: CollateralExt {
                ledger: ledger.clone(),
                ..base.ext.clone()
            },
            ..base.clone()
        };
        let quoted = full.for_quote();
        assert_eq!(quoted.ext.ledger, None);
        assert_eq!(
            CollateralState {
                ext: CollateralExt {
                    ledger,
                    ..quoted.ext.clone()
                },
                ..quoted
            },
            full
        );
    }

    #[test]
    fn with_shortfall_adds_and_stays_compact() {
        let e = CollateralExt::new(RiskArgs::legacy());
        assert_eq!(e.with_shortfall(0).expect("no-op"), e); // still `ledger: None`
        let one = e.with_shortfall(10_000).expect("adds");
        assert_eq!(
            (
                one.deficit_booked(),
                one.with_shortfall(5).expect("adds").deficit_booked()
            ),
            (10_000, 10_005)
        );
        assert_eq!(
            CollateralExt {
                ledger: Some(TypeLedger {
                    deficit_booked: u128::MAX,
                    pending_change: None,
                }),
                ..e.clone()
            }
            .with_shortfall(1),
            Err(EngineError::Math)
        );
    }

    /// A queued collateral change lives in the ledger: setting it creates the ledger, clearing it
    /// on a type with no deficit normalises back to `ledger: None`, a deficit survives both ways
    /// (and a later shortfall keeps the change), and `for_quote` strips it with the ledger.
    #[test]
    fn with_pending_change_round_trips_to_none() {
        let e = CollateralExt::new(RiskArgs::legacy());
        let p = PendingCollateralChange {
            change: Box::new(coll().collateral_change()),
            eta_ms: 9,
        };
        assert_eq!(e.pending_change(), None);
        let held = e.with_pending_change(Some(p.clone()));
        assert_eq!(
            (held.pending_change(), held.deficit_booked()),
            (Some(&p), 0)
        );
        assert_eq!(held.with_pending_change(None), e); // `ledger: None` again
        assert_eq!(e.with_pending_change(None), e);

        let booked = e.with_shortfall(7).expect("adds");
        let both = booked.with_pending_change(Some(p.clone()));
        let more = both.with_shortfall(3).expect("adds");
        assert_eq!(
            (more.pending_change(), more.deficit_booked()),
            (Some(&p), 10)
        );
        assert_eq!(both.with_pending_change(None), booked);

        let quoted = CollateralState {
            ext: both,
            ..coll()
        }
        .for_quote();
        assert_eq!(quoted.ext.ledger, None);
    }

    #[test]
    fn effective_level_is_3_under_admin_pause() {
        let base = coll();
        let at = |level: u8, admin_paused: bool| CollateralState {
            admin_paused,
            ext: CollateralExt {
                pause_level: level,
                ..base.ext.clone()
            },
            ..base.clone()
        };
        assert_eq!(at(1, true).effective_level(), 3);
        assert_eq!(at(2, false).effective_level(), 2);
        assert_eq!(at(0, false).effective_level(), 0);
    }

    #[test]
    fn validate_risk_refuses_as_invalid_config() {
        let bad = RiskArgs {
            twap_window_ms: 1,
            ..RiskArgs::legacy()
        };
        let args = CollateralArgs {
            max_oracle_age_ms: 3_600_000,
            band_lo_bps: 9_000,
            band_hi_bps: 11_000,
            ..CollateralArgs::defaults_for_tests()
        };
        assert_eq!(validate_risk(&bad, &args), Err(EngineError::InvalidConfig));
        assert_eq!(validate_risk(&RiskArgs::legacy(), &args), Ok(()));
        // The sanity window must contain the type's own band.
        let narrow = RiskArgs {
            sanity_lo_bps: 9_001,
            ..RiskArgs::legacy()
        };
        assert_eq!(
            validate_risk(&narrow, &args),
            Err(EngineError::InvalidConfig)
        );
    }

    #[test]
    fn validate_engine_ext_refuses_as_invalid_config() {
        let bad = EngineExtArgs {
            ref_scale: 2,
            ..EngineExtArgs::legacy()
        };
        assert_eq!(validate_engine_ext(&bad), Err(EngineError::InvalidConfig));
        assert_eq!(validate_engine_ext(&EngineExtArgs::legacy()), Ok(()));
    }

    #[test]
    fn config_ext_new_starts_at_level_0() {
        let ext = ConfigExt::new(EngineExtArgs::legacy());
        assert_eq!((ext.system_level, ext.engine), (0, EngineExtArgs::legacy()));
    }
}
