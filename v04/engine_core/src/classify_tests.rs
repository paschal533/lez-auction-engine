//! The classification tests of [`super`]: one row per field of every args struct, the exempt
//! reference price, the zero-is-infinity caps, the schedule, slack and level rules, and the
//! round trip of the stored values.

use super::*;
use crate::state::{SchedulePointRec, SystemParamsRec, fixtures, recs_from_schedule};

type Edit<C> = fn(&mut C);

/// The change from `base` edited by `from` to `base` edited by `to`.
struct Case<C> {
    from: Edit<C>,
    to: Edit<C>,
}

/// One field: every `loosen` case is a loosening, no `tighten` case is.
struct Row<C> {
    name: &'static str,
    loosen: Vec<Case<C>>,
    tighten: Vec<Case<C>>,
}

fn keep<C>(_: &mut C) {}

fn e(to: Edit<EngineChange>) -> Case<EngineChange> {
    Case { from: keep, to }
}

fn e2(from: Edit<EngineChange>, to: Edit<EngineChange>) -> Case<EngineChange> {
    Case { from, to }
}

fn k(to: Edit<CollateralChange>) -> Case<CollateralChange> {
    Case { from: keep, to }
}

fn k2(from: Edit<CollateralChange>, to: Edit<CollateralChange>) -> Case<CollateralChange> {
    Case { from, to }
}

fn row<C>(name: &'static str, loosen: Vec<Case<C>>, tighten: Vec<Case<C>>) -> Row<C> {
    Row {
        name,
        loosen,
        tighten,
    }
}

fn engine_base() -> EngineChange {
    EngineChange {
        params: EngineParamsArgs::defaults_for_tests(),
        ref_oracle: None,
        ext: EngineExtArgs::recommended_for(5_000),
    }
}

fn collateral_base() -> CollateralChange {
    CollateralChange {
        args: CollateralArgs::defaults_for_tests(),
        risk: RiskArgs::recommended(),
    }
}

fn pair<C: Clone>(base: &C, case: &Case<C>) -> (C, C) {
    let mut old = base.clone();
    (case.from)(&mut old);
    let mut new = base.clone();
    (case.to)(&mut new);
    (old, new)
}

fn check<C: Clone + PartialEq + core::fmt::Debug>(
    base: &C,
    rows: &[Row<C>],
    loosens: fn(&C, &C) -> bool,
) {
    for Row {
        name,
        loosen,
        tighten,
    } in rows
    {
        assert!(!loosen.is_empty(), "{name} has a loosening case");
        for case in loosen {
            let (old, new) = pair(base, case);
            assert_ne!(old, new, "{name} loosening changes the field");
            assert!(loosens(&old, &new), "{name} loosening");
            assert!(!loosens(&old, &old), "{name} unchanged");
        }
        for case in tighten {
            let (old, new) = pair(base, case);
            assert_ne!(old, new, "{name} tightening changes the field");
            assert!(!loosens(&old, &new), "{name} tightening");
        }
    }
    let mut names: Vec<&str> = rows.iter().map(|r| r.name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), rows.len(), "one row per field");
}

