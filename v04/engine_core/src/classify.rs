//! Tighten now, loosen after a delay (spec §3.8, ADR-081): whether an admin change only tightens
//! the engine (applies at once) or loosens it in any way (waits `loosen_delay_ms`).
//!
//! Every args struct is destructured without `..`, both sides, so a field added later does not
//! compile until it is classified here. `protocol_token_ref_price` is exempt both ways (the
//! ADR-031 step bounds one change, not the drift over time; ADR-081 records that as accepted).
//! Three fields depart from the spec table, each to "always delayed when changed", and are marked
//! `DEPARTURE`: `max_oracle_age_ms`, `twap_min_obs` and `band_lo_bps`. The five reference-feed
//! limits (`ref_oracle_max_age_ms`, `ref_conf_bps`, `ref_clamp_bps`, `ref_sanity_lo_bps`,
//! `ref_sanity_hi_bps`) follow the table: delaying their tightening too would add nothing, since
//! the exempt reference price already lets the admin key set the price basis at once.

use auction_engine_params::args::{CollateralArgs, EngineParamsArgs};
use borsh::{BorshDeserialize, BorshSerialize};
use lee_core::account::Actor;
use risk_core::{
    EngineExtArgs, RiskArgs,
    loosen::{
        loosens_if_changed as changed, loosens_if_lowered as lowered, loosens_if_raised as raised,
        loosens_if_raised_zero_inf as raised_zero_inf, loosens_if_turned_off as turned_off,
        schedule_loosens,
    },
};

use crate::state::{CollateralState, ConfigState, words_from_recs};

/// A whole `SetEngineParams` as one value: the args, the reference-oracle slot and the engine
/// extension.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct EngineChange {
    pub params: EngineParamsArgs,
    pub ref_oracle: Option<Actor>,
    pub ext: EngineExtArgs,
}

/// A whole `SetCollateral` as one value: the args and the type's risk parameters.
#[derive(Debug, Clone, PartialEq, Eq, BorshSerialize, BorshDeserialize)]
pub struct CollateralChange {
    pub args: CollateralArgs,
    pub risk: RiskArgs,
}

impl ConfigState {
    /// The config's current values as the `SetEngineParams` that would set them (the
    /// comparison base of a new change).
    #[must_use]
    pub fn engine_change(&self) -> EngineChange {
        let s = &self.system;
        EngineChange {
            params: EngineParamsArgs {
                global_cap: self.global_cap,
                freeze_on_bad_debt: self.freeze_on_bad_debt,
                bad_debt_freeze_threshold: self.bad_debt_freeze_threshold,
                protocol_token_enabled: self.protocol_token.is_some(),
                protocol_token_ref_price: self.protocol_token_ref_price,
                ref_oracle_enabled: self.protocol_token_oracle.is_some(),
                ref_oracle_max_age_ms: self.ref_oracle_max_age_ms,
                surplus_buffer_target: s.surplus_buffer_target,
                surplus_lot: s.surplus_lot,
                surplus_delay_ms: s.surplus_delay_ms,
                surplus_premium_bps: u32::from(s.surplus_premium_bps),
                surplus_max_discount_bps: u32::from(s.surplus_max_discount_bps),
                debt_lot: s.debt_lot,
                debt_initial_discount_bps: u32::from(s.debt_initial_discount_bps),
                debt_growth: words_from_recs(&s.debt_growth),
                surplus_decay: words_from_recs(&s.surplus_decay),
                max_mint_per_auction: s.max_mint_per_auction,
                min_take: s.min_take,
                system_ttl_ms: s.system_ttl_ms,
            },
            ref_oracle: self.protocol_token_oracle,
            ext: self.ext.engine,
        }
    }
}

