//! The pending slot (spec §3.8, ADR-081): an admin change that loosens the engine waits at least
//! `loosen_delay_ms` in its actor's slot; anyone applies it once due (`ApplyPending`), the admin
//! may cancel it (`CancelPending`). A change that only tightens applies at once.
//!
//! A queued change is due at its queueing claim plus the slack that claim was checked against
//! plus the delay ([`decide`]). A claim lags the clock by at most the slack and never leads it,
//! so the wait between the queueing block and the applying block is at least the delay.
//!
//! One slot per actor: the config's holds any config-routed change ([`ConfigChange`]); a newly
//! queued change replaces it, and one that applies at once clears it,
//! unless that change only moves the exempt reference price
//! ([`changes_nothing_but_the_ref_price`]). The collateral actor's holds a `SetCollateral`
//! ([`PendingCollateralChange`]), reached through the config by `CollateralPending`
//! ([`CollateralPendingOp`]); there a resend of the current values leaves it in place.

use auction_engine_params::args::EngineParamsArgs;
use borsh::{BorshDeserialize, BorshSerialize};
use risk_core::RiskError;

use crate::classify::{CollateralChange, EngineChange};

/// A change routed to the config, as it waits in the config's slot.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum ConfigChange {
    /// 0. A whole `SetEngineParams`.
    Engine(Box<EngineChange>),
    /// 1. A `SetSlack`.
    Slack {
        slack_ms: u64,
        clock_granularity_ms: u64,
    },
    /// 2. A `SetPauseLevel`.
    PauseLevel { level: u8 },
}

/// The config's slot: a queued change and when it becomes due.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct PendingConfigChange {
    pub change: ConfigChange,
    /// Due once a clock-checked claim reaches it: the queueing claim plus the slack then in
    /// force plus `loosen_delay_ms`.
    pub eta_ms: u64,
}

/// The collateral actor's slot (`CollateralExt.ledger`): a queued `SetCollateral` and when it
/// becomes due.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct PendingCollateralChange {
    pub change: Box<CollateralChange>,
    /// Due once a clock-checked claim reaches it: the queueing claim plus the slack then in
    /// force plus `loosen_delay_ms`.
    pub eta_ms: u64,
}

/// What the config asks of its collateral actor's slot (`EngineMsg::CollateralPending`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum CollateralPendingOp {
    /// 0. Apply the queued change once due at the claim `now_ms`, re-validated against the
    ///    config's current `global_cap`.
    Apply { now_ms: u64, global_cap: u128 },
    /// 1. Empty the slot.
    Cancel,
}

/// Which slot `ApplyPending` / `CancelPending` act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub enum PendingTarget {
    /// 0. The config's own slot.
    Config,
    /// 1. The slot at the config's recorded collateral actor.
    Collateral,
}

/// What an admin change does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Write it at once.
    Apply,
    /// Queue it, due at `eta_ms`.
    Queue { eta_ms: u64 },
}

/// A change applies at once if it loosens nothing or the delay is 0 (legacy); otherwise it is
/// due at `now_ms + slack_ms + loosen_delay_ms` (saturating), where `slack_ms` is the slack the
/// claim `now_ms` is checked against. That claim is at most `slack_ms` behind the clock of the
/// block that queues the change, and the claim of an apply is never ahead of its own block's
/// clock, so at least `loosen_delay_ms` passes between the two blocks.
#[must_use]
pub const fn decide(loosens: bool, loosen_delay_ms: u64, slack_ms: u64, now_ms: u64) -> Decision {
    if !loosens || loosen_delay_ms == 0 {
        return Decision::Apply;
    }
    Decision::Queue {
        eta_ms: now_ms
            .saturating_add(slack_ms)
            .saturating_add(loosen_delay_ms),
    }
}

/// A queued change may be applied at the claim `now_ms` once `now_ms >= eta_ms`.
pub const fn due(eta_ms: u64, now_ms: u64) -> Result<(), RiskError> {
    if now_ms < eta_ms {
        return Err(RiskError::ChangeNotDue);
    }
    Ok(())
}