/// Every field of `EngineParamsArgs` (but the exempt `protocol_token_ref_price`), the
/// reference-oracle actor and every field of `EngineExtArgs`.
#[expect(clippy::too_many_lines, reason = "one row per field")]
fn engine_rows() -> Vec<Row<EngineChange>> {
    vec![
        // Lower tightens.
        row(
            "global_cap",
            vec![e(|c| c.params.global_cap = 10_000_001)],
            vec![e(|c| c.params.global_cap = 9_999_999)],
        ),
        row(
            "bad_debt_freeze_threshold",
            vec![e(|c| c.params.bad_debt_freeze_threshold = 1_001)],
            vec![e(|c| c.params.bad_debt_freeze_threshold = 999)],
        ),
        row(
            "max_mint_per_auction",
            vec![e(|c| c.params.max_mint_per_auction = 5_001)],
            vec![e(|c| c.params.max_mint_per_auction = 4_999)],
        ),
        // 0 = ∞.
        row(
            "mint_bucket_cap",
            vec![
                e(|c| c.ext.mint_bucket_cap = 30_000),
                e(|c| c.ext.mint_bucket_cap = 0),
            ],
            vec![
                e(|c| c.ext.mint_bucket_cap = 10_000),
                e2(|c| c.ext.mint_bucket_cap = 0, |c| c.ext.mint_bucket_cap = 1),
            ],
        ),
        // Raise tightens.
        row(
            "debt_relist_delay_ms",
            vec![e(|c| c.ext.debt_relist_delay_ms = 300_000)],
            vec![e(|c| c.ext.debt_relist_delay_ms = 900_000)],
        ),
        row(
            "mint_bucket_period_ms",
            vec![e(|c| c.ext.mint_bucket_period_ms = 3_600_000)],
            vec![e(|c| c.ext.mint_bucket_period_ms = 172_800_000)],
        ),
        row(
            "loosen_delay_ms",
            vec![e(|c| c.ext.loosen_delay_ms = 0)],
            vec![e(|c| c.ext.loosen_delay_ms = 172_800_000)],
        ),
        // False to true tightens.
        row(
            "freeze_on_bad_debt",
            vec![e2(
                |c| c.params.freeze_on_bad_debt = true,
                |c| c.params.freeze_on_bad_debt = false,
            )],
            vec![e2(
                |c| c.params.freeze_on_bad_debt = false,
                |c| c.params.freeze_on_bad_debt = true,
            )],
        ),
        // Always delayed (the spec table).
        row(
            "protocol_token_enabled",
            vec![
                e(|c| c.params.protocol_token_enabled = true),
                e2(
                    |c| c.params.protocol_token_enabled = true,
                    |c| c.params.protocol_token_enabled = false,
                ),
            ],
            vec![],
        ),
        row(
            "ref_oracle_enabled",
            vec![
                e(|c| c.params.ref_oracle_enabled = true),
                e2(
                    |c| c.params.ref_oracle_enabled = true,
                    |c| c.params.ref_oracle_enabled = false,
                ),
            ],
            vec![],
        ),
        row(
            "ref_oracle",
            vec![
                e(|c| c.ref_oracle = Some(fixtures::actor(30, 31))),
                e2(
                    |c| c.ref_oracle = Some(fixtures::actor(30, 31)),
                    |c| {
                        c.ref_oracle = None;
                    },
                ),
                e2(
                    |c| c.ref_oracle = Some(fixtures::actor(30, 31)),
                    |c| {
                        c.ref_oracle = Some(fixtures::actor(32, 31));
                    },
                ),
            ],
            vec![],
        ),
        row(
            "surplus_buffer_target",
            vec![
                e(|c| c.params.surplus_buffer_target = 2_000),
                e(|c| c.params.surplus_buffer_target = 500),
            ],
            vec![],
        ),
        row(
            "surplus_lot",
            vec![
                e(|c| c.params.surplus_lot = 600),
                e(|c| c.params.surplus_lot = 400),
            ],
            vec![],
        ),
        row(
            "surplus_delay_ms",
            vec![
                e(|c| c.params.surplus_delay_ms = 1_000),
                e2(
                    |c| c.params.surplus_delay_ms = 1_000,
                    |c| {
                        c.params.surplus_delay_ms = 0;
                    },
                ),
            ],
            vec![],
        ),
        row(
            "surplus_premium_bps",
            vec![
                e(|c| c.params.surplus_premium_bps = 600),
                e(|c| c.params.surplus_premium_bps = 400),
            ],
            vec![],
        ),
        row(
            "surplus_max_discount_bps",
            vec![
                e(|c| c.params.surplus_max_discount_bps = 2_500),
                e(|c| c.params.surplus_max_discount_bps = 1_500),
            ],
            vec![],
        ),
        row(
            "debt_lot",
            vec![
                e(|c| c.params.debt_lot = 600),
                e(|c| c.params.debt_lot = 400),
            ],
            vec![],
        ),
        row(
            "debt_initial_discount_bps",
            vec![
                e(|c| c.params.debt_initial_discount_bps = 100),
                e2(
                    |c| c.params.debt_initial_discount_bps = 100,
                    |c| {
                        c.params.debt_initial_discount_bps = 0;
                    },
                ),
            ],
            vec![],
        ),
        row(
            "debt_growth",
            vec![
                e(|c| c.params.debt_growth = vec![0, 0, 1_000, 2_000]),
                e(|c| c.params.debt_growth = vec![0, 0, 1_000, 4_000]),
            ],
            vec![],
        ),
        row(
            "surplus_decay",
            vec![
                e(|c| c.params.surplus_decay = vec![0, 0, 1_000, 2_000]),
                e(|c| c.params.surplus_decay = vec![0, 0, 1_000, 3_000]),
            ],
            vec![],
        ),
        row(
            "min_take",
            vec![e(|c| c.params.min_take = 20), e(|c| c.params.min_take = 5)],
            vec![],
        ),
        row(
            "system_ttl_ms",
            vec![
                e(|c| c.params.system_ttl_ms = 7_200_000),
                e(|c| c.params.system_ttl_ms = 28_800_000),
            ],
            vec![],
        ),
        row(
            "ref_scale",
            vec![
                e(|c| c.ext.ref_scale = 1),
                e2(|c| c.ext.ref_scale = 1, |c| c.ext.ref_scale = 0),
            ],
            vec![],
        ),
        // Always delayed although the spec table tightens one direction: each of these can
        // pin the reference price to the admin price at once, which is what disabling the
        // (always delayed) reference oracle does (task-3 report).
        row(
            "ref_oracle_max_age_ms",
            vec![
                e(|c| c.params.ref_oracle_max_age_ms = 1_800_000),
                e(|c| c.params.ref_oracle_max_age_ms = 7_200_000),
            ],
            vec![],
        ),
        row(
            "ref_conf_bps",
            vec![
                e(|c| c.ext.ref_conf_bps = 500),
                e(|c| c.ext.ref_conf_bps = 1_001),
            ],
            vec![],
        ),
        row(
            "ref_clamp_bps",
            vec![
                e(|c| c.ext.ref_clamp_bps = 1_000),
                e(|c| c.ext.ref_clamp_bps = 3_000),
            ],
            vec![],
        ),
        row(
            "ref_sanity_lo_bps",
            vec![
                e(|c| c.ext.ref_sanity_lo_bps = 6_000),
                e(|c| c.ext.ref_sanity_lo_bps = 4_000),
            ],
            vec![],
        ),
        row(
            "ref_sanity_hi_bps",
            vec![
                e(|c| c.ext.ref_sanity_hi_bps = 15_000),
                e(|c| c.ext.ref_sanity_hi_bps = 25_000),
            ],
            vec![],
        ),
    ]
}