impl CollateralState {
    /// The type's current values as the `SetCollateral` that would set them.
    #[must_use]
    pub fn collateral_change(&self) -> CollateralChange {
        CollateralChange {
            args: CollateralArgs {
                oracle_scale: self.oracle_scale,
                max_oracle_age_ms: self.max_oracle_age_ms,
                max_conf_bps: u32::from(self.max_conf_bps),
                band_lo_bps: u32::from(self.band_lo_bps),
                band_hi_bps: u32::from(self.band_hi_bps),
                penalty_bps: u32::from(self.penalty_bps),
                tip: self.tip,
                chip_bps: u32::from(self.chip_bps),
                reward_cap: self.reward_cap,
                debt_floor: self.debt_floor,
                min_bid: self.min_bid,
                type_cap: self.type_cap,
                schedule: words_from_recs(&self.schedule),
                admin_paused: self.admin_paused,
            },
            risk: self.ext.risk,
        }
    }
}

/// Whether the engine change `old -> new` loosens anything.
#[must_use]
pub fn engine_change_loosens(old: &EngineChange, new: &EngineChange) -> bool {
    let EngineChange {
        params,
        ref_oracle,
        ext,
    } = old;
    let EngineChange {
        params: n_params,
        ref_oracle: n_ref_oracle,
        ext: n_ext,
    } = new;
    params_loosen(params, n_params) || changed(ref_oracle, n_ref_oracle) || ext_loosen(ext, n_ext)
}

/// Whether the collateral change `old -> new` loosens anything.
#[must_use]
pub fn collateral_change_loosens(old: &CollateralChange, new: &CollateralChange) -> bool {
    let CollateralChange { args, risk } = old;
    let CollateralChange {
        args: n_args,
        risk: n_risk,
    } = new;
    collateral_loosen(args, n_args) || risk_loosen(risk, n_risk)
}

/// `SetSlack` as `(slack_ms, clock_granularity_ms)`: a wider slack loosens; a finer granularity
/// loosens (a coarser reading accepts fewer claims, `risk_core::clock`).
#[must_use]
pub fn slack_change_loosens(old: (u64, u64), new: (u64, u64)) -> bool {
    let ((slack, granularity), (n_slack, n_granularity)) = (old, new);
    raised(slack, n_slack) || lowered(granularity, n_granularity)
}

/// The system pause level: lowering it loosens.
#[must_use]
pub fn level_change_loosens(old: u8, new: u8) -> bool {
    lowered(old, new)
}

fn params_loosen(old: &EngineParamsArgs, new: &EngineParamsArgs) -> bool {
    let EngineParamsArgs {
        global_cap,
        freeze_on_bad_debt,
        bad_debt_freeze_threshold,
        protocol_token_enabled,
        protocol_token_ref_price: _,
        ref_oracle_enabled,
        ref_oracle_max_age_ms,
        surplus_buffer_target,
        surplus_lot,
        surplus_delay_ms,
        surplus_premium_bps,
        surplus_max_discount_bps,
        debt_lot,
        debt_initial_discount_bps,
        debt_growth,
        surplus_decay,
        max_mint_per_auction,
        min_take,
        system_ttl_ms,
    } = old;
    let EngineParamsArgs {
        global_cap: n_global_cap,
        freeze_on_bad_debt: n_freeze_on_bad_debt,
        bad_debt_freeze_threshold: n_bad_debt_freeze_threshold,
        protocol_token_enabled: n_protocol_token_enabled,
        protocol_token_ref_price: _,
        ref_oracle_enabled: n_ref_oracle_enabled,
        ref_oracle_max_age_ms: n_ref_oracle_max_age_ms,
        surplus_buffer_target: n_surplus_buffer_target,
        surplus_lot: n_surplus_lot,
        surplus_delay_ms: n_surplus_delay_ms,
        surplus_premium_bps: n_surplus_premium_bps,
        surplus_max_discount_bps: n_surplus_max_discount_bps,
        debt_lot: n_debt_lot,
        debt_initial_discount_bps: n_debt_initial_discount_bps,
        debt_growth: n_debt_growth,
        surplus_decay: n_surplus_decay,
        max_mint_per_auction: n_max_mint_per_auction,
        min_take: n_min_take,
        system_ttl_ms: n_system_ttl_ms,
    } = new;
    raised(global_cap, n_global_cap)
        || turned_off(*freeze_on_bad_debt, *n_freeze_on_bad_debt)
        || raised(bad_debt_freeze_threshold, n_bad_debt_freeze_threshold)
        || changed(protocol_token_enabled, n_protocol_token_enabled)
        || changed(ref_oracle_enabled, n_ref_oracle_enabled)
        || raised(ref_oracle_max_age_ms, n_ref_oracle_max_age_ms)
        || changed(surplus_buffer_target, n_surplus_buffer_target)
        || changed(surplus_lot, n_surplus_lot)
        || changed(surplus_delay_ms, n_surplus_delay_ms)
        || changed(surplus_premium_bps, n_surplus_premium_bps)
        || changed(surplus_max_discount_bps, n_surplus_max_discount_bps)
        || changed(debt_lot, n_debt_lot)
        || changed(debt_initial_discount_bps, n_debt_initial_discount_bps)
        || changed(debt_growth, n_debt_growth)
        || changed(surplus_decay, n_surplus_decay)
        || raised(max_mint_per_auction, n_max_mint_per_auction)
        || changed(min_take, n_min_take)
        || changed(system_ttl_ms, n_system_ttl_ms)
}