/// Whether `new` equals `old` but for `protocol_token_ref_price`, the field exempt from the
/// delay both ways (ADR-031's step bound is its safety): such a change moves nothing the slot
/// guards, so it leaves a queued change in place.
#[must_use]
pub fn changes_nothing_but_the_ref_price(old: &EngineChange, new: &EngineChange) -> bool {
    let priced = EngineChange {
        params: EngineParamsArgs {
            protocol_token_ref_price: new.params.protocol_token_ref_price,
            ..old.params.clone()
        },
        ..old.clone()
    };
    priced == *new
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ext::ConfigExt, state::fixtures::config_with_pending};
    use risk_core::EngineExtArgs;

    #[test]
    fn decide_applies_tightening_and_zero_delay() {
        assert_eq!(decide(false, 86_400_000, 6_000, 5), Decision::Apply);
        assert_eq!(decide(true, 0, 6_000, 5), Decision::Apply);
        assert_eq!(decide(false, 0, 6_000, 5), Decision::Apply);
        assert_eq!(
            decide(true, 86_400_000, 6_000, 5),
            Decision::Queue { eta_ms: 86_406_005 }
        );
        assert_eq!(
            decide(true, 86_400_000, 0, 5),
            Decision::Queue { eta_ms: 86_400_005 }
        );
        // Either addend saturates; `u64::MAX` is never due against a claim the clock accepts.
        assert_eq!(
            decide(true, 2, 0, u64::MAX),
            Decision::Queue { eta_ms: u64::MAX }
        );
        assert_eq!(
            decide(true, 2, u64::MAX, 5),
            Decision::Queue { eta_ms: u64::MAX }
        );
    }

    /// The wait is at least the delay, even for a delay no longer than the slack: with the clock
    /// at `clock`, the oldest claim it accepts is `clock - slack`, and the change it queues is
    /// not due at any claim the clock accepts before `clock + delay`.
    #[test]
    fn a_lagging_claim_still_waits_the_whole_delay() {
        const CLOCK: u64 = 1_000_000;
        for (slack, delay) in [
            (6_000, 6_000),
            (6_000, 1),
            (300_000, 60_000),
            (6_000, 86_400_000),
        ] {
            for lag in [0, 1, slack] {
                let Decision::Queue { eta_ms } = decide(true, delay, slack, CLOCK - lag) else {
                    panic!("a loosening with a delay queues");
                };
                assert!(eta_ms >= CLOCK + delay, "{slack} {delay} {lag}");
                assert_eq!(due(eta_ms, CLOCK), Err(RiskError::ChangeNotDue));
                assert_eq!(due(eta_ms, CLOCK + delay - 1), Err(RiskError::ChangeNotDue));
            }
            // The oldest accepted claim is due exactly one delay after the queueing block.
            let Decision::Queue { eta_ms } = decide(true, delay, slack, CLOCK - slack) else {
                panic!("a loosening with a delay queues");
            };
            assert_eq!(eta_ms, CLOCK + delay);
        }
    }

    #[test]
    fn due_refuses_before_eta() {
        assert_eq!(due(10, 9), Err(RiskError::ChangeNotDue));
        assert_eq!(due(10, 10), Ok(()));
        assert_eq!(due(10, 11), Ok(()));
    }

    #[test]
    fn config_change_indices_are_fixed() {
        let engine = ConfigChange::Engine(Box::new(EngineChange {
            params: EngineParamsArgs::defaults_for_tests(),
            ref_oracle: None,
            ext: EngineExtArgs::legacy(),
        }));
        let slack = ConfigChange::Slack {
            slack_ms: 1,
            clock_granularity_ms: 2,
        };
        let level = ConfigChange::PauseLevel { level: 3 };
        for (change, index) in [(engine, 0), (slack, 1), (level, 2)] {
            let bytes = borsh::to_vec(&change).expect("encodes");
            assert_eq!(bytes.first(), Some(&index), "{change:?}");
            assert_eq!(
                borsh::from_slice::<ConfigChange>(&bytes).expect("decodes"),
                change
            );
        }
        let pending = PendingConfigChange {
            change: ConfigChange::PauseLevel { level: 1 },
            eta_ms: 0x0102_0304_0506_0708,
        };
        let bytes = borsh::to_vec(&pending).expect("encodes");
        assert_eq!(bytes, [2, 1, 8, 7, 6, 5, 4, 3, 2, 1]);
    }

    /// `ConfigExt.pending_change` is appended last in `ConfigExt`, and a config holding a queued
    /// change round-trips.
    #[test]
    fn the_config_slot_round_trips_last_in_the_ext() {
        let c = config_with_pending();
        assert_eq!(
            crate::state::ConfigState::decode(&c.encode()),
            Some(c.clone())
        );
        let empty = ConfigExt::new(EngineExtArgs::legacy());
        assert_eq!(empty.pending_change, None);
        let held = ConfigExt {
            pending_change: c.ext.pending_change.clone(),
            ..empty.clone()
        };
        let slot = borsh::to_vec(&c.ext.pending_change).expect("encodes");
        assert!(borsh::to_vec(&held).expect("encodes").ends_with(&slot));
        assert_eq!(borsh::to_vec(&empty).expect("encodes").last(), Some(&0));
    }

    #[test]
    fn only_a_ref_price_step_is_no_change() {
        let base = EngineChange {
            params: EngineParamsArgs::defaults_for_tests(),
            ref_oracle: None,
            ext: EngineExtArgs::legacy(),
        };
        let priced = EngineChange {
            params: EngineParamsArgs {
                protocol_token_ref_price: 7,
                ..base.params.clone()
            },
            ..base.clone()
        };
        assert!(changes_nothing_but_the_ref_price(&base, &base));
        assert!(changes_nothing_but_the_ref_price(&base, &priced));
        let capped = EngineChange {
            params: EngineParamsArgs {
                global_cap: 1,
                ..priced.params.clone()
            },
            ..priced
        };
        assert!(!changes_nothing_but_the_ref_price(&base, &capped));
    }
}