/// Every field of `CollateralArgs` and of `RiskArgs`.
#[expect(clippy::too_many_lines, reason = "one row per field")]
fn collateral_rows() -> Vec<Row<CollateralChange>> {
    vec![
        // Lower tightens.
        row(
            "max_conf_bps",
            vec![k(|c| c.args.max_conf_bps = 200)],
            vec![k(|c| c.args.max_conf_bps = 50)],
        ),
        row(
            "band_hi_bps",
            vec![k(|c| c.args.band_hi_bps = 12_000)],
            vec![k(|c| c.args.band_hi_bps = 10_500)],
        ),
        row(
            "tip",
            vec![k(|c| c.args.tip = 6)],
            vec![k(|c| c.args.tip = 4)],
        ),
        row(
            "chip_bps",
            vec![k(|c| c.args.chip_bps = 20)],
            vec![k(|c| c.args.chip_bps = 5)],
        ),
        row(
            "reward_cap",
            vec![k(|c| c.args.reward_cap = 60)],
            vec![k(|c| c.args.reward_cap = 40)],
        ),
        row(
            "type_cap",
            vec![k(|c| c.args.type_cap = 6_000_000)],
            vec![k(|c| c.args.type_cap = 4_000_000)],
        ),
        row(
            "stale_bid_max_age_ms",
            vec![k(|c| c.risk.stale_bid_max_age_ms = 7_200_000)],
            vec![
                k(|c| c.risk.stale_bid_max_age_ms = 1_800_000),
                k(|c| c.risk.stale_bid_max_age_ms = 0),
            ],
        ),
        row(
            "grace_min_gap_ms",
            vec![k(|c| c.risk.grace_min_gap_ms = 900_000)],
            vec![k(|c| c.risk.grace_min_gap_ms = 300_000)],
        ),
        row(
            "sanity_hi_bps",
            vec![k(|c| c.risk.sanity_hi_bps = 25_000)],
            vec![k(|c| c.risk.sanity_hi_bps = 15_000)],
        ),
        // 0 = ∞.
        row(
            "max_spot_twap_dev_bps",
            vec![
                k(|c| c.risk.max_spot_twap_dev_bps = 3_000),
                k(|c| c.risk.max_spot_twap_dev_bps = 0),
            ],
            vec![
                k(|c| c.risk.max_spot_twap_dev_bps = 1_000),
                k2(
                    |c| c.risk.max_spot_twap_dev_bps = 0,
                    |c| {
                        c.risk.max_spot_twap_dev_bps = 5_000;
                    },
                ),
            ],
        ),
        row(
            "max_liquidation_debt",
            vec![
                k2(
                    |c| c.risk.max_liquidation_debt = 1_000,
                    |c| {
                        c.risk.max_liquidation_debt = 0;
                    },
                ),
                k2(
                    |c| c.risk.max_liquidation_debt = 1_000,
                    |c| {
                        c.risk.max_liquidation_debt = 2_000;
                    },
                ),
            ],
            vec![
                k(|c| c.risk.max_liquidation_debt = 1_000),
                k2(
                    |c| c.risk.max_liquidation_debt = 1_000,
                    |c| {
                        c.risk.max_liquidation_debt = 500;
                    },
                ),
            ],
        ),
        // Raise tightens.
        row(
            "sanity_lo_bps",
            vec![k(|c| c.risk.sanity_lo_bps = 4_000)],
            vec![k(|c| c.risk.sanity_lo_bps = 6_000)],
        ),
        row(
            "grace_ms",
            vec![k(|c| c.risk.grace_ms = 900_000)],
            vec![k(|c| c.risk.grace_ms = 3_600_000)],
        ),
        // False to true tightens.
        row(
            "admin_paused",
            vec![k2(
                |c| c.args.admin_paused = true,
                |c| c.args.admin_paused = false,
            )],
            vec![k(|c| c.args.admin_paused = true)],
        ),
        // Schedule: same times, each discount <= old.
        row(
            "schedule",
            vec![
                k(|c| c.args.schedule = vec![0, 250, 2_700_000, 1_000]),
                k(|c| c.args.schedule = vec![0, 200, 2_600_000, 1_000]),
                k(|c| c.args.schedule = vec![0, 200]),
            ],
            vec![
                k(|c| c.args.schedule = vec![0, 150, 2_700_000, 1_000]),
                k(|c| c.args.schedule = vec![0, 200, 2_700_000, 900]),
            ],
        ),
        // Always delayed (the spec table).
        row(
            "oracle_scale",
            vec![
                k(|c| c.args.oracle_scale = 1),
                k2(|c| c.args.oracle_scale = 1, |c| c.args.oracle_scale = 0),
            ],
            vec![],
        ),
        row(
            "penalty_bps",
            vec![
                k(|c| c.args.penalty_bps = 1_500),
                k(|c| c.args.penalty_bps = 500),
            ],
            vec![],
        ),
        row(
            "debt_floor",
            vec![
                k(|c| c.args.debt_floor = 200),
                k(|c| c.args.debt_floor = 50),
            ],
            vec![],
        ),
        row(
            "min_bid",
            vec![k(|c| c.args.min_bid = 50), k(|c| c.args.min_bid = 10)],
            vec![],
        ),
        row(
            "twap_window_ms",
            vec![
                k(|c| c.risk.twap_window_ms = 900_000),
                k(|c| c.risk.twap_window_ms = 3_600_000),
            ],
            vec![],
        ),
        row(
            "twap_min_spacing_ms",
            vec![
                k(|c| c.risk.twap_min_spacing_ms = 150_000),
                k(|c| c.risk.twap_min_spacing_ms = 600_000),
            ],
            vec![],
        ),
        row(
            "feed_min_raw",
            vec![
                k(|c| c.risk.feed_min_raw = 1),
                k2(|c| c.risk.feed_min_raw = 1, |c| c.risk.feed_min_raw = 0),
            ],
            vec![],
        ),
        row(
            "feed_max_raw",
            vec![
                k(|c| c.risk.feed_max_raw = 1_000_000),
                k2(
                    |c| c.risk.feed_max_raw = 1_000_000,
                    |c| {
                        c.risk.feed_max_raw = u128::MAX;
                    },
                ),
            ],
            vec![],
        ),
        row(
            "health_slope_bps",
            vec![
                k(|c| c.risk.health_slope_bps = 5_000),
                k(|c| c.risk.health_slope_bps = 20_000),
            ],
            vec![],
        ),
        row(
            "health_floor_bps",
            vec![
                k(|c| c.risk.health_floor_bps = 250),
                k(|c| c.risk.health_floor_bps = 1_000),
            ],
            vec![],
        ),
        // Always delayed although the spec table tightens one direction (task-3 report):
        // a higher `band_lo_bps` raises the floor of `band(x) = clamp(x, R·lo, R·hi)`, a
        // payout; a lower `max_oracle_age_ms` (TWAP gap rule) or a higher `twap_min_obs` can
        // make the TWAP unavailable, which drops the live bid's anchor at once, as the
        // delayed `max_spot_twap_dev_bps = 0` does.
        row(
            "band_lo_bps",
            vec![
                k(|c| c.args.band_lo_bps = 9_500),
                k(|c| c.args.band_lo_bps = 8_500),
            ],
            vec![],
        ),
        row(
            "max_oracle_age_ms",
            vec![
                k(|c| c.args.max_oracle_age_ms = 1_800_000),
                k(|c| c.args.max_oracle_age_ms = 7_200_000),
            ],
            vec![],
        ),
        row(
            "twap_min_obs",
            vec![
                k(|c| c.risk.twap_min_obs = 4),
                k(|c| c.risk.twap_min_obs = 2),
            ],
            vec![],
        ),
    ]
}