fn ext_loosen(old: &EngineExtArgs, new: &EngineExtArgs) -> bool {
    let EngineExtArgs {
        ref_conf_bps,
        ref_clamp_bps,
        debt_relist_delay_ms,
        ref_sanity_lo_bps,
        ref_sanity_hi_bps,
        ref_scale,
        mint_bucket_cap,
        mint_bucket_period_ms,
        loosen_delay_ms,
    } = old;
    let EngineExtArgs {
        ref_conf_bps: n_ref_conf_bps,
        ref_clamp_bps: n_ref_clamp_bps,
        debt_relist_delay_ms: n_debt_relist_delay_ms,
        ref_sanity_lo_bps: n_ref_sanity_lo_bps,
        ref_sanity_hi_bps: n_ref_sanity_hi_bps,
        ref_scale: n_ref_scale,
        mint_bucket_cap: n_mint_bucket_cap,
        mint_bucket_period_ms: n_mint_bucket_period_ms,
        loosen_delay_ms: n_loosen_delay_ms,
    } = new;
    raised(ref_conf_bps, n_ref_conf_bps)
        || raised(ref_clamp_bps, n_ref_clamp_bps)
        || lowered(debt_relist_delay_ms, n_debt_relist_delay_ms)
        || lowered(ref_sanity_lo_bps, n_ref_sanity_lo_bps)
        || raised(ref_sanity_hi_bps, n_ref_sanity_hi_bps)
        || changed(ref_scale, n_ref_scale)
        || raised_zero_inf(*mint_bucket_cap, *n_mint_bucket_cap)
        || lowered(mint_bucket_period_ms, n_mint_bucket_period_ms)
        || lowered(loosen_delay_ms, n_loosen_delay_ms)
}