#[test]
fn ref_price_is_exempt_both_ways() {
    let base = engine_base();
    for price in [
        base.params.protocol_token_ref_price.saturating_mul(2),
        base.params
            .protocol_token_ref_price
            .checked_div(2)
            .expect("nonzero divisor"),
    ] {
        let new = EngineChange {
            params: EngineParamsArgs {
                protocol_token_ref_price: price,
                ..base.params.clone()
            },
            ..base.clone()
        };
        assert_ne!(new, base);
        assert!(!engine_change_loosens(&base, &new), "{price}");
    }
}

#[test]
fn zero_is_infinity_for_the_three_caps() {
    let with_cap = |cap: u128| EngineChange {
        ext: EngineExtArgs {
            mint_bucket_cap: cap,
            ..engine_base().ext
        },
        ..engine_base()
    };
    assert!(!engine_change_loosens(&with_cap(0), &with_cap(1)));
    assert!(engine_change_loosens(&with_cap(1), &with_cap(0)));
    let with_risk = |dev: u16, debt: u128| CollateralChange {
        risk: RiskArgs {
            max_spot_twap_dev_bps: dev,
            max_liquidation_debt: debt,
            ..RiskArgs::recommended()
        },
        ..collateral_base()
    };
    assert!(!collateral_change_loosens(
        &with_risk(0, 0),
        &with_risk(1, 0)
    ));
    assert!(collateral_change_loosens(
        &with_risk(1, 0),
        &with_risk(0, 0)
    ));
    assert!(!collateral_change_loosens(
        &with_risk(0, 0),
        &with_risk(0, 1)
    ));
    assert!(collateral_change_loosens(
        &with_risk(0, 1),
        &with_risk(0, 0)
    ));
}

#[test]
fn schedule_rule() {
    let with = |schedule: Vec<u32>| CollateralChange {
        args: CollateralArgs {
            schedule,
            ..CollateralArgs::defaults_for_tests()
        },
        ..collateral_base()
    };
    let old = with(vec![0, 200, 2_700_000, 1_000]);
    let loosens = |s: Vec<u32>| collateral_change_loosens(&old, &with(s));
    assert!(!loosens(vec![0, 150, 2_700_000, 1_000]));
    assert!(loosens(vec![0, 250, 2_700_000, 1_000]));
    assert!(loosens(vec![0, 200, 2_600_000, 1_000]));
    assert!(loosens(vec![0, 200]));
    assert!(!loosens(vec![0, 200, 2_700_000, 1_000]));
}

#[test]
fn slack_and_level_rules() {
    assert!(!slack_change_loosens((6_000, 1), (5_000, 1)));
    assert!(slack_change_loosens((6_000, 1), (7_000, 1)));
    assert!(slack_change_loosens((6_000, 2), (6_000, 1)));
    assert!(!slack_change_loosens((6_000, 1), (6_000, 2)));
    assert!(!slack_change_loosens((6_000, 1), (6_000, 1)));
    assert!(level_change_loosens(2, 1));
    assert!(!level_change_loosens(1, 2));
    assert!(!level_change_loosens(2, 2));
}