fn collateral_loosen(old: &CollateralArgs, new: &CollateralArgs) -> bool {
    let CollateralArgs {
        oracle_scale,
        max_oracle_age_ms,
        max_conf_bps,
        band_lo_bps,
        band_hi_bps,
        penalty_bps,
        tip,
        chip_bps,
        reward_cap,
        debt_floor,
        min_bid,
        type_cap,
        schedule,
        admin_paused,
    } = old;
    let CollateralArgs {
        oracle_scale: n_oracle_scale,
        max_oracle_age_ms: n_max_oracle_age_ms,
        max_conf_bps: n_max_conf_bps,
        band_lo_bps: n_band_lo_bps,
        band_hi_bps: n_band_hi_bps,
        penalty_bps: n_penalty_bps,
        tip: n_tip,
        chip_bps: n_chip_bps,
        reward_cap: n_reward_cap,
        debt_floor: n_debt_floor,
        min_bid: n_min_bid,
        type_cap: n_type_cap,
        schedule: n_schedule,
        admin_paused: n_admin_paused,
    } = new;
    changed(oracle_scale, n_oracle_scale)
        // DEPARTURE: a shorter age can break the TWAP (gap rule), dropping the bid anchor.
        || changed(max_oracle_age_ms, n_max_oracle_age_ms)
        || raised(max_conf_bps, n_max_conf_bps)
        // DEPARTURE: a higher lower edge raises the payout floor `R·lo` of `band(x)`.
        || changed(band_lo_bps, n_band_lo_bps)
        || raised(band_hi_bps, n_band_hi_bps)
        || changed(penalty_bps, n_penalty_bps)
        || raised(tip, n_tip)
        || raised(chip_bps, n_chip_bps)
        || raised(reward_cap, n_reward_cap)
        || changed(debt_floor, n_debt_floor)
        || changed(min_bid, n_min_bid)
        || raised(type_cap, n_type_cap)
        || schedule_loosens(schedule, n_schedule)
        || turned_off(*admin_paused, *n_admin_paused)
}

fn risk_loosen(old: &RiskArgs, new: &RiskArgs) -> bool {
    let RiskArgs {
        twap_window_ms,
        twap_min_spacing_ms,
        twap_min_obs,
        max_spot_twap_dev_bps,
        stale_bid_max_age_ms,
        sanity_lo_bps,
        sanity_hi_bps,
        feed_min_raw,
        feed_max_raw,
        grace_ms,
        grace_min_gap_ms,
        health_slope_bps,
        health_floor_bps,
        max_liquidation_debt,
    } = old;
    let RiskArgs {
        twap_window_ms: n_twap_window_ms,
        twap_min_spacing_ms: n_twap_min_spacing_ms,
        twap_min_obs: n_twap_min_obs,
        max_spot_twap_dev_bps: n_max_spot_twap_dev_bps,
        stale_bid_max_age_ms: n_stale_bid_max_age_ms,
        sanity_lo_bps: n_sanity_lo_bps,
        sanity_hi_bps: n_sanity_hi_bps,
        feed_min_raw: n_feed_min_raw,
        feed_max_raw: n_feed_max_raw,
        grace_ms: n_grace_ms,
        grace_min_gap_ms: n_grace_min_gap_ms,
        health_slope_bps: n_health_slope_bps,
        health_floor_bps: n_health_floor_bps,
        max_liquidation_debt: n_max_liquidation_debt,
    } = new;
    changed(twap_window_ms, n_twap_window_ms)
        || changed(twap_min_spacing_ms, n_twap_min_spacing_ms)
        // DEPARTURE: more required samples can make the TWAP unavailable, dropping the anchor.
        || changed(twap_min_obs, n_twap_min_obs)
        || raised_zero_inf(
            u128::from(*max_spot_twap_dev_bps),
            u128::from(*n_max_spot_twap_dev_bps),
        )
        || raised(stale_bid_max_age_ms, n_stale_bid_max_age_ms)
        || lowered(sanity_lo_bps, n_sanity_lo_bps)
        || raised(sanity_hi_bps, n_sanity_hi_bps)
        || changed(feed_min_raw, n_feed_min_raw)
        || changed(feed_max_raw, n_feed_max_raw)
        || lowered(grace_ms, n_grace_ms)
        || raised(grace_min_gap_ms, n_grace_min_gap_ms)
        || changed(health_slope_bps, n_health_slope_bps)
        || changed(health_floor_bps, n_health_floor_bps)
        || raised_zero_inf(*max_liquidation_debt, *n_max_liquidation_debt)
}

#[cfg(test)]
#[path = "classify_tests.rs"]
mod tests;