#[test]
fn rebuilt_current_values_classify_as_unchanged() {
    let c = fixtures::config();
    let change = c.engine_change();
    assert!(!engine_change_loosens(&change, &c.engine_change()));
    assert_eq!(change.ref_oracle, c.protocol_token_oracle);
    assert_eq!(change.ext, c.ext.engine);
    assert!(change.params.protocol_token_enabled);
    assert!(!change.params.ref_oracle_enabled);
    let system = change
        .params
        .validate()
        .expect("the rebuilt params validate");
    assert_eq!(SystemParamsRec::from_core(&system), c.system);

    // The guest's `on_configure` field mapping from validated `CollateralArgs`.
    let args = CollateralArgs::defaults_for_tests();
    let (params, feed) = args.validate(u128::MAX).expect("valid args");
    let coll = CollateralState {
        oracle_scale: args.oracle_scale,
        max_oracle_age_ms: feed.max_age_ms,
        max_conf_bps: feed.max_conf_bps,
        band_lo_bps: feed.band_lo_bps,
        band_hi_bps: feed.band_hi_bps,
        penalty_bps: params.penalty_bps,
        tip: params.tip,
        chip_bps: params.chip_bps,
        reward_cap: params.reward_cap,
        debt_floor: params.debt_floor,
        min_bid: params.min_bid,
        type_cap: args.type_cap,
        schedule: recs_from_schedule(&params.schedule),
        admin_paused: args.admin_paused,
        ..fixtures::coll()
    };
    let rebuilt = coll.collateral_change();
    assert_eq!(rebuilt.args, args);
    assert_eq!(rebuilt.risk, coll.ext.risk);
    assert!(!collateral_change_loosens(
        &rebuilt,
        &coll.collateral_change()
    ));
}

#[test]
fn words_from_recs_saturates_a_time_past_u32() {
    let recs = [
        SchedulePointRec {
            elapsed_ms: 7,
            discount_bps: 300,
        },
        SchedulePointRec {
            elapsed_ms: u64::from(u32::MAX).checked_add(1).expect("fits"),
            discount_bps: 400,
        },
    ];
    assert_eq!(words_from_recs(&recs), vec![7, 300, u32::MAX, 400]);
}

#[test]
fn classification_covers_every_field() {
    let engine = engine_rows();
    // 19 `EngineParamsArgs` fields less the exempt reference price, the reference-oracle
    // actor, 9 `EngineExtArgs` fields.
    assert_eq!(engine.len(), 18 + 1 + 9);
    check(&engine_base(), &engine, engine_change_loosens);
    let collateral = collateral_rows();
    // 14 `CollateralArgs` fields, 14 `RiskArgs` fields.
    assert_eq!(collateral.len(), 14 + 14);
    check(&collateral_base(), &collateral, collateral_change_loosens);
}

#[test]
fn a_change_tightening_one_field_and_loosening_another_loosens() {
    let old = engine_base();
    let mut tight = old.clone();
    tight.params.global_cap = 9_999_999;
    let mut loose = old.clone();
    loose.ext.mint_bucket_cap = 30_000;
    let mut mixed = tight.clone();
    mixed.ext.mint_bucket_cap = 30_000;
    assert!(!engine_change_loosens(&old, &tight), "the tightening half");
    assert!(engine_change_loosens(&old, &loose), "the loosening half");
    assert!(engine_change_loosens(&old, &mixed), "together they loosen");

    let old = collateral_base();
    let mut tight = old.clone();
    tight.args.tip = 4;
    let mut loose = old.clone();
    loose.args.max_oracle_age_ms = 7_200_000;
    let mut mixed = tight.clone();
    mixed.args.max_oracle_age_ms = 7_200_000;
    assert!(!collateral_change_loosens(&old, &tight));
    assert!(collateral_change_loosens(&old, &loose));
    assert!(collateral_change_loosens(&old, &mixed));
}
