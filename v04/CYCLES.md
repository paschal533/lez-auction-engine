# Cycles and fees per instruction

Since Plan 13 the workspace is on LEZ `v0.4.1` (`34782113`, ADR-085). The current figures are in "Plan 13
re-measure (LEZ v0.4.1, 2026-12-02)", "Plan 12 re-measure (2026-12-03)", "Plan 12: the `Liquidate`
budget and the states it gates (2026-12-04)", "Private holdings of the token (2026-12-08)" and "The engine on
upstream's token (2026-12-21)" at the end (the last has the latest figure of every row, measured after the engine
moved to upstream's token, ADR-091; the four before it are the engine on our own token); the sections before them
are the `v0.4.0-rc1` records, kept as measured.

Measured 2026-11-03 on LEZ `v0.4.0-rc1` (`1806e873`) and re-measured 2026-11-11 after Plan 9 (the
legacy preset: TWAP, breaker and D4 off) by `harness/tests/cycles.rs`
(`cargo test -p harness --test cycles -- --nocapture`; the shared helpers are in
`harness/src/cycles.rs`), which simulates each transaction with
`lee::simulate_public_transaction` right before it is sent. The transactions are the ones the other
tests send. Fresh holdings are granted by the token's `HOLDING` seed (ADR-062), so the only
admission evidence is the buffer holding's `Pda`, on a system op that reads that holding while its
account is absent (`StartDebt` below). On upstream's token (the last section) there are no holding PDAs and no row
carries admission evidence.

- **Gas cap:** 10,000,000 cycles per transaction (`max_gas_exec`, spike S8; on v0.4.1 `MAX_GAS_EXEC =
  2 * TARGET_GAS_EXEC` in `lez/programs/fee/core/src/market.rs`). The test asserts every row succeeds
  and stays below it. On v0.4.1 the most expensive row is `Liquidate` at a price of 2,000,000, 998,889
  (9.99 %, Plan 13 re-measure); after Plan 12, measured again after the token's private holdings, it is
  1,005,517 (10.06 %), and 1,048,426 (10.48 %) while a collateral change is queued ("Private holdings of the
  token"). On upstream's token (2026-12-21, the last section) the same two rows are 1,001,442 (10.01 %) and
  1,044,351 (10.44 %). On rc1 the most expensive measured instruction, `Liquidate` under the
  Tier 2 preset with a full ring, uses under 10% of it, at the price 0.5 (926,673) and at a price
  of 2,000,000 (933,428; Plan 11 re-measure, the rc1 column of the Plan 13 table; Plan 10's figures
  were 909,608 and 913,706, Plan 9's 884,567 and 888,662, see "Price and cost" in the Tier 2 section).
- **Gas limit:** the SDK simulates, then declares `ceil(cycles x 1.2)` (ADR-061): 20% headroom over
  the simulated cycles, still far below the cap for every row. A revert is charged its whole limit.
- **Executions** are counted from the message sequences: every message delivered in the
  transaction, replies included (a `ReadState` is two: the read and its `StateReply`; a token debit
  is three: the owner's token actor, its holding, then the credit or the definition's
  `SupplyDown`; on upstream's token, since 2026-12-21, a `Transfer` or a `Burn` is two, see the last section).
  The simulator reports cycles only.
- **Fee** is cycles x the base fee of 8. Storage bytes are charged separately at `base_fee_stor`
  and are not included. **Base fees move with demand:** the fee column is a snapshot, not a quote.

## Liquidation slice (Plan 5 rows, re-measured after ADR-062)

Scenario: collateral 500_000, debt 600_000, redemption price and oracle 0.5; `SettleEmpty` on a
3-unit lot whose whole seizure goes to the keeper reward.

| Instruction | Executions | Cycles (2026-11-11) | Fee at base fee 8 | 2026-11-03 | Delta |
|---|---|---|---|---|---|
| Init | 9 | 268,510 | 2,148,080 | 269,226 | -716 |
| SetCollateral | 11 | 321,027 | 2,568,216 | 325,765 | -4,738 |
| Liquidate | 29 | 845,645 | 6,765,160 | 839,357 | +6,288 |
| Bid (partial) | 15 | 410,776 | 3,286,208 | 407,700 | +3,076 |
| Bid (final) | 21 | 582,089 | 4,656,712 | 576,148 | +5,941 |
| ClaimLeftover | 6 | 137,873 | 1,102,984 | 136,440 | +1,433 |
| SettleEmpty | 6 | 212,506 | 1,700,048 | 208,291 | +4,215 |

Plan 9 delta (legacy preset, empty ring): no row gained an execution, and every row is within
6,300 cycles of its 2026-11-03 figure. Plan 9's TWAP terms, the feed check's confidence limit and
sanity bounds, `conf_bps`, the confidence edge, the TWAP anchor, the deviation test and the stale
cap and floored price use `risk_core::math::mul_div_floor`/`mul_div_ceil`, which give exactly
`auction_core::math`'s results but divide natively when the product fits a u128; the band clamp
(`auction_core::price::bid_price`) and the Q64x64 `to_ray` path still call the frozen
`mul_div_floor`. `auction_core`'s 128-step bit-serial division
costs thousands of cycles per call in the guest. Before that change the observing rows had grown
by 32,000-63,000 cycles. Plan 5 (2026-11-01) figures for the history: Init 7 / 178,715,
SetCollateral 11 / 309,596, Liquidate 27 / 772,287, Bid (partial) 13 / 363,522, Bid (final)
18 / 498,372, ClaimLeftover 5 / 109,917, SettleEmpty 6 / 190,764.

The ADR-062 proxy hop adds one execution per token debit: `Liquidate` +2, `Bid` (partial) +2,
`Bid` (final) +3, `ClaimLeftover` +1. Rows without a debit (`Init`, `SetCollateral`,
`SettleEmpty`) grew too: Plan 6's larger config and accounting states and message set (the system
parameters, the protocol token, the system scratch) cost more to decode and commit everywhere, so
the deltas are not all the hop. `Init` grew again with ADR-065: the host's `ReadState` and its reply are
two more executions and 52,655 more cycles than the 216,571 it cost before; the other rows are not
re-recorded for it. (Before Plan 9, re-measured on the Plan 6 final tree, the other slice rows
differed from their 2026-11-03 figures by between 549 cycles below and 1,060 above.)

## System instructions (Plan 6)

Scenarios: no protocol token, the lot-3 shortfall booked (unbacked 10_000) for `ObserveFeed`,
`SettleDebt` (100 of a 4_000 buffer), `CheckSolvency` `Healthy` (threshold 10_000; the implicit
settle burns the remaining 3_900) and `Freeze` (threshold 1_000, empty buffer); the protocol token
enabled for the surplus auction (1_500 in the buffer, lot 500, takes of 250 and 250, a second
auction closed after the TTL) and for `SetEngineParams` (`surplus_lot` changes, so the accounting
asserts the system idle; the collateral type is recorded); the shortfall again for the debt auction
(the buffer holding absent at `StartDebt`, a whole-lot take of 500, a second auction closed after
the TTL). No reference oracle.

The rows measure the harness's actor sets (`World::system_actors`), which declare the bound host
and the buffer's burn actors on every system op that may reach them. The SDK plans declare the
same may-touch actors (ruling R-8b) and otherwise exactly what the run touches. A declared actor
the run does not reach never executes, so it adds no cycles: the SDK plans' simulated cycles match
these rows, and the SDK fits each send's gas from its own simulation anyway.

| Instruction | Executions | Cycles (2026-11-11) | Fee at base fee 8 (cycles x 8) | 2026-11-03 | Delta |
|---|---|---|---|---|---|
| SetEngineParams | 6 | 197,182 | 1,577,456 | 193,353 | +3,829 |
| SetSlack | 5 | 159,059 | 1,272,472 | 155,235 | +3,824 |
| ObserveFeed | 7 | 169,522 | 1,356,176 | 176,218 | -6,696 |
| SettleDebt | 8 | 207,540 | 1,660,320 | 206,767 | +773 |
| StartSurplus | 10 | 255,707 | 2,045,656 | 255,298 | +409 |
| TakeSurplus (partial) | 11 | 243,219 | 1,945,752 | 243,063 | +156 |
| TakeSurplus (final) | 11 | 245,448 | 1,963,584 | 245,296 | +152 |
| CloseSurplus | 11 | 234,480 | 1,875,840 | 234,469 | +11 |
| StartDebt | 7 | 218,152 | 1,745,216 | 217,756 | +396 |
| TakeDebt | 11 | 271,714 | 2,173,712 | 271,617 | +97 |
| CloseDebt | 5 | 111,562 | 892,496 | 111,516 | +46 |
| CheckSolvency (Healthy, burns the buffer) | 9 | 219,264 | 1,754,112 | 218,253 | +1,011 |
| CheckSolvency (Freeze) | 8 | 237,436 | 1,899,488 | 236,486 | +950 |

Plan 9 delta: `ObserveFeed` runs the Observe block and came out 6,696 below its earlier figure
(see the slice's note). `SetEngineParams` and `SetSlack`, which reach the collateral actor without
observing, grew by under 4,000; the rest by under 1,100.

`SetSlack` (ADR-064), with the collateral type recorded, is the proxy, the config probe, the config,
the collateral probe and `SlackUpdate` at the collateral actor (3 without a recorded type). It never
touches the accounting. (Before Plan 9, re-measured on the Plan 6 final tree, the other system rows
came out between 338 cycles below and 343 above their 2026-11-03 figures, `SetEngineParams` +740.)

Path-dependent executions: an implicit settle that burns adds the buffer's `Burn` (+3) to
`StartSurplus`, `StartDebt` and `CheckSolvency`; a configured reference oracle adds its read (+2) to
`StartSurplus`, `StartDebt` and `CheckSolvency` only (the accounting's system ops; takes, closes,
`SettleDebt`, `ObserveFeed` and `SetEngineParams` never read it); `SettleDebt` that burns nothing
is 5; `SetEngineParams` without a
locked-field change is 5; `CheckSolvency` `Healthy`/`NoAction` without a burn is 6. Every system row
stays under 3% of the cap.

## Tier 2 (Plan 9): TWAP preset, ring full

Measured 2026-11-12 by `harness/tests/cycles_tier2.rs`
(`cargo test -p harness --test cycles_tier2 -- --nocapture`). Scenario: `World::new_tier2` under
`RiskArgs::recommended()` (30 min window, 5 min spacing, `min_obs` 3, 20 % breaker, 1 h stale
window), feed max age 600_000 ms, the slice's amounts (collateral 500_000, debt 600_000, redemption
price and oracle 0.5). The ring holds 8 samples before every row, the worst case for ring fill
(ruling R9-10). `Liquidate` and a partial `Bid` are measured again at a price of 2,000,000 (below).
Each row runs at least 1 s after the newest sample, because a sample at `now` has no weight.
`ObserveFeed` is measured on a fresh publish, so it evicts the oldest sample. `SetPauseLevel` sets
level 1. Budgets are asserted by the test. The R9-13 e2e values are not used here: R9-3 refuses
them at this world's feed max age.

| Instruction | Executions | Cycles | Fee at base fee 8 | Budget | Spec §4 estimate |
|---|---|---|---|---|---|
| Liquidate | 29 | 884,567 | 7,076,536 | <= 1,000,000 | 920,000-980,000 |
| Bid (partial) | 15 | 431,804 | 3,454,432 | <= 520,000 | 470,000-490,000 |
| Bid (final) | 21 | 606,596 | 4,852,768 | <= 720,000 | 650,000-690,000 |
| ObserveFeed | 7 | 182,074 | 1,456,592 | gas cap | ~200,000 |
| SetCollateral | 11 | 359,182 | 2,873,456 | gas cap | ~350,000 |
| SetPauseLevel | 12 | 360,206 | 2,881,648 | <= 400,000 (R9-10) | ~330,000 |

At a price of 2,000,000 (`tier2_rows_fit_the_budget_at_a_high_price`, same preset and ring):

| Instruction | Executions | Cycles | Fee at base fee 8 | Budget |
|---|---|---|---|---|
| Liquidate | 29 | 888,662 | 7,109,296 | <= 1,000,000 |
| Bid (partial) | 15 | 434,981 | 3,479,848 | <= 520,000 |

- Every budgeted row fits. `Liquidate`, `Bid (partial)`, `Bid (final)` and `ObserveFeed` come in
  under the spec's estimates.
- **Price and cost.** `risk_core::math` has two native routes: `x · y / d` when the product fits a u128, and otherwise `(x / d) · y + (x mod d) · y / d` when that second product fits
  (`risk_core/src/math.rs`). Only a product that fits neither way calls the frozen 128-step
  division, about 10,000 cycles a call (spike S4). A TWAP term is `p · w / Σw` with both weights
  below 2^64, so the second route always applies: no TWAP term takes the frozen division at any
  price (`a_twap_term_never_takes_the_frozen_path`). The same holds for every call that divides by
  10,000 (the confidence limit, the sanity bounds, `edge`, the anchor, the deviation test).
  - Measured: at a price of 2,000,000, where `p · w` is past u128 for every term of full weight,
    `Liquidate` costs 888,662 (4,095 more than at 0.5) and a partial `Bid` 434,981
    (3,177 more). Both fit their budgets, and the test also requires each to cost at most 20,000
    more than at 0.5, which a TWAP back on the frozen division (about 60,000) would break. The
    world for that row raises the mock host's minimum collateral ratio, because at that price the host's safety rule admits no other lot
    that outlasts the keeper reward (`HIGH` in `cycles_tier2.rs`).
  - Not measured: `Bid (final)` at a high price. The mock host admits no bid that reaches the
    target there. It prices through the same `bid_pricing` call as the partial bid.
  - Still on the frozen division at every price, so already inside the figures above: the band
    clamp and the settlement arithmetic in `auction_core`, and the stale cap that `Liquidate`
    stores with D4 on (both operands and the divisor are RAY-scale).
  - One call can still switch with magnitude: `conf_bps = ceil(c · 10_000 / M)` takes the frozen
    division when the confidence `c`, as a price, is about 34,000,000 or more. That is one
    division against a headroom of 111,338 (`Liquidate`), 85,019 (partial bid) and
    113,404 (final bid). It has not been measured.
  - Fallback (D4) bids are not in this table. Their floored price takes one frozen division.
  - History: before `risk_core::math` existed every multiply-divide took the frozen division
    (`Liquidate` 1,012,946, `Bid (partial)` 561,253, `Bid (final)` 736,045, `SetPauseLevel`
    407,582; ADR-070). With the first route only (2026-11-11) the rows were 883,636, 431,669,
    606,461 and 360,079, and TWAP terms went back to the frozen division above a price of about
    567,000 in this world.
- `SetCollateral` (+9,048) and `SetPauseLevel` (+30,079) are above their estimates, which are not
  assertions. `SetPauseLevel` is 3.6 % of the cap: R9-10 set its assertion at 4 %, because §4's
  "~330,000" and "< 3 %" contradict each other.
- **Ring fill:** a partial bid with `twap_min_obs` 1 costs 415,407 cycles with 1 sample and 431,713
  with 8. That spread of 16,306 is under the asserted 40,000
  (`bid_cost_is_independent_of_ring_fill`).
- **Over the legacy preset** (re-measured in the same run: `Liquidate` 845,785,
  `Bid (partial)` 410,912, `Bid (final)` 582,225, `SetCollateral`
  321,031), the full ring and the recommended preset add 38,782 to `Liquidate`,
  20,892 to `Bid (partial)`, 24,371 to `Bid (final)` and 38,151 to `SetCollateral`.
  The slice table above keeps its 2026-11-11 figures; the second route moved those rows by at
  most 140 cycles.
- **Executions.** `SetPauseLevel` is 12: the admin's proxy; the seeded `Probe { Config }`;
  `SetPauseLevel` at the config; the seeded `Probe { Collateral }`; `PauseLevelUpdate` at the
  collateral actor; then the Observe block (`Observe`, the host's and the oracle's `ReadState` and
  their replies, the clock's `AssertTimestamp`, `Proceed`). The TWAP and the level checks add
  computation, not messages, so the other rows keep their slice and system counts.

## Plan 10 re-measure (2026-11-16)

Re-measured during Plan 10 Task 8 (the five engine parameters in `ConfigExt.engine` and
`SystemCtx.ext`, the three grace fields appended to `CollateralExt`, the pinned check and the grace
rule on every observation) by `cargo test -p harness --test cycles --test cycles_tier2 --
--nocapture`, same scenarios as above. "Before" is the figure in the tables above (2026-11-11 for
the slice and system rows, 2026-11-12 for Tier 2). No row gained an execution, every budget still
holds, and the budgets and `HIGH_PRICE_EXTRA` are unchanged. The growth is decode and commit of the
longer collateral, config and context states, and the grace and pinned checks.

Slice (legacy preset):

| Instruction | Executions | Cycles (2026-11-16) | Fee at base fee 8 | Before | Delta |
|---|---|---|---|---|---|
| Init | 9 | 273,602 | 2,188,816 | 268,510 | +5,092 |
| SetCollateral | 11 | 334,872 | 2,678,976 | 321,027 | +13,845 |
| Liquidate | 29 | 870,879 | 6,967,032 | 845,645 | +25,234 |
| Bid (partial) | 15 | 419,829 | 3,358,632 | 410,776 | +9,053 |
| Bid (final) | 21 | 595,312 | 4,762,496 | 582,089 | +13,223 |
| ClaimLeftover | 6 | 138,105 | 1,104,840 | 137,873 | +232 |
| SettleEmpty | 6 | 217,684 | 1,741,472 | 212,506 | +5,178 |

System:

| Instruction | Executions | Cycles (2026-11-16) | Fee at base fee 8 | Before | Delta |
|---|---|---|---|---|---|
| SetEngineParams | 6 | 204,961 | 1,639,688 | 197,182 | +7,779 |
| SetSlack | 5 | 166,099 | 1,328,792 | 159,059 | +7,040 |
| ObserveFeed | 7 | 178,246 | 1,425,968 | 169,522 | +8,724 |
| SettleDebt | 8 | 211,680 | 1,693,440 | 207,540 | +4,140 |
| StartSurplus | 10 | 258,912 | 2,071,296 | 255,707 | +3,205 |
| TakeSurplus (partial) | 11 | 244,694 | 1,957,552 | 243,219 | +1,475 |
| TakeSurplus (final) | 11 | 246,923 | 1,975,384 | 245,448 | +1,475 |
| CloseSurplus | 11 | 235,794 | 1,886,352 | 234,480 | +1,314 |
| StartDebt | 7 | 221,946 | 1,775,568 | 218,152 | +3,794 |
| TakeDebt | 11 | 274,546 | 2,196,368 | 271,714 | +2,832 |
| CloseDebt | 5 | 113,130 | 905,040 | 111,562 | +1,568 |
| CheckSolvency (Healthy, burns the buffer) | 9 | 221,888 | 1,775,104 | 219,264 | +2,624 |
| CheckSolvency (Freeze) | 8 | 241,523 | 1,932,184 | 237,436 | +4,087 |

Tier 2, `RiskArgs::recommended()` (grace included; no grace is active when the rows run), ring
full (only the ring-fill rows use `recommended_no_grace()`):

| Instruction | Executions | Cycles (2026-11-16) | Fee at base fee 8 | Before | Delta | Budget |
|---|---|---|---|---|---|---|
| Liquidate | 29 | 909,608 | 7,276,864 | 884,567 | +25,041 | <= 1,000,000 |
| Bid (partial) | 15 | 440,420 | 3,523,360 | 431,804 | +8,616 | <= 520,000 |
| Bid (final) | 21 | 619,344 | 4,954,752 | 606,596 | +12,748 | <= 720,000 |
| ObserveFeed | 7 | 190,322 | 1,522,576 | 182,074 | +8,248 | gas cap |
| SetCollateral | 11 | 374,644 | 2,997,152 | 359,182 | +15,462 | gas cap |
| SetPauseLevel | 12 | 375,448 | 3,003,584 | 360,206 | +15,242 | <= 400,000 (R9-10) |

At a price of 2,000,000:

| Instruction | Executions | Cycles (2026-11-16) | Fee at base fee 8 | Before | Delta | Budget |
|---|---|---|---|---|---|---|
| Liquidate | 29 | 913,706 | 7,309,648 | 888,662 | +25,044 | <= 1,000,000 |
| Bid (partial) | 15 | 443,600 | 3,548,800 | 434,981 | +8,619 | <= 520,000 |

- `Liquidate` at 2,000,000 costs 4,098 more than at 0.5 (`HIGH_PRICE_EXTRA` 20,000) and a
  partial `Bid` 3,180 more.
- **Grace configured, not active** (`liquidate_with_grace_configured_but_inactive_fits_the_budget`):
  `Liquidate` under the full `RiskArgs::recommended()` (grace 30 min after an outage of at least
  10 min) in the gap-free `World::new_tier2_live`, ring full, `grace_until_ms == 0` asserted before
  measuring: 29 executions, 909,517 cycles (fee 7,276,136), against the `Liquidate` budget of
  1,000,000. The Tier 2 `Liquidate` row above runs the same preset in `World::new_tier2`; the
  two worlds' histories differ, and the rows by 91 cycles.
- **Ring fill:** a partial bid with `twap_min_obs` 1 costs 423,308 cycles with 1 sample and 440,327
  with 8, a spread of 17,019 (asserted at most 40,000).
- The most expensive row, `Liquidate` at a price of 2,000,000, is 9.1 % of the gas cap.

## Plan 11 re-measure (2026-11-24)

Re-measured during Plan 11 Task 8 (the health cap in `Seized`, `min_cr_ray` on the Observe block,
the quote's schedule snapshot, the chunk limit in `on_liq_ctx`, three fields appended to `RiskArgs`
so `SetCollateral` and `Configure` carry 20 more bytes, and the mock host's corrected unsafe test
and partial seizure) by `cargo test -p harness --test cycles --test cycles_tier2 -- --nocapture`,
same scenarios as above (the host's minimum ratio is now 200 %, ruling R11-2). "Before" is the
Plan 10 figure of the previous section. No row gained an execution, every budget still holds, and
the budgets and `HIGH_PRICE_EXTRA` are unchanged. The growth of `Bid` and `ObserveFeed` was not
broken down further, but the legacy-preset `Bid` rows below, which run with the health cap off,
grew by a similar amount (+5,494 and +6,815, against +5,744 and +7,107 at the Tier 2 preset), so
most of the growth is not the health cap. At the Tier 2 preset `SetCollateral` grew by 8,646 and
the other three rows by 5,744 (`Bid (partial)`), 7,107 (`Bid (final)`) and 6,292
(`ObserveFeed`): none by more.

Slice (legacy preset):

| Instruction | Executions | Cycles (2026-11-24) | Fee at base fee 8 | Before | Delta |
|---|---|---|---|---|---|
| Init | 9 | 273,994 | 2,191,952 | 273,602 | +392 |
| SetCollateral | 11 | 342,153 | 2,737,224 | 334,872 | +7,281 |
| Liquidate | 29 | 885,304 | 7,082,432 | 870,879 | +14,425 |
| Bid (partial) | 15 | 425,323 | 3,402,584 | 419,829 | +5,494 |
| Bid (final) | 21 | 602,127 | 4,817,016 | 595,312 | +6,815 |
| ClaimLeftover | 6 | 138,120 | 1,104,960 | 138,105 | +15 |
| SettleEmpty | 6 | 219,091 | 1,752,728 | 217,684 | +1,407 |

System:

| Instruction | Executions | Cycles (2026-11-24) | Fee at base fee 8 | Before | Delta |
|---|---|---|---|---|---|
| SetEngineParams | 6 | 206,732 | 1,653,856 | 204,961 | +1,771 |
| SetSlack | 5 | 168,018 | 1,344,144 | 166,099 | +1,919 |
| ObserveFeed | 7 | 184,212 | 1,473,696 | 178,246 | +5,966 |
| SettleDebt | 8 | 213,025 | 1,704,200 | 211,680 | +1,345 |
| StartSurplus | 10 | 260,272 | 2,082,176 | 258,912 | +1,360 |
| TakeSurplus (partial) | 11 | 244,770 | 1,958,160 | 244,694 | +76 |
| TakeSurplus (final) | 11 | 246,999 | 1,975,992 | 246,923 | +76 |
| CloseSurplus | 11 | 235,901 | 1,887,208 | 235,794 | +107 |
| StartDebt | 7 | 223,284 | 1,786,272 | 221,946 | +1,338 |
| TakeDebt | 11 | 274,642 | 2,197,136 | 274,546 | +96 |
| CloseDebt | 5 | 113,205 | 905,640 | 113,130 | +75 |
| CheckSolvency (Healthy, burns the buffer) | 9 | 223,526 | 1,788,208 | 221,888 | +1,638 |
| CheckSolvency (Freeze) | 8 | 243,259 | 1,946,072 | 241,523 | +1,736 |

Tier 2, `RiskArgs::recommended()` (grace and the health cap on, no chunk size), ring full:

| Instruction | Executions | Cycles (2026-11-24) | Fee at base fee 8 | Before | Delta | Budget |
|---|---|---|---|---|---|---|
| Liquidate | 29 | 926,673 | 7,413,384 | 909,608 | +17,065 | <= 1,000,000 |
| Bid (partial) | 15 | 446,164 | 3,569,312 | 440,420 | +5,744 | <= 520,000 |
| Bid (final) | 21 | 626,451 | 5,011,608 | 619,344 | +7,107 | <= 720,000 |
| ObserveFeed | 7 | 196,614 | 1,572,912 | 190,322 | +6,292 | gas cap |
| SetCollateral | 11 | 383,290 | 3,066,320 | 374,644 | +8,646 | gas cap |
| SetPauseLevel | 12 | 384,087 | 3,072,696 | 375,448 | +8,639 | <= 400,000 (R9-10) |

At a price of 2,000,000:

| Instruction | Executions | Cycles (2026-11-24) | Fee at base fee 8 | Before | Delta | Budget |
|---|---|---|---|---|---|---|
| Liquidate | 29 | 933,428 | 7,467,424 | 913,706 | +19,722 | <= 1,000,000 |
| Bid (partial) | 15 | 449,350 | 3,594,800 | 443,600 | +5,750 | <= 520,000 |

New row, `Liquidate (chunk)` (`liquidate_with_a_binding_chunk_fits_the_budget`): the same position
and preset with `max_liquidation_debt` 300_000, half the debt, so the chunk binds and the host
seizes part of the position (the test asserts the auction's `debt_principal` is 300_000):

| Instruction | Executions | Cycles (2026-11-24) | Fee at base fee 8 | Budget |
|---|---|---|---|---|
| Liquidate (chunk) | 29 | 927,413 | 7,419,304 | <= 1,000,000 |

- The chunk costs 740 more than the whole `Liquidate` (926,673): fitting the chunk in `on_liq_ctx`
  and the host's partial seizure add little.
- **Grace configured, not active:** `Liquidate` 29 executions, 926,582 cycles (fee 7,412,656),
  was 909,517; the Tier 2 row above is 91 cycles higher, as before.
- **Ring fill:** a partial bid with `twap_min_obs` 1 costs 428,950 cycles with 1 sample and
  446,071 with 8, a spread of 17,121 (asserted at most 40,000).
- `Liquidate` at 2,000,000 costs 6,755 more than at 0.5 (`HIGH_PRICE_EXTRA` 20,000) and a partial
  `Bid` 3,186 more. The most expensive row, `Liquidate` at a price of 2,000,000, is 9.3 % of the
  gas cap.

## Plan 13 re-measure (LEZ v0.4.1, 2026-12-02)

Re-measured during Plan 13 Task 7 on LEZ `v0.4.1` with risc0-zkvm 3.1.0 (r0vm 3.1.0), same scenarios as
above. Commands, in WSL from `v04/` with `CARGO_TARGET_DIR=$HOME/lez-target/v041` and `RISC0_SERVER_PATH`
at the r0vm 3.1.0 binary: `cargo test --locked -p harness --test cycles -- --nocapture` (2026-12-02 10:10
UTC, exit 0) and `cargo test --locked --no-fail-fast -p harness --test cycles_tier2 -- --nocapture`
(10:16 UTC; every figure printed, then `tier2_rows_fit_the_budget` failed on `SetPauseLevel` 428,895
against the old 400,000 budget). After the budget below was set, `cargo test --locked --no-fail-fast -p
harness --test cycles --test cycles_tier2 -- --nocapture` (10:25 UTC, exit 0) printed the same cycles
for every row and passed every test. "rc1" is the Plan 11 figure (2026-11-24, LEZ `v0.4.0-rc1`).

**Executions.** The simulator still reports cycles only; the counts are hand-counted from the as-built
message sequences (`cycles.rs`, `cycles_tier2.rs`). A clock read is now `ReadTimestamp` and its
`ClockReply`, two executions where rc1's `AssertTimestamp` was one (ADR-083), so every observing row
gains one. A system root that claims time also ends with `Proceed` at the config, so it gains two.
`Init`, `ClaimLeftover`, `SettleEmpty`, `SetEngineParams`, `SetSlack` and `SettleDebt` read no clock
and keep their counts. Grants (ADR-084) add no message.

Slice (legacy preset):

| Instruction | Executions rc1 | Executions v0.4.1 | Cycles rc1 | Cycles v0.4.1 | Delta | Fee at base fee 8 |
|---|---|---|---|---|---|---|
| Init | 9 | 9 | 273,994 | 290,356 | +16,362 | 2,322,848 |
| SetCollateral | 11 | 12 | 342,153 | 383,235 | +41,082 | 3,065,880 |
| Liquidate | 29 | 30 | 885,304 | 948,895 | +63,591 | 7,591,160 |
| Bid (partial) | 15 | 16 | 425,323 | 482,878 | +57,555 | 3,863,024 |
| Bid (final) | 21 | 22 | 602,127 | 667,738 | +65,611 | 5,341,904 |
| ClaimLeftover | 6 | 6 | 138,120 | 150,450 | +12,330 | 1,203,600 |
| SettleEmpty | 6 | 6 | 219,091 | 224,435 | +5,344 | 1,795,480 |

System:

| Instruction | Executions rc1 | Executions v0.4.1 | Cycles rc1 | Cycles v0.4.1 | Delta | Fee at base fee 8 |
|---|---|---|---|---|---|---|
| SetEngineParams | 6 | 6 | 206,732 | 217,073 | +10,341 | 1,736,584 |
| SetSlack | 5 | 5 | 168,018 | 178,753 | +10,735 | 1,430,024 |
| ObserveFeed | 7 | 8 | 184,212 | 215,904 | +31,692 | 1,727,232 |
| SettleDebt | 8 | 8 | 213,025 | 219,000 | +5,975 | 1,752,000 |
| StartSurplus | 10 | 12 | 260,272 | 346,755 | +86,483 | 2,774,040 |
| TakeSurplus (partial) | 11 | 13 | 244,770 | 342,282 | +97,512 | 2,738,256 |
| TakeSurplus (final) | 11 | 13 | 246,999 | 344,520 | +97,521 | 2,756,160 |
| CloseSurplus | 11 | 13 | 235,901 | 324,147 | +88,246 | 2,593,176 |
| StartDebt | 7 | 9 | 223,284 | 303,459 | +80,175 | 2,427,672 |
| TakeDebt | 11 | 13 | 274,642 | 368,974 | +94,332 | 2,951,792 |
| CloseDebt | 5 | 7 | 113,205 | 193,670 | +80,465 | 1,549,360 |
| CheckSolvency (Healthy, burns the buffer) | 9 | 11 | 223,526 | 303,583 | +80,057 | 2,428,664 |
| CheckSolvency (Freeze) | 8 | 10 | 243,259 | 320,445 | +77,186 | 2,563,560 |

Tier 2, `RiskArgs::recommended()`, ring full:

| Instruction | Executions rc1 | Executions v0.4.1 | Cycles rc1 | Cycles v0.4.1 | Delta | Fee at base fee 8 | Budget | Headroom |
|---|---|---|---|---|---|---|---|---|
| Liquidate | 29 | 30 | 926,673 | 992,134 | +65,461 | 7,937,072 | <= 1,000,000 | 7,866 |
| Bid (partial) | 15 | 16 | 446,164 | 506,314 | +60,150 | 4,050,512 | <= 520,000 | 13,686 |
| Bid (final) | 21 | 22 | 626,451 | 694,600 | +68,149 | 5,556,800 | <= 720,000 | 25,400 |
| ObserveFeed | 7 | 8 | 196,614 | 230,830 | +34,216 | 1,846,640 | gas cap | — |
| SetCollateral | 11 | 12 | 383,290 | 427,557 | +44,267 | 3,420,456 | gas cap | — |
| SetPauseLevel | 12 | 13 | 384,087 | 428,895 | +44,808 | 3,431,160 | <= 470,000 (was 400,000) | 41,105 |

At a price of 2,000,000, and the two other `Liquidate` rows (each 30 executions on v0.4.1, 29 on rc1):

| Instruction | Cycles rc1 | Cycles v0.4.1 | Delta | Fee at base fee 8 | Budget | Headroom |
|---|---|---|---|---|---|---|
| Liquidate (price 2,000,000) | 933,428 | 998,889 | +65,461 | 7,991,112 | <= 1,000,000 | 1,111 |
| Bid (partial) (price 2,000,000) | 449,350 | 509,500 | +60,150 | 4,076,000 | <= 520,000 | 10,500 |
| Liquidate (chunk) | 927,413 | 992,882 | +65,469 | 7,943,056 | <= 1,000,000 | 7,118 |
| Liquidate (grace configured, inactive) | 926,582 | 992,043 | +65,461 | 7,936,344 | <= 1,000,000 | 7,957 |

- **Budgets.** The budget constants carry no per-row margin, so every row that still fits keeps its
  budget (`Liquidate`, both `Bid`s, `HIGH_PRICE_EXTRA`, `RING_FILL_SPREAD`). Only `SetPauseLevel` had to
  rise, see below.
- **Headroom is thin on `Liquidate`.** At a price of 2,000,000 it is 1,111 cycles under its 1,000,000
  budget (9.99 % of the gas cap); the chunk row is 7,118 under. A change that adds about 1,200 cycles to
  the `Liquidate` path fails `tier2_rows_fit_the_budget_at_a_high_price`.
- **The `Liquidate` budget (decided since; see the end of this point).** On v0.4.1 the four `Liquidate` rows are within 1,111 to 7,957
  cycles of the 1,000,000 test budget. That budget is a regression gate, not the chain cap (10,000,000):
  every row is far below the cap. A hosted build whose guest ELF differs slightly from the local one could
  still tip the high-price row red. When this section was written the choice between raising the budget
  and trimming the path had not been made. It was made on 2026-12-04: the budget is 1,100,000 (the last
  section).
- `Liquidate` at 2,000,000 costs 6,755 more than at 0.5 (`HIGH_PRICE_EXTRA` 20,000) and a partial `Bid`
  3,186 more, the same differences as on rc1.
- **Ring fill:** a partial bid with `twap_min_obs` 1 costs 487,069 cycles with 1 sample and 506,221 with
  8, a spread of 19,152 (asserted at most 40,000).
- **Grace configured, not active:** 992,043, 91 below the Tier 2 `Liquidate` row, as before. The chunk
  costs 748 more than the whole `Liquidate`.
- **Where the growth is.** Rows that send no new message grew by 5,344 (`SettleEmpty`) to 16,362
  (`Init`): the platform (LEZ v0.4.1, risc0 3.1.0) plus the appended state fields and `Init`'s and
  `SetSlack`'s new field. Rows that observe grew by 31,692 to 68,149, and system roots that claim time
  by 77,186 to 97,521. Not measured one by one: how much of each is the added executions and how much
  the platform.

### `SetPauseLevel` (reported separately: Plan 12 depends on its headroom)

- **rc1:** 384,087 cycles, 12 executions, budget 400,000 (ruling R9-10), headroom 15,913.
- **v0.4.1:** 428,895 cycles, 13 executions, 44,808 more. The same figure was measured in-process in
  Plan 13 Task 4 (on the tree of commit `aa4c830`) and in each run above; the live e2e paid for 419,780 to 429,356 cycles
  (`SetPauseLevel` 0, 1 and 3).
- **Cause, from the code.** `SetPauseLevel` is the admin's proxy, `Probe { Config }`, `SetPauseLevel` at
  the config, `Probe { Collateral }`, `PauseLevelUpdate`, then the Observe block. The one message Plan 13
  added is in the Observe block: the clock's `ClockReply`, handled at the collateral actor
  (`observe::on_reply`), which decodes and re-encodes the collateral state with its full ring, where
  rc1's assert needed no reply (ADR-083). The path carries no grant (ADR-084: only a bid lends one).
- **Cause, by comparison of measured rows.** `SetSlack` runs the same prefix without observing and grew
  10,735; `ObserveFeed` is the Observe block alone at the same preset and ring and grew 34,216. Their
  sum, 44,951, is within 143 of `SetPauseLevel`'s 44,808, so the growth is the Observe block plus the
  prefix's share of the platform. The split of the Observe block's 34,216 between the extra execution
  and the platform was not measured.
- **New budget.** R9-10 set the budget at 4 % of the gas cap (400,000), not as a margin over a
  measurement; that choice happened to leave 400,000 - 360,206 = 39,794 over the rc1 measurement of the
  time. The new budget is the v0.4.1 measurement plus that same amount, rounded up: 428,895 + 39,794 =
  468,689, so **470,000** (4.7 % of the gas cap). Headroom now: **41,105**. This is a judgment made during
  the port, not a rule, and Plan 12 is to re-read it. The budget had to rise because the row no longer
  fits 400,000, and Plan 13 does not slim the path.

### Gas fitting and the fees the e2e paid

- `MAX_GAS_EXEC` (`sdk/src/simulate.rs`) is 10,000,000, equal to v0.4.1's `MAX_GAS_EXEC` (source above).
  `fit_gas` declares `ceil(cycles x 1.2)`, so it accepts up to 8,333,333 simulated cycles. Unchanged.
- In-process (the rows above): `Liquidate` 948,895 fits to 1,138,674 and `Bid (final)` 667,738 to
  801,286. The SDK test `plans_declare_every_touched_actor` simulates, fits and applies a `Liquidate`
  and both `Bid`s on v0.4.1 (`cargo test --locked -p sdk --test builder`, run 2026-12-02).
- Live (the e2e on a standalone LEZ v0.4.1 sequencer, run locally 2026-12-01 by `scripts/e2e.sh all`,
  `SLACK_MS` 60,000, `CLOCK_GRANULARITY_MS` 1,000; figures from its stage logs as recorded in the Task 6
  report): `Liquidate` (slice) simulated 949,037 cycles, `gas_limit` 1,138,845; `Bid (final)` (slice)
  667,882, `gas_limit` 801,459; the largest, `Liquidate` P4 chunk 1, 994,320, `gas_limit` 1,193,184
  (11.9 % of the cap), fee 7,967,448. Every `gas_limit` is `ceil(cycles x 1.2)`.

| e2e stage (2026-12-01) | Fees charged | Transactions |
|---|---|---|
| slice | 29,528,184 | 20 |
| system | 38,746,424 | 27 |
| tier2 | 93,916,584 | 53 |
| **all three** | **162,191,192** | **100** |
| deploys (19 segment and 5 header transactions) | 34,825,016 | 24 |

Other live figures from the same run: `SetPauseLevel` 3 429,356 cycles (fee 3,443,072), `SetCollateral`
with the health cap 426,070 (fee 3,418,640), `ObserveFeed` at most 231,235. The live figures differ from
the in-process rows by scenario (epoch-millisecond claims, the e2e's own amounts and presets).

## Plan 12 re-measure (2026-12-03)

Re-measured during Plan 12 on LEZ `v0.4.1`, risc0-zkvm 3.1.0, same scenarios and commands as the
Plan 13 section above, in WSL from `v04/`: `cargo test --locked --no-fail-fast -p harness --test cycles
--test cycles_tier2 --test cycles_plan12 -- --nocapture`. First run (new budgets 0):
`cycles` 2 passed, `cycles_plan12` 1 failed (zero budgets, every figure printed), `cycles_tier2` 4 passed
and 1 failed. Second run (budgets set): `cycles` 2 passed, `cycles_plan12` 1 passed,
`cycles_tier2` 4 passed and **1 failed**. Deltas are against the "Plan 13 re-measure" figures above.

### Result: one existing budget is breached

- **`Liquidate` at a price of 2,000,000 costs 1,004,761 cycles against its 1,000,000 budget: 4,761 over.**
  `tier2_rows_fit_the_budget_at_a_high_price` failed ("Liquidate: 1004761 cycles against a budget of
  1000000") and was left failing in this re-measure: no budget constant was changed and no test was
  weakened or skipped.
- The other three `Liquidate` rows are under 1,000,000 with 1,246 to 2,085 cycles of headroom (below).
- **Decided on 2026-12-04: the budget is raised to 1,100,000** (the next section has the decision, the
  alternative that was rejected and the re-measured rows). The Plan 13 section had already recorded that
  the `Liquidate` rows had 1,111 to 7,957 cycles of headroom.
- The 1,000,000 budget is a regression gate, not the chain cap (10,000,000); 1,004,761 is 10.05 % of
  the gas cap.

### `Liquidate` at the high price in the states the gate does not measure

The gate row above has the type's ledger `None` and both pending slots empty. A live system is also in
three other states, each of which makes a state that `Liquidate` decodes and encodes larger. They are measured
by a test in `cycles_plan12.rs` (report-only when these figures were taken; since 2026-12-04 it is
`liquidate_fits_the_budget_with_a_booked_shortfall_or_a_queued_change` and asserts the budget), in the high-price
scenario of `tier2_rows_fit_the_budget_at_a_high_price` (price 2,000,000, full ring, recommended risk preset)
with `loosen_delay_ms` switched on (86,400,000). Same command as above, `--test cycles_plan12`. The table is
also written to `target/cycles-v04-plan12-liquidate-states.md`.

| State | Executions | Cycles | Against 1,004,761 | Against the 1,000,000 budget |
|---|---|---|---|---|
| delay on, nothing booked or queued (reference) | 30 | 1,004,733 | -28 | +4,733 |
| (a) a shortfall has been booked for the type (ledger `Some`) | 30 | 1,009,255 | +4,494 | +9,255 |
| (b) an engine loosening is queued at the config | 30 | 1,019,576 | +14,815 | +19,576 |
| (c) a collateral loosening is queued at the collateral actor | 30 | 1,047,670 | +42,909 | +47,670 |

All three exceed the old 1,000,000 regression budget, as the gate row did. When these figures were taken no
budget was asserted for them, only the 10,000,000 chain gas cap (the largest, (c), is 10.5 % of it). None is a
liveness risk, since the SDK sets gas from a simulation. These three states, not only the gate's, are what a
live system pays; since 2026-12-04 each is asserted against the 1,100,000 budget (the last section).

### Existing rows

Slice (legacy preset), `cycles.rs`:

| Instruction | Executions | Cycles Plan 13 | Cycles Plan 12 | Delta |
|---|---|---|---|---|
| Init | 9 | 290,356 | 296,711 | +6,355 |
| SetCollateral | 12 | 383,235 | 389,235 | +6,000 |
| Liquidate | 30 | 948,895 | 954,823 | +5,928 |
| Bid (partial) | 16 | 482,878 | 484,442 | +1,564 |
| Bid (final) | 22 | 667,738 | 674,186 | +6,448 |
| ClaimLeftover | 6 | 150,450 | 150,077 | -373 |
| SettleEmpty | 6 | 224,435 | 230,181 | +5,746 |

System, `cycles.rs`:

| Instruction | Executions | Cycles Plan 13 | Cycles Plan 12 | Delta |
|---|---|---|---|---|
| SetEngineParams | 6 | 217,073 | 229,238 | +12,165 |
| SetSlack | 5 | 178,753 | 183,353 | +4,600 |
| ObserveFeed | 8 | 215,904 | 218,117 | +2,213 |
| SettleDebt | 8 | 219,000 | 227,384 | +8,384 |
| StartSurplus | 12 | 346,755 | 358,419 | +11,664 |
| TakeSurplus (partial) | 13 | 342,282 | 347,820 | +5,538 |
| TakeSurplus (final) | 13 | 344,520 | 350,057 | +5,537 |
| CloseSurplus | 13 | 324,147 | 329,619 | +5,472 |
| StartDebt | 9 | 303,459 | 315,468 | +12,009 |
| TakeDebt | 13 | 368,974 | 377,743 | +8,769 |
| CloseDebt | 7 | 193,670 | 199,463 | +5,793 |
| CheckSolvency (Healthy, burns the buffer) | 11 | 303,583 | 314,327 | +10,744 |
| CheckSolvency (Freeze) | 10 | 320,445 | 333,053 | +12,608 |

The shortfall path of `Release` (the ledger becoming `Some`) is the slice's `SettleEmpty` row, the lot-3
case: 230,181 against 224,435, +5,746, no budget.

Tier 2, `RiskArgs::recommended()`, ring full, `cycles_tier2.rs`:

| Instruction | Executions | Cycles Plan 13 | Cycles Plan 12 | Delta | Budget | Headroom |
|---|---|---|---|---|---|---|
| Liquidate | 30 | 992,134 | 998,006 | +5,872 | <= 1,000,000 | 1,994 |
| Bid (partial) | 16 | 506,314 | 507,675 | +1,361 | <= 520,000 | 12,325 |
| Bid (final) | 22 | 694,600 | 700,886 | +6,286 | <= 720,000 | 19,114 |
| ObserveFeed | 8 | 230,830 | 231,606 | +776 | gas cap | — |
| SetCollateral | 12 | 427,557 | 435,544 | +7,987 | gas cap | — |
| SetPauseLevel | 13 | 428,895 | 433,734 | +4,839 | <= 470,000 | 36,266 |

At a price of 2,000,000, and the two other `Liquidate` rows (30 executions each):

| Instruction | Cycles Plan 13 | Cycles Plan 12 | Delta | Budget | Headroom |
|---|---|---|---|---|---|
| **Liquidate (price 2,000,000)** | 998,889 | **1,004,761** | +5,872 | <= 1,000,000 | **-4,761 (over, test fails)** |
| Bid (partial) (price 2,000,000) | 509,500 | 510,861 | +1,361 | <= 520,000 | 9,139 |
| Liquidate (chunk) | 992,882 | 998,754 | +5,872 | <= 1,000,000 | 1,246 |
| Liquidate (grace configured, inactive) | 992,043 | 997,915 | +5,872 | <= 1,000,000 | 2,085 |

- Every `Liquidate` row grew by the same 5,872 (the slice's by 5,928). Not measured: how much of that is
  the larger `ConfigState` that `Liquidate` decodes (the three new engine fields), how much the one-byte
  `ledger` option on the collateral copy, and how much anything else Plan 12 added to the path.
- **Ring fill:** a partial bid with `twap_min_obs` 1 costs 488,099 cycles with 1 sample and 507,582 with
  8, a spread of 19,483 (Plan 13: 19,152, +331; asserted at most 40,000).
- `Liquidate` at 2,000,000 costs 6,755 more than the Tier 2 row (1,004,761 - 998,006), the same
  difference as in Plan 13 (998,889 - 992,134), inside `HIGH_PRICE_EXTRA` 20,000 by arithmetic. The
  test's own `HIGH_PRICE_EXTRA` assertion did not run in this re-measure, because the budget assertion
  failed first; it ran and held on 2026-12-04 (the last section).

### New rows (`cycles_plan12.rs`)

`RiskArgs::recommended()` and `EngineExtArgs { loosen_delay_ms: 86_400_000, ..EngineExtArgs::recommended_for(5_000) }`.
Each budget is the measurement plus 40,000, rounded up to the next 10,000 (the R9-10 / Plan 13 margin
rule); none is above 600,000.

| Instruction | Executions | Cycles | Budget | Headroom | Earlier figure |
|---|---|---|---|---|---|
| SetEngineParams (queued) | 6 | 222,765 | 270,000 (`SET_ENGINE_PARAMS_QUEUED_BUDGET`) | 47,235 | new row (the immediate `SetEngineParams` is 229,238 above) |
| SetPauseLevel (lower, queued) | 6 | 189,206 | 230,000 (`SET_PAUSE_LEVEL_LOWER_BUDGET`) | 40,794 | new row |
| ApplyPending (engine) | 6 | 210,792 | 260,000 (`APPLY_PENDING_ENGINE_BUDGET`) | 49,208 | new row |
| ApplyPending (pause level) | 11 | 347,076 | 390,000 (`APPLY_PENDING_LEVEL_BUDGET`) | 42,924 | new row |
| ApplyPending (collateral) | 11 | 377,058 | 420,000 (`APPLY_PENDING_COLLATERAL_BUDGET`) | 42,942 | new row |
| CancelPending (config) | 3 | 113,986 | 160,000 (`CANCEL_PENDING_BUDGET`) | 46,014 | new row |
| TakeDebt (bucket on) | 13 | 377,827 | 420,000 | 42,173 | `TakeDebt` 377,743 above (different scenario, see below) |

The `TakeDebt (bucket on)` budget is `TAKE_DEBT_BUCKET_BUDGET` in `cycles_plan12.rs`; that row
runs in the lot-3 shortfall world of `mint_bucket.rs` (legacy risk, bucket on), not under recommended
risk, so it and `TakeDebt` are close but not a like-for-like pair. Executions of the new rows are the
plan's counts, not re-derived from the code. The lowering
`SetPauseLevel` only queues the change (189,206 cycles, 6 executions), where the instant raise observes
(433,734, 13 executions).

### `SetPauseLevel` ("Plan 12 re-read")

433,734 cycles, 13 executions, +4,839 on Plan 13's 428,895. Headroom against the kept budget of
**470,000** is **36,266** (it was 41,105). The budget is kept: the row fits, and the judgment recorded in
Plan 13 (the rc1 margin of 39,794 over the measurement) is not reopened by a 4,839 rise. The lowering path
is the separate row `SetPauseLevel (lower, queued)` above.

### Bucket refill divides natively

The mint bucket's refill takes no `mul_div`. When `elapsed >= period` the refill is `cap`; otherwise
`elapsed < period <= 604,800,000 < 2^30` and `cap <= MAX_MINT_HARD_CAP < 2^90`, so `cap * elapsed` fits a
u128 and is divided natively. The spec's "~2 `mul_div` (~6,000)" overestimated; The two measured `TakeDebt` rows
differ by 84 cycles (377,827 and 377,743), but they come from different scenarios, so the bucket's own
cost is not isolated; what is established is that the refill uses a native division and no `mul_div`.

### State bytes added

- `ConfigState`: +33 bytes (borsh): the three `EngineExtArgs` fields `mint_bucket_cap`,
  `mint_bucket_period_ms`, `loosen_delay_ms` (+16 +8 +8), and `pending_change: None` (+1).
- `CollateralState`: +1 byte (the `ledger: Option<TypeLedger>` tag, `None` on an untouched type).
- `LiqCtx`: +1 byte, the same `ledger` option (`for_quote` sets `ledger` to `None`); not re-derived from the
  code.

### Not measured

The e2e (`scripts/e2e.sh all`, with its new `delay ok:` line) was not run for this section; the live
figures are in the next section.

## Plan 12: the `Liquidate` budget and the states it gates (2026-12-04)

### The decision

- **The `Liquidate` budget is 1,100,000** (`harness::cycles::LIQUIDATE_BUDGET`, used by `cycles_tier2.rs`
  and `cycles_plan12.rs`). It was 1,000,000. No other budget changed.
- **What the budget is.** A regression gate: a test fails when a change makes `Liquidate` cost more than
  it. It sits at 11 % of the 10,000,000-cycle chain cap. It is not a limit: the chain's limit is the cap,
  and the SDK sets each transaction's gas from a simulation (ADR-061), so a row above the budget and below
  the cap still runs.
- **The gate now measures the states a live system is in.** The three high-price rows with a booked
  shortfall, a queued engine change and a queued collateral change were printed without a budget; they are
  now asserted against the same 1,100,000
  (`liquidate_fits_the_budget_with_a_booked_shortfall_or_a_queued_change`).
- **Considered and rejected: moving the three new engine fields behind an `Option`** (`mint_bucket_cap`,
  `mint_bucket_period_ms`, `loosen_delay_ms`; +32 bytes in the `ConfigState` that `Liquidate` decodes).
  It would help only while all three are at their legacy values, and a config with the delay switched on
  pays the full cost anyway. By the measured cost per byte it would probably still leave the high-price
  row a few hundred cycles over 1,000,000 (an estimate; it was not built or measured). It does nothing for
  a booked shortfall or a queued change, which add their bytes whatever the layout: those rows are 9,255
  to 47,670 over 1,000,000. It would also change the state layout for a figure the queued-change states
  exceed regardless.

### Re-measured rows

LEZ `v0.4.1`, risc0-zkvm 3.1.0, in WSL from `v04/`, one suite at a time:
`cargo test --locked --no-fail-fast -p harness --test cycles_tier2 -- --nocapture` (5 passed) and the same
with `--test cycles_plan12` (2 passed). Between the 2026-12-03 figures and these the guest changed in two
ways that touch no state layout: a queued change is due at its claim plus the slack plus the delay
(ADR-081), and five reference-feed limits follow the spec's tighten and loosen directions again.

`Liquidate`, 30 executions each, against the 1,100,000 budget:

| Row | Test | Cycles | 2026-12-03 | Headroom | Share of the gas cap |
|---|---|---|---|---|---|
| Tier 2 preset, full ring, price 0.5 | `tier2_rows_fit_the_budget` | 998,006 | 998,006 | 101,994 | 9.98 % |
| price 2,000,000 | `tier2_rows_fit_the_budget_at_a_high_price` | 1,004,761 | 1,004,761 | 95,239 | 10.05 % |
| chunk | `liquidate_with_a_binding_chunk_fits_the_budget` | 998,754 | 998,754 | 101,246 | 9.99 % |
| grace configured, inactive | `liquidate_with_grace_configured_but_inactive_fits_the_budget` | 997,915 | 997,915 | 102,085 | 9.98 % |
| price 2,000,000, delay on, nothing booked or queued | `liquidate_fits_the_budget_with_a_booked_shortfall_or_a_queued_change` | 1,004,733 | 1,004,733 | 95,267 | 10.05 % |
| price 2,000,000, a shortfall booked (ledger `Some`) | same | 1,009,255 | 1,009,255 | 90,745 | 10.09 % |
| price 2,000,000, an engine loosening queued | same | 1,019,576 | 1,019,576 | 80,424 | 10.20 % |
| price 2,000,000, a collateral loosening queued | same | 1,047,670 | 1,047,670 | 52,330 | 10.48 % |

- Every `Liquidate` figure is the same as on 2026-12-03, as expected from a change that adds no state.
- `tier2_rows_fit_the_budget_at_a_high_price` passes, and its `HIGH_PRICE_EXTRA` assertion now runs: the
  high-price `Liquidate` costs 6,755 more than at 0.5 (at most 20,000 allowed).
- The least headroom is 52,330, with a collateral change queued. A change that adds more than that to
  the `Liquidate` path fails the gate.

Other rows of the same two runs. Two queue rows moved by 9 and 10 cycles, which fits the one more
saturating addition on a queue path (the cause was not isolated):

| Instruction | Cycles | 2026-12-03 | Delta | Budget |
|---|---|---|---|---|
| SetEngineParams (queued) | 222,774 | 222,765 | +9 | 270,000 |
| SetPauseLevel (lower, queued) | 189,216 | 189,206 | +10 | 230,000 |
| ApplyPending (engine) | 210,792 | 210,792 | 0 | 260,000 |
| ApplyPending (pause level) | 347,076 | 347,076 | 0 | 390,000 |
| ApplyPending (collateral) | 377,058 | 377,058 | 0 | 420,000 |
| CancelPending (config) | 113,986 | 113,986 | 0 | 160,000 |
| TakeDebt (bucket on) | 377,827 | 377,827 | 0 | 420,000 |
| SetPauseLevel | 433,734 | 433,734 | 0 | 470,000 |
| SetCollateral (Tier 2) | 435,544 | 435,544 | 0 | gas cap |
| ObserveFeed (Tier 2) | 231,606 | 231,606 | 0 | gas cap |
| Bid (partial) | 507,675 | 507,675 | 0 | 520,000 |
| Bid (final) | 700,886 | 700,886 | 0 | 720,000 |
| Bid (partial) (price 2,000,000) | 510,861 | 510,861 | 0 | 520,000 |

Ring fill: a partial bid costs 488,099 cycles with 1 sample and 507,582 with 8, as on 2026-12-03.

### Not measured

- `cycles.rs` (the slice and system rows under the legacy preset) was not re-run for this section; its
  rows have no `Liquidate` budget. The queued `SetCollateral` row is still not measured on its own.
- The full workspace test and the e2e (`scripts/e2e.sh all`) passed for Plan 12 on 2026-12-06. In that
  live run, on a standalone sequencer, the two chunked `Liquidate` transactions of the tier2 stage used
  999,949 and 1,000,115 cycles. The three states with a booked shortfall or a queued change were not
  measured live.

## Private holdings of the token (2026-12-08)

The token program gained private holdings (ADR-086): `TokenMsg::TransferHeld`, `DebitAction::TransferTo`, two
widened checks (a debit is authorised by the existing re-derivation or by the holding's recorded owner, a credit
by the existing re-derivation or by the proof's authorisation) and one more guard. The engine's source did not
change. Its image and the mock host's did, because both compile `token_core`'s message enums, and the engine's
cycle counts moved with them. LEZ `v0.4.1`, risc0-zkvm 3.1.0, the same scenarios as the sections above. In WSL from
`v04/`, with `RISC0_DEV_MODE=1`, one suite at a time: `cargo test --locked --no-fail-fast -p harness --test
cycles_tier2 -- --nocapture` (5 passed), `--test cycles_plan12` (2 passed) and `--test cycles` (4 passed, the last
run after the two new budgets were set). Executions are the earlier counts; no row gained or lost a message.

### Result: no budget moved, none is breached

Every existing row is inside its budget with the budgets unchanged (`LIQUIDATE_BUDGET` is still 1,100,000). The
`Liquidate` rows grew by 754 to 756 cycles each and the worst, a collateral loosening queued at the high price, is
1,048,426 (10.48 % of the gas cap) with 51,574 of headroom. The least headroom of any budgeted row is the high-price
partial `Bid`: 8,385 under 520,000. "Before" is the figure in the "Plan 12 re-measure (2026-12-03)" section for the
`cycles.rs` rows and in "Plan 12: the `Liquidate` budget and the states it gates (2026-12-04)" for the Tier 2 and
queue rows.

### Slice (legacy preset), `cycles.rs`

| Instruction | Executions | Cycles 2026-12-03 | Cycles now | Delta | Fee at base fee 8 |
|---|---|---|---|---|---|
| Init | 9 | 296,711 | 296,765 | +54 | 2,374,120 |
| SetCollateral | 12 | 389,235 | 389,390 | +155 | 3,115,120 |
| Liquidate | 30 | 954,823 | 955,579 | +756 | 7,644,632 |
| Bid (partial) | 16 | 484,442 | 485,196 | +754 | 3,881,568 |
| Bid (final) | 22 | 674,186 | 675,348 | +1,162 | 5,402,784 |
| ClaimLeftover | 6 | 150,077 | 150,685 | +608 | 1,205,480 |
| SettleEmpty | 6 | 230,181 | 230,356 | +175 | 1,842,848 |

### System, `cycles.rs`

| Instruction | Executions | Cycles 2026-12-03 | Cycles now | Delta | Fee at base fee 8 |
|---|---|---|---|---|---|
| SetEngineParams | 6 | 229,238 | 229,331 | +93 | 1,834,648 |
| SetSlack | 5 | 183,353 | 183,445 | +92 | 1,467,560 |
| ObserveFeed | 8 | 218,117 | 218,127 | +10 | 1,745,016 |
| SettleDebt | 8 | 227,384 | 227,963 | +579 | 1,823,704 |
| StartSurplus | 12 | 358,419 | 358,961 | +542 | 2,871,688 |
| TakeSurplus (partial) | 13 | 347,820 | 348,848 | +1,028 | 2,790,784 |
| TakeSurplus (final) | 13 | 350,057 | 351,085 | +1,028 | 2,808,680 |
| CloseSurplus | 13 | 329,619 | 330,180 | +561 | 2,641,440 |
| StartDebt | 9 | 315,468 | 315,504 | +36 | 2,524,032 |
| TakeDebt | 13 | 377,743 | 378,266 | +523 | 3,026,128 |
| CloseDebt | 7 | 199,463 | 199,409 | -54 | 1,595,272 |
| CheckSolvency (Healthy, burns the buffer) | 11 | 314,327 | 314,883 | +556 | 2,519,064 |
| CheckSolvency (Freeze) | 10 | 333,053 | 333,121 | +68 | 2,664,968 |

### Tier 2, `RiskArgs::recommended()`, ring full, `cycles_tier2.rs`

| Instruction | Executions | Cycles 2026-12-04 | Cycles now | Delta | Budget | Headroom |
|---|---|---|---|---|---|---|
| Liquidate | 30 | 998,006 | 998,762 | +756 | <= 1,100,000 | 101,238 |
| Bid (partial) | 16 | 507,675 | 508,429 | +754 | <= 520,000 | 11,571 |
| Bid (final) | 22 | 700,886 | 702,048 | +1,162 | <= 720,000 | 17,952 |
| ObserveFeed | 8 | 231,606 | 231,616 | +10 | gas cap | - |
| SetCollateral | 12 | 435,544 | 435,689 | +145 | gas cap | - |
| SetPauseLevel | 13 | 433,734 | 433,628 | -106 | <= 470,000 | 36,372 |

### `Liquidate` rows and the high-price `Bid`

| Row | Executions | Cycles 2026-12-04 | Cycles now | Delta | Budget | Headroom | Share of the gas cap |
|---|---|---|---|---|---|---|---|
| Liquidate (price 2,000,000) | 30 | 1,004,761 | 1,005,517 | +756 | <= 1,100,000 | 94,483 | 10.06 % |
| Bid (partial) (price 2,000,000) | 16 | 510,861 | 511,615 | +754 | <= 520,000 | 8,385 | 5.12 % |
| Liquidate (chunk) | 30 | 998,754 | 999,508 | +754 | <= 1,100,000 | 100,492 | 10.00 % |
| Liquidate (grace configured, inactive) | 30 | 997,915 | 998,671 | +756 | <= 1,100,000 | 101,329 | 9.99 % |
| Liquidate (price 2,000,000, delay on, nothing booked or queued) | 30 | 1,004,733 | 1,005,489 | +756 | <= 1,100,000 | 94,511 | 10.05 % |
| Liquidate (price 2,000,000, a shortfall booked) | 30 | 1,009,255 | 1,010,011 | +756 | <= 1,100,000 | 89,989 | 10.10 % |
| Liquidate (price 2,000,000, an engine loosening queued) | 30 | 1,019,576 | 1,020,332 | +756 | <= 1,100,000 | 79,668 | 10.20 % |
| Liquidate (price 2,000,000, a collateral loosening queued) | 30 | 1,047,670 | 1,048,426 | +756 | <= 1,100,000 | 51,574 | 10.48 % |

### Queue and bucket rows, `cycles_plan12.rs`

| Instruction | Executions | Cycles 2026-12-04 | Cycles now | Delta | Budget | Headroom |
|---|---|---|---|---|---|---|
| SetEngineParams (queued) | 6 | 222,774 | 222,821 | +47 | <= 270,000 | 47,179 |
| SetPauseLevel (lower, queued) | 6 | 189,216 | 189,263 | +47 | <= 230,000 | 40,737 |
| ApplyPending (engine) | 6 | 210,792 | 210,811 | +19 | <= 260,000 | 49,189 |
| ApplyPending (pause level) | 11 | 347,076 | 346,914 | -162 | <= 390,000 | 43,086 |
| ApplyPending (collateral) | 11 | 377,058 | 376,991 | -67 | <= 420,000 | 43,009 |
| CancelPending (config) | 3 | 113,986 | 114,015 | +29 | <= 160,000 | 45,985 |
| TakeDebt (bucket on) | 13 | 377,827 | 378,350 | +523 | <= 420,000 | 41,650 |

- The `Liquidate` and `Bid` rows moved by 754 to 1,162 cycles, `TakeSurplus` by 1,028, the rows that touch no
  token debit (`Init`, `SetSlack`, `ObserveFeed`, `StartDebt`, `CloseDebt`, `ApplyPending`, `CancelPending`) by under
  200 in either direction. Not measured: how much of each delta is the larger `TokenMsg` and `DebitAction` that the
  token's guest and the engine's decode, and how much is the guest image's layout.
- Ring fill: a partial bid with `twap_min_obs` 1 costs 488,853 cycles with 1 sample and 508,336 with 8, a spread of
  19,483 (asserted at most 40,000); 2026-12-04: 488,099 and 507,582, the same spread.

### The token's public `Transfer` (new rows, `cycles.rs`)

The token program alone is deployed (`harness::private_tokens::PrivateTokens`), a definition issues 1,000 to a
public holder, which transfers 100 to a recipient. Three executions each: the owner's token actor, its holding, the
credit at the recipient's holding. No earlier table records a `Transfer`, so there is no "before" figure.

| Instruction | Executions | Cycles | Fee at base fee 8 | Budget | Headroom |
|---|---|---|---|---|---|
| Transfer (fresh recipient) | 3 | 54,104 | 432,832 | <= 100,000 | 45,896 |
| Transfer (existing recipient) | 3 | 56,392 | 451,136 | <= 100,000 | 43,608 |

The budgets follow the margin rule of `cycles_plan12.rs` (the measured figure plus 40,000, rounded up to the next
10,000): 54,104 + 40,000 = 94,104 and 56,392 + 40,000 = 96,392, so both are **100,000**. The test is
`token_transfer_fits_its_budget`.

### The private part: a shield and a deshield (report-only)

Amounts are public in this design. The rows are in `private_token_rows_are_reported` (`cycles.rs`), which proves,
settles and prints; it asserts nothing about the figures. The shield moves 400 from a public holding into a fresh
private holding (one private account); the deshield moves 150 from that holding to a fresh recipient's public
holding, rooted at the holder's regular private account (two private accounts), with no public signer.

| Transaction | Private accounts | Public part, cycles | Segments | Total cycles | User cycles |
|---|---|---|---|---|---|
| Token shield, first | 1 | 36,065 | 1 | 1,048,576 | 822,346 to 822,347 |
| Token deshield, to a fresh recipient | 2 | 16,051 | 2 | 2,097,152 | 1,612,779 to 1,612,780 |

- **Public part** is `lee::simulate_privacy_preserving_transaction`: the cycles the transaction's public
  transitions meter in-process, by the same metering as the public rows above. These are executor statistics:
  they are not proving times, and they are not the fee a sequencer charges a privacy transaction (not measured,
  below).
- **Segments, total cycles and user cycles** are the executor statistics of the privacy circuit's run
  (`execute_and_prove_with_stats`) under `RISC0_DEV_MODE=1`. They are **not proving times**: no real proof was
  generated. The two figures given for user cycles are the two runs (the cycles run before and after the budgets
  were set); they differ by one cycle.

### Guest images

The image ids of the harness build these runs linked, the four that changed, and the six that did not:

| Image | Changed | Id (sha256 digest, hex) |
|---|---|---|
| `TOKEN` | yes | `8d010a77afd3a9db47b348cc3fb6dfc00dd7afde1026fd0d3c573360ace251ec` |
| `TOKEN_PROBE` | yes | `024bba55aff2260d188ff9989d0102fb27a90cd010391086005b9178993cf801` |
| `ENGINE` | yes (source unchanged) | `2d5ddb6d0a1430936df8470a7f5ec2dd468d3054bfb088f7665d66f1ccc669e9` |
| `MOCK_HOST` | yes (source unchanged) | `6e13ac6068c41de3416842cef76ddf3ea86c76e6c4241140a63ac08643b5ffe5` |
| `ECHO`, `GRANT_PROBE`, `IMPOSTOR`, `ORACLE`, `RELAY`, `RELAY_TWIN` | no | |

`artifacts/guests/manifest.json` records only the frozen v0.2.4 guests, so `scripts/check-guests.sh --sha-only`
has nothing of this section's to regenerate and still passes. The v0.4 images are built by `methods` and are not
committed.

### Not measured

- Real proving time, and any real proof (`RISC0_DEV_MODE=0`).
- A real sequencer: every figure is in-process (`lee::simulate_public_transaction` and the in-process chain).
  The e2e (`scripts/e2e.sh all`) was not run.
- The segment count and user cycles of a top-up shield, of a deshield to an existing recipient, and of a reshield;
  the fee a privacy transaction pays.
- How the 754 to 1,162 cycles added to the engine's rows split between the token's larger message types and the
  image layout.

## The engine on upstream's token (2026-12-21)

The engine, the mock host and the SDK moved from our token to upstream's token (ADR-089, ADR-091; `lez-programs`
at `1bcbaa2c`). On it a holding is the token actor `(account, T)` itself: a payment is transferred into an engine
holding (the buffer or the protocol sink) and burnt there, the engine initialises its own holdings, and no row
carries admission evidence. LEZ `v0.4.1`, risc0-zkvm 3.1.0, the same scenarios as the sections above. Every figure
is in dev mode (`RISC0_DEV_MODE=1`) and in-process, on the tree committed as `8788da4` (the tables were written
before the commit; no source file under `v04/` was changed after them).

- **Source of the figures.** The tables the tests wrote to the target directory on 2026-12-21
  (`$HOME/lez-target/v041/cycles-v04*.md`, nine files) in the full harness run of that day: in WSL from `v04/`, one
  target at a time, `cargo test -p harness --test cycles`, `--test cycles_plan12` and `--test cycles_tier2` (4, 2
  and 5 passed). That run did not pass `--nocapture`, so the figures the tests only print (ring fill, the private
  rows) are from an earlier run of the same three targets on 2026-12-21 with the tables printed (4, 2 and 5 passed),
  taken before the execution labels were recounted. Its cycles are the same as the written tables' in every row.
- **"Before"** is the figure in "Private holdings of the token (2026-12-08)".
- **Executions** are recounted by hand from the as-built message sequences (`cycles.rs`, `cycles_tier2.rs`,
  `cycles_plan12.rs`); the simulator still reports cycles only. On upstream's token a `Transfer` is two executions
  (the holding, then the recipient's `IncreaseBalance`), a `Burn` two (the holding, its definition's
  `DecreaseSupply`), a `Mint` three (the authority's actor, the definition's `IncreaseSupply`, the credit), a
  `NewDefinition` two and an `InitializeHolding` three on an empty account and one on a holding of the same
  definition. A debit was three on our token. The old `Init` label of 9 was one short on our token (as built it was
  10: the definition's creation was never added to it).

### Result: no budget moved, none is breached

Every budgeted row is inside its budget with the budgets unchanged (`LIQUIDATE_BUDGET` is still 1,100,000). The worst
`Liquidate`, a collateral loosening queued at the high price, is 1,044,351 (10.44 % of the gas cap) with 55,649 of
headroom. The least headroom of any budgeted row is the high-price partial `Bid`, 13,693 under 520,000; the next is
`TakeDebt (bucket on)`, 14,655 under 420,000 (it was 41,650).

### Slice (legacy preset), `cycles.rs`

| Instruction | Executions before | Executions now | Cycles 2026-12-08 | Cycles now | Delta | Fee at base fee 8 |
|---|---|---|---|---|---|---|
| Init | 9 | 17 | 296,765 | 420,901 | +124,136 | 3,367,208 |
| SetCollateral | 12 | 12 | 389,390 | 391,904 | +2,514 | 3,135,232 |
| Liquidate | 30 | 31 | 955,579 | 951,503 | -4,076 | 7,612,024 |
| Bid (partial) | 16 | 16 | 485,196 | 479,920 | -5,276 | 3,839,360 |
| Bid (final) | 22 | 19 | 675,348 | 610,771 | -64,577 | 4,886,168 |
| ClaimLeftover | 6 | 5 | 150,685 | 125,593 | -25,092 | 1,004,744 |
| SettleEmpty | 6 | 6 | 230,356 | 230,269 | -87 | 1,842,152 |

### System, `cycles.rs`

| Instruction | Executions before | Executions now | Cycles 2026-12-08 | Cycles now | Delta | Fee at base fee 8 |
|---|---|---|---|---|---|---|
| SetEngineParams | 6 | 6 | 229,331 | 229,720 | +389 | 1,837,760 |
| SetSlack | 5 | 5 | 183,445 | 183,932 | +487 | 1,471,456 |
| ObserveFeed | 8 | 8 | 218,127 | 220,538 | +2,411 | 1,764,304 |
| SettleDebt | 8 | 7 | 227,963 | 202,296 | -25,667 | 1,618,368 |
| StartSurplus | 12 | 14 | 358,961 | 370,916 | +11,955 | 2,967,328 |
| TakeSurplus (partial) | 13 | 13 | 348,848 | 339,744 | -9,104 | 2,717,952 |
| TakeSurplus (final) | 13 | 13 | 351,085 | 339,693 | -11,392 | 2,717,544 |
| CloseSurplus | 13 | 13 | 330,180 | 314,822 | -15,358 | 2,518,576 |
| StartDebt | 9 | 9 | 315,504 | 310,618 | -4,886 | 2,484,944 |
| TakeDebt | 13 | 15 | 378,266 | 405,261 | +26,995 | 3,242,088 |
| CloseDebt | 7 | 7 | 199,409 | 199,222 | -187 | 1,593,776 |
| CheckSolvency (Healthy, burns the buffer) | 11 | 10 | 314,883 | 289,508 | -25,375 | 2,316,064 |
| CheckSolvency (Freeze) | 10 | 10 | 333,121 | 325,519 | -7,602 | 2,604,152 |

### Tier 2, `RiskArgs::recommended()`, ring full, `cycles_tier2.rs`

| Instruction | Executions before | Executions now | Cycles 2026-12-08 | Cycles now | Delta | Budget | Headroom |
|---|---|---|---|---|---|---|---|
| Liquidate | 30 | 31 | 998,762 | 994,686 | -4,076 | <= 1,100,000 | 105,314 |
| Bid (partial) | 16 | 16 | 508,429 | 503,121 | -5,308 | <= 520,000 | 16,879 |
| Bid (final) | 22 | 19 | 702,048 | 637,439 | -64,609 | <= 720,000 | 82,561 |
| ObserveFeed | 8 | 8 | 231,616 | 234,027 | +2,411 | gas cap | - |
| SetCollateral | 12 | 12 | 435,689 | 438,596 | +2,907 | gas cap | - |
| SetPauseLevel | 13 | 13 | 433,628 | 436,703 | +3,075 | <= 470,000 | 33,297 |

### `Liquidate` rows and the high-price `Bid`

Each `Liquidate` row is 31 executions (30 before); the high-price partial `Bid` is 16, as before.

| Row | Cycles 2026-12-08 | Cycles now | Delta | Budget | Headroom | Share of the gas cap |
|---|---|---|---|---|---|---|
| Liquidate (price 2,000,000) | 1,005,517 | 1,001,442 | -4,075 | <= 1,100,000 | 98,558 | 10.01 % |
| Bid (partial) (price 2,000,000) | 511,615 | 506,307 | -5,308 | <= 520,000 | 13,693 | 5.06 % |
| Liquidate (chunk) | 999,508 | 995,443 | -4,065 | <= 1,100,000 | 104,557 | 9.95 % |
| Liquidate (grace configured, inactive) | 998,671 | 994,595 | -4,076 | <= 1,100,000 | 105,405 | 9.95 % |
| Liquidate (price 2,000,000, delay on, nothing booked or queued) | 1,005,489 | 1,001,414 | -4,075 | <= 1,100,000 | 98,586 | 10.01 % |
| Liquidate (price 2,000,000, a shortfall booked) | 1,010,011 | 1,003,648 | -6,363 | <= 1,100,000 | 96,352 | 10.04 % |
| Liquidate (price 2,000,000, an engine loosening queued) | 1,020,332 | 1,016,477 | -3,855 | <= 1,100,000 | 83,523 | 10.16 % |
| Liquidate (price 2,000,000, a collateral loosening queued) | 1,048,426 | 1,044,351 | -4,075 | <= 1,100,000 | 55,649 | 10.44 % |

### Queue and bucket rows, `cycles_plan12.rs`

| Instruction | Executions before | Executions now | Cycles 2026-12-08 | Cycles now | Delta | Budget | Headroom |
|---|---|---|---|---|---|---|---|
| SetEngineParams (queued) | 6 | 6 | 222,821 | 222,633 | -188 | <= 270,000 | 47,367 |
| SetPauseLevel (lower, queued) | 6 | 6 | 189,263 | 189,113 | -150 | <= 230,000 | 40,887 |
| ApplyPending (engine) | 6 | 6 | 210,811 | 211,263 | +452 | <= 260,000 | 48,737 |
| ApplyPending (pause level) | 11 | 11 | 346,914 | 350,031 | +3,117 | <= 390,000 | 39,969 |
| ApplyPending (collateral) | 11 | 11 | 376,991 | 380,291 | +3,300 | <= 420,000 | 39,709 |
| CancelPending (config) | 3 | 3 | 114,015 | 113,952 | -63 | <= 160,000 | 46,048 |
| TakeDebt (bucket on) | 13 | 15 | 378,350 | 405,345 | +26,995 | <= 420,000 | 14,655 |

- **Where the counts moved** (from the recount in `cycles.rs`). `Init` 17: the protocol token's `NewDefinition`
  (2) and the buffer's and the protocol sink's `InitializeHolding` (3 each) are new. `Liquidate` 31: the auction
  vault's `InitializeHolding` is new (+3), and the host's transfer into the vault and the keeper's reward are one
  less each. `Bid (partial)` 16: the payment's `Transfer` into the buffer, the buffer's `Burn` and the payout are 2
  each where the payer's burn and the payout were 3 each. `Bid (final)` 19: the same three messages, where the burn,
  the penalty's transfer and the payout were 3 each. `ClaimLeftover` 5: the payout is one less. `SettleDebt` 7 and
  `CheckSolvency (Healthy)` 10: the buffer's `Burn` is 2. `StartSurplus` 14: the vault's `InitializeHolding` (3)
  and the lot's `Transfer` (2). `TakeSurplus` 13 and `CloseSurplus` 13 keep their totals with different messages
  (the take pays into the protocol sink and burns there; the close sends the buffer its pin, 1, and the vault's
  `Transfer`, 2). `TakeDebt` 15: the taker's `Transfer` into the buffer (2), the buffer's `Burn` (2) and the
  token's `Mint` at `(K, T)` (3), where the burn was 3 and the mint 2.
- **Where the cycles moved.** `Init` grew by 124,136 with its eight more executions. `TakeDebt` and `TakeDebt
  (bucket on)` grew by 26,995 each and `StartSurplus` by 11,955, each with two more executions. `Bid (final)` fell
  by 64,577 (Tier 2: 64,609), `SettleDebt` by 25,667, `CheckSolvency (Healthy)` by 25,375 and `ClaimLeftover` by
  25,092, each with fewer executions. Rows that send the token nothing moved by under 3,400 in either direction
  (`SetCollateral`, `SettleEmpty`, `SetEngineParams`, `SetSlack`, `ObserveFeed`, `CloseDebt`, `SetPauseLevel`, the
  pending rows). Not measured: how much of any delta is the message count, how much upstream's token guest, and
  how much the engine image's layout.
- `Liquidate` at 2,000,000 costs 6,756 more than at 0.5 (`HIGH_PRICE_EXTRA` 20,000) and a partial `Bid` 3,186 more.
  The chunk costs 757 more than the whole `Liquidate`; the grace row is 91 below the Tier 2 row, as before.
- **Ring fill:** a partial bid with `twap_min_obs` 1 costs 483,590 cycles with 1 sample and 503,028 with 8, a spread
  of 19,438 (asserted at most 40,000); 2026-12-08: 488,853 and 508,336, a spread of 19,483.
- The two `TakeDebt` rows differ by 84 cycles (405,345 and 405,261), as they did before; they are still from
  different scenarios.

### Our token's rows (`cycles.rs`): not on the engine's path any more

`token_transfer_fits_its_budget` and `private_token_rows_are_reported` still deploy our own token program alone
(`harness::private_tokens`), which the engine no longer uses. They are kept for our own token's private holdings (ADR-086).

| Instruction | Executions | Cycles 2026-12-08 | Cycles now | Budget | Headroom |
|---|---|---|---|---|---|
| Transfer (fresh recipient) | 3 | 54,104 | 54,104 | <= 100,000 | 45,896 |
| Transfer (existing recipient) | 3 | 56,392 | 56,392 | <= 100,000 | 43,608 |

The private rows, report-only as before, executor statistics under `RISC0_DEV_MODE=1` and not proving times: the
first shield's public part is 36,065 cycles, 1 segment, 1,048,576 total cycles, 822,346 user cycles; the deshield to
a fresh recipient is 16,051, 2 segments, 2,097,152 total cycles, 1,612,615 user cycles (2026-12-08: 1,612,779 to
1,612,780; the difference was not looked into).

### Not measured

- Real proving time, and any real proof (`RISC0_DEV_MODE=0`).
- A real sequencer: every figure is in-process (`lee::simulate_public_transaction` and the in-process chain). The
  e2e (`scripts/e2e.sh all`) was not run at the time (ADR-091); its public stages have passed on this token since (`v04-e2e` run
  51304387624). The live figures of
  the earlier sections are for the engine on our token.
- Upstream's token on its own: no row measures a bare `Transfer`, `Burn`, `Mint` or `InitializeHolding` of it here
  (spike S14 has one figure for two transfers).
- A private bid: it was not ported to upstream's token when this section was written; its circuit sizes are in ADR-093.
- The image ids of this build are not recorded in this section.

## The host kind and upstream's stablecoin (Plan 16 step 5, 2026-12-21)

A config now records which program its host is (ADR-092). This section has two parts: what the host kind cost the
mock kind, whose budgets are the ones in this file, and what the transactions cost against upstream's patched
stablecoin, for which no budget is set. Every figure is in dev mode (`RISC0_DEV_MODE=1`) and in-process, on the
uncommitted tree on top of `fe38ec2`. LEZ `v0.4.1`, risc0-zkvm 3.1.0.

**No budget constant and no budget assertion was edited in this step.** `LIQUIDATE_BUDGET` is still 1,100,000, and
the per-row budgets of `cycles.rs`, `cycles_tier2.rs` and `cycles_plan12.rs` (among them 520,000 for a partial
`Bid`, 720,000 for a final `Bid`, 420,000 for `TakeDebt (bucket on)`) are as they were at `2c148ed`. Every budgeted
row passes against them.

### The mock kind since `2c148ed`

Four measurements of the same scenarios, each the tables the tests wrote in a full harness run:

- **`2c148ed`**: before step 5 (`~/p16logs/t5s5a-base-cycles/`; the figures of the section above).
- **tasks 1-4**: the host kind exists, mock only (`~/p16logs/t5s5a-new-cycles/`, committed as `8da1b44`).
- **tasks 5-7**: the upstream kind's reads, seizure and freeze (`~/p16logs/t5s5b-cycles/`, committed as `fe38ec2`).
- **now**: tasks 8-10 (`~/p16logs/t5s5c-cycles/`): the value the upstream kind carries through an observation is
  boxed, and `Init` checks the clock on the upstream kind.

| Row | `2c148ed` | tasks 1-4 | tasks 5-7 | now | now - `2c148ed` | now - tasks 5-7 |
|---|---|---|---|---|---|---|
| Init | 420,901 | 422,312 | 422,096 | 422,070 | +1,169 | -26 |
| SetCollateral | 391,904 | 393,105 | 397,494 | 392,405 | +501 | -5,089 |
| Liquidate | 951,503 | 954,894 | 962,040 | 953,129 | +1,626 | -8,911 |
| Bid (partial) | 479,920 | 480,139 | 484,212 | 480,035 | +115 | -4,177 |
| Bid (final) | 610,771 | 611,690 | 616,493 | 611,274 | +503 | -5,219 |
| ClaimLeftover | 125,593 | 126,150 | 126,081 | 125,970 | +377 | -111 |
| SettleEmpty | 230,269 | 231,522 | 232,070 | 231,023 | +754 | -1,047 |
| Tier 2 SetPauseLevel | 436,703 | 438,727 | 444,576 | 437,979 | +1,276 | -6,597 |
| Tier 2 SetCollateral | 438,596 | 440,463 | 445,631 | 439,481 | +885 | -6,150 |
| Tier 2 ObserveFeed | 234,027 | 234,017 | 238,233 | 233,751 | -276 | -4,482 |
| Tier 2 Liquidate | 994,686 | 997,868 | 1,005,000 | 996,089 | +1,403 | -8,911 |
| Tier 2 Bid (partial) | 503,121 | 503,220 | 507,293 | 503,116 | -5 | -4,177 |
| Tier 2 Bid (final) | 637,439 | 638,054 | 642,857 | 637,638 | +199 | -5,219 |
| Liquidate (chunk) | 995,443 | 998,625 | 1,005,757 | 996,846 | +1,403 | -8,911 |
| Liquidate (grace configured, inactive) | 994,595 | 997,777 | 1,004,909 | 995,998 | +1,403 | -8,911 |
| High price Liquidate | 1,001,442 | 1,004,624 | 1,011,756 | 1,002,845 | +1,403 | -8,911 |
| High price Bid (partial) | 506,307 | 506,406 | 510,479 | 506,302 | -5 | -4,177 |
| Plan 12 SetEngineParams (queued) | 222,633 | 224,792 | 224,434 | 224,489 | +1,856 | +55 |
| Plan 12 CancelPending (config) | 113,952 | 115,260 | 115,106 | 115,107 | +1,155 | +1 |
| Plan 12 ApplyPending (engine) | 211,263 | 212,998 | 214,293 | 213,204 | +1,941 | -1,089 |
| Plan 12 SetPauseLevel (lower, queued) | 189,113 | 190,410 | 190,056 | 190,115 | +1,002 | +59 |
| Plan 12 ApplyPending (pause level) | 350,031 | 351,320 | 357,245 | 350,603 | +572 | -6,642 |
| Plan 12 ApplyPending (collateral) | 380,291 | 381,160 | 387,185 | 380,163 | -128 | -7,022 |
| Plan 12 TakeDebt (bucket on) | 405,345 | 407,852 | 407,512 | 407,695 | +2,350 | +183 |
| Liquidate (high price, delay on, nothing queued) | 1,001,414 | 1,004,596 | 1,011,728 | 1,002,817 | +1,403 | -8,911 |
| Liquidate (high price, ledger Some) | 1,003,648 | 1,006,598 | 1,016,693 | 1,007,779 | +4,131 | -8,914 |
| Liquidate (high price, engine change queued) | 1,016,477 | 1,021,063 | 1,029,320 | 1,020,405 | +3,928 | -8,915 |
| Liquidate (high price, collateral change queued) | 1,044,351 | 1,049,761 | 1,056,009 | 1,047,085 | +2,734 | -8,924 |
| System SetEngineParams | 229,720 | 231,311 | 232,528 | 231,507 | +1,787 | -1,021 |
| System SetSlack | 183,932 | 186,266 | 187,511 | 185,652 | +1,720 | -1,859 |
| System ObserveFeed | 220,538 | 220,359 | 226,719 | 222,234 | +1,696 | -4,485 |
| System SettleDebt | 202,296 | 202,351 | 202,979 | 203,309 | +1,013 | +330 |
| System StartSurplus | 370,916 | 371,680 | 371,871 | 372,315 | +1,399 | +444 |
| System TakeSurplus (partial) | 339,744 | 341,929 | 341,406 | 341,825 | +2,081 | +419 |
| System TakeSurplus (final) | 339,693 | 341,878 | 341,354 | 341,774 | +2,081 | +420 |
| System CloseSurplus | 314,822 | 317,006 | 316,621 | 316,851 | +2,029 | +230 |
| System StartDebt | 310,618 | 311,371 | 311,650 | 311,984 | +1,366 | +334 |
| System TakeDebt | 405,261 | 407,768 | 407,428 | 407,611 | +2,350 | +183 |
| System CloseDebt | 199,222 | 201,331 | 201,142 | 201,235 | +2,013 | +93 |
| System CheckSolvency (Healthy, burns the buffer) | 289,508 | 289,659 | 290,138 | 290,478 | +970 | +340 |
| System CheckSolvency (Freeze) | 325,519 | 325,867 | 326,329 | 326,636 | +1,117 | +307 |
| Token Transfer (fresh recipient) | 54,104 | 54,104 | 54,104 | 54,104 | 0 | 0 |
| Token Transfer (existing recipient) | 56,392 | 56,392 | 56,392 | 56,392 | 0 | 0 |

What moved, and why:

- **Tasks 5-7 added about 4,100 cycles to every observation on the mock kind** (4,073 on a partial `Bid`, 4,216 on
  `ObserveFeed`, 7,132 on `Liquidate`, which also carries the value to the config). The mock kind never uses the
  value: the cost was the room for it. `PendingObserve` and `LiqCtx` gained an `Option<HostSeen>` (80 bytes in
  memory), and every move of a collateral state or of the message through the guest copied it.
- **Boxing it recovered that and a little more.** (On 2026-12-23 decision D3 took the field out of `LiqCtx` and cut `HostSeen`
  to the stablecoin's definition; the test named here is now `what_the_host_told_is_a_presence_byte_and_32_bytes`.) The field is now `Option<Box<HostSeen>>`: one pointer in memory,
  the same bytes on the wire (`what_the_host_told_is_a_presence_byte_and_64_bytes`, `engine_core`, passes on both
  forms). No check and no message changed. Measured on `cycles_tier2` alone before the clock check was added:
  `ObserveFeed` 238,233 to 233,751 (-4,482), partial `Bid` 507,293 to 503,094 (-4,199), final `Bid` 642,857 to
  637,673 (-5,184), `Liquidate` 1,005,000 to 996,053 (-8,947), high-price partial `Bid` 510,479 to 506,280.
- **The clock check** (`Init` on the upstream kind refuses any clock but the chain's) is one comparison in `Init`.
  On the mock kind `Init` is 422,070, 26 under the tasks 5-7 figure. The rows that carry no observation moved by a few
  hundred cycles either way between the last two columns (for example `TakeDebt (bucket on)` +183, `SettleDebt`
  +330); nothing in their paths was edited, and the cause was not looked into.

Headroom, budgets unchanged:

| Budgeted row | Budget | `2c148ed` | tasks 5-7 (`fe38ec2`) | now | Headroom now |
|---|---|---|---|---|---|
| `Liquidate`, worst measured state (high price, collateral change queued) | 1,100,000 | 1,044,351 | 1,056,009 | 1,047,085 | 52,915 |
| High price `Bid` (partial) | 520,000 | 506,307 | 510,479 | 506,302 | 13,698 |
| Tier 2 `Bid` (final) | 720,000 | 637,439 | 642,857 | 637,638 | 82,362 |
| `TakeDebt (bucket on)` | 420,000 | 405,345 | 407,512 | 407,695 | 12,305 |

At `fe38ec2` the headroom had shrunk to 9,521 on the high-price partial `Bid` and to 43,991 on the worst `Liquidate`.
Both are back to within a few thousand of where they were before step 5. The least headroom of any budgeted row is
now `TakeDebt (bucket on)`, 12,305: it rose by 2,350 over step 5 (2,507 of it in tasks 1-4) and the boxing does not
touch it, because it makes no observation.

### The upstream kind: whole transactions, no budget

> **Superseded in part on 2026-12-23.** The rows on the upstream kind in this section are from before the stablecoin
> took over the conversion of the seizure limits (ADR-092, D3). The current rows are in the last section of this file.

These rows are **whole transactions against the real patched stablecoin**: the engine's guest plus the
stablecoin's guest, upstream's token, the clock and the price source. They are not comparable with the engine-only
reading of the mock rows: on the mock kind the host is a small test program. **No budget is set for this kind**
(ADR-092, decision D4, a default the owner has not ruled on); each row is only required to simulate and to fit the
gas cap of 10,000,000.

- **Source.** `v04/upstream_host_tests/tests/cycles_upstream.rs`, three tests, run on 2026-12-21 with
  `v04/scripts/upstream-host-tests.sh <clone> -- --nocapture` (the clone verified as pin `1bcbaa2` plus the four
  patches of `patches/stablecoin-v04`). The crate is outside the `v04` workspace; since PR #28 the
  `upstream-host` job of `v04.yml` runs it. Each
  transaction is built by the SDK's plan and simulated on the in-process chain (`Chain::cycles`).
- **Collateral type.** The legacy preset with the test defaults: no ring, no breaker, no grace, no chunking, no
  health cap (the first two cannot be configured on this kind).
- **The price source is a probe guest** that answers the standard price read with stored bytes, not upstream's
  TWAP oracle. A real oracle's read costs whatever that oracle's guest costs; that is not in these rows.

| Transaction | Scenario | Cycles | Share of the gas cap | Fee at base fee 8 |
|---|---|---|---|---|
| Init | fresh config against the stablecoin | 450,811 | 4.5 % | 3,606,488 |
| SetCollateral | first collateral type; observes | 436,352 | 4.4 % | 3,490,816 |
| ObserveFeed | no time since the stablecoin's last accrual | 260,396 | 2.6 % | 2,083,168 |
| ObserveFeed | a day after the stablecoin's last accrual | 665,245 | 6.7 % | 5,321,960 |
| Liquidate | no stability fee, nothing accrued, no fee mint | 1,039,652 | 10.4 % | 8,317,216 |
| Liquidate | a day of fees at about 100 % a year, accrued and minted inside it | 1,530,067 | 15.3 % | 12,240,536 |
| Bid (partial) | the auction of the row above, same clock time | 719,301 | 7.2 % | 5,754,408 |
| Bid (final) | completes that auction | 850,528 | 8.5 % | 6,804,224 |
| Bid (final, books a shortfall) | no fee, no time elapsed | 665,654 | 6.7 % | 5,325,232 |
| ClaimLeftover | the owner claims after the final bid | 123,285 | 1.2 % | 986,280 |
| CheckSolvency | nothing to do | 257,581 | 2.6 % | 2,060,648 |
| CheckSolvency (Freeze) | freezes new debt at the stablecoin | 338,923 | 3.4 % | 2,711,384 |

What the rows show:

- **A `Liquidate` on this kind is over the mock budget.** 1,530,067 after a day of fees is 430,067 more than
  1,100,000. That budget was not applied to this kind and was not changed. Whether this kind gets a budget of its
  own, and what it is, is the owner's decision (D4).
- **Elapsed time costs cycles.** An `ObserveFeed` is 260,396 straight after the stablecoin's last accrual and
  665,245 a day later, with nothing else changed. The engine projects the stablecoin's two lazily compounded values
  (the fee accumulator and the redemption price) to the present by repeated squaring
  (`upstream_math::compound_rate`), so the cost should grow with the logarithm of the elapsed time. Longer gaps
  than a day were not measured. Every `Liquidate` and every `Bid` contains that observation.
- **Bids.** The two bids after the day-long liquidation (719,301 and 850,528) are over the mock kind's bid budgets
  (520,000 and 720,000), which do not apply to this kind; the final bid with no time elapsed is 665,654. How much
  of a bid is the projection, the stablecoin's state read or upstream's token was not separated.
- **The fee mint.** A liquidation after fees accrued also runs the stablecoin's accrual and its mint to the surplus
  holding; the difference between the two `Liquidate` rows is that and the projections together. They were not
  separated.
- `v04/upstream_host_tests/tests/host_kind_liquidate.rs` prints three older rows of its own
  (`cycles_of_the_upstream_kind`): `Liquidate` after a day of fees 1,530,057 (the engine's own list of actors, ten
  cycles from the SDK-built one), `ObserveFeed` 665,245 and `CheckSolvency` 257,581, the same as above.

### Not measured

- Anything on a sequencer, and any real proof.
- Upstream's TWAP oracle as the price source; chunked liquidation, the grace period and the health cap on this
  kind; more than a day between accruals (measured on 2026-12-22, see the next section); a `Liquidate` with a queued parameter change on this kind.
- The stablecoin's own share of a row: the simulator reports one figure per transaction.
- The image ids of this build are in the step's notes (`.superpowers/plans/2026-12-21-t5-step5-notes.md`).

## The upstream kind over longer gaps, and its budget (ADR-092 decision D4, 2026-12-22)

> **Superseded in part on 2026-12-23.** The rows on the upstream kind in this section are from before the stablecoin
> took over the conversion of the seizure limits (ADR-092, D3). The current rows are in the last section of this file.

The owner ruled on D4 on 2026-12-22: measure gaps of 3, 7 and 30 days first, then set a budget. This section is the
measurement and the budget that followed. **The owner picked the proposed numbers the same day: 2,600,000 for
`Liquidate` and 1,500,000 for `ObserveFeed`**, asserted on every row of those two instructions in
`cycles_upstream.rs` (`LIQUIDATE_BUDGET`, `OBSERVE_FEED_BUDGET`). The mock kind's budgets are unchanged. Every figure is a whole transaction against the real patched stablecoin, dev mode, in-process,
built by the SDK's plan and simulated on the chain (`v04/upstream_host_tests/tests/cycles_upstream.rs`, run on
2026-12-22 on the tree that adds `AcceptHostOracle`). CI did not run it. The price source is the probe guest, not
upstream's TWAP oracle.

### What was measured

| Gap since the stablecoin's last accrual | Redemption rate | ObserveFeed | Liquidate | Liquidate, share of the gas cap |
|---|---|---|---|---|
| none | one | 260,393 | 1,040,773 | 10.4 % |
| 1 day | one | 665,242 | 1,531,188 | 15.3 % |
| 3 days | one | 706,565 | 1,576,800 | 15.8 % |
| `2^29 - 1` ms (6.2 days) | one | 675,584 | 1,573,166 | 15.7 % |
| 7 days | one | 623,964 | 1,489,975 | 14.9 % |
| 30 days | one | 623,964 | 1,489,975 | 14.9 % |
| **costliest gaps, built on purpose** | **above one** | **1,409,386** | **2,425,378** | **24.3 %** |

The first two rows are the rows of 2026-12-21 measured again on this tree: `Liquidate` moved by +1,121 cycles and
`ObserveFeed` by -3. The fee in every row with a gap is about 100 % a year, the top of upstream's band.

### What the rows show

- **The cost does not keep climbing with the gap.** Seven days and thirty days cost exactly the same. The engine and
  the stablecoin both stop compounding at a seven-day window (`MAX_COMPOUNDING_WINDOW_MS`, upstream's
  `MAXIMUM_COMPOUNDING_WINDOW_MILLISECONDS`). The section of 2026-12-21 said the cost should grow with the logarithm
  of the elapsed time and that longer gaps were not measured; the first half of that is not the whole rule.
- **The cost follows the bits of the elapsed time, not its length.** A compounding is `rate^elapsed` by squaring:
  one multiply-and-divide per bit of the elapsed milliseconds after the first, and one more per one-bit. In the
  engine a step costs about 10,380 cycles: the four `ObserveFeed` rows with a rate of one are 260,393 plus 10,376 to
  10,388 per step (39, 43, 40 and 35 steps; the engine compounds to the claim plus the clock slack). That is why 3
  days costs more than 7: the window, 604,800,000 ms, has six one-bits and is the cheapest long gap there is.
- **A moving redemption rate adds a second compounding, which no row before today contained.** While the
  stablecoin's redemption rate is exactly one, the engine and the stablecoin both skip that compounding. Every test
  world before today had a rate of one. With the controller's gain on, the rate moves and each side compounds twice:
  the fee accumulator from the last accrual and the redemption price from the last rate update.
- **The last row is the most this rule allows, built on purpose**
  (`observe_and_liquidate_at_the_costliest_gaps_with_a_moving_redemption_rate`). Under the window the most steps one
  compounding can take is 57, at `2^29 - 1` ms. The rate update is that old, and the last accrual is 8,192 ms
  younger: 57 and 56 steps on the stablecoin's side, 57 and 54 on the engine's (it adds the clock slack of 6,000 ms
  to the accumulator's elapsed time, and no gap gives both sides more). The test checks those two elapsed times
  against the stablecoin's state before it measures. `ObserveFeed` is 1,409,386, which the per-step figure predicts
  to within 0.3 % (260,393 + 111 steps). `Liquidate` is 2,425,378.
- **So one day was not the expensive case.** The 1.53 million of 2026-12-21 is 63 % of the worst case. A liquidation
  that is overdue is not the costly one either; the costly one is a liquidation at an unlucky millisecond while the
  redemption rate is moving.

### The budget (proposed here, set by the owner on 2026-12-22)

| Row on the upstream kind | Worst measured | Budget | Headroom | Share of the gas cap |
|---|---|---|---|---|
| `Liquidate` | 2,425,378 | 2,600,000 | 174,622 (7.2 %) | 26 % |
| `ObserveFeed` | 1,409,386 | 1,500,000 | 90,614 (6.4 %) | 15 % |

- The headroom is for what the rows do not contain: a real oracle's guest in place of the probe, a queued parameter
  change, chunked liquidation, the grace period and the health cap (see "Not measured"). On the mock kind the same
  extras moved `Liquidate` by at most 4.3 % (1,005,517 to 1,048,426).
- 1,600,000, the figure discussed before this measurement, would fail at the worst case by 825,378.
- At base fee 8 the worst `Liquidate` is 19,403,024 and the budget 20,800,000. No fee on this kind has been
  checked on a sequencer.
- The other course is to make it cheaper first. 1,152,180 of the worst `ObserveFeed` is the engine's two
  compoundings, and the engine repeats work the stablecoin does again inside the seizure. That is a design change
  and was not attempted.

### Not measured

- **Bids have no budget on this kind.** Only `Liquidate` and `ObserveFeed` were set.
- **A `Bid` at the costliest gaps.** Every bid contains the observation. The measured bids (719,866 partial, 851,467
  final) came straight after a liquidation, when the stablecoin had just accrued and the rate was one: 19 steps. By
  the per-step figure a bid at the costliest gaps would be about 1.67 million (partial) and 1.81 million (final).
  Those two are estimates, not measurements.
- Whether 57 steps is the most the stablecoin's own guest can be made to spend. The rule above is the engine's and
  the arithmetic upstream uses for the accumulator and the redemption price; the stablecoin's health check uses a
  wider compounding (`compound_rate_wide`) whose cost per step was not separated. The simulator reports one figure
  per transaction.
- A redemption rate below one (the engine then projects the redemption price to the claim plus the slack, a
  different bit pattern); rates other than the clamp and the top of the fee band.
- Anything on a sequencer, any real proof, upstream's TWAP oracle as the price source.

## The upstream kind after the stablecoin converts the seizure limits (ADR-092 decision D3, 2026-12-23)

The engine used to project the stablecoin's fee accumulator at every observation, only to convert the two limits of a
seizure. Since D3's change the stablecoin converts them after its own accrual, and the engine projects the redemption
price alone. Whole transactions against the real patched stablecoin, dev mode, in-process, simulated on the chain
(`v04/upstream_host_tests/tests/cycles_upstream.rs`, five tests, run on 2026-12-23 on this tree). The scenarios, the
probe price source and the collateral type are those of the two sections above.

| Transaction | Scenario | Before | Now | Change | Share of the gas cap |
|---|---|---|---|---|---|
| Init | fresh config against the stablecoin | 451,146 | 440,063 | -2.5 % | 4.4 % |
| SetCollateral | first collateral type; observes | 436,476 | 423,800 | -2.9 % | 4.2 % |
| ObserveFeed | no time since the last accrual | 260,393 | 247,614 | -4.9 % | 2.5 % |
| ObserveFeed | 1 day, 3 days, 6.2 days, 7 days or 30 days | 623,964 to 706,565 | 249,273 | -60 % to -65 % | 2.5 % |
| ObserveFeed | costliest gaps, redemption rate above one | 1,409,386 | 838,535 | -40.5 % | 8.4 % |
| Liquidate | nothing accrued, no fee mint | 1,040,773 | 1,019,580 | -2.0 % | 10.2 % |
| Liquidate | 1 day of fees | 1,531,188 | 1,106,929 | -27.7 % | 11.1 % |
| Liquidate | 3 days of fees | 1,576,800 | 1,111,202 | -29.5 % | 11.1 % |
| Liquidate | `2^29 - 1` ms (6.2 days) of fees | 1,573,166 | 1,138,498 | -27.6 % | 11.4 % |
| Liquidate | 7 or 30 days of fees | 1,489,975 | 1,106,943 | -25.7 % | 11.1 % |
| **Liquidate** | **costliest gaps, redemption rate above one** | **2,425,378** | **1,847,624** | **-23.8 %** | **18.5 %** |
| Bid (partial) | after a day-long liquidation, same clock time | 719,866 | 510,655 | -29.1 % | 5.1 % |
| Bid (final) | completes that auction | 851,467 | 641,985 | -24.6 % | 6.4 % |
| Bid (final, books a shortfall) | no fee, no time elapsed | 666,593 | 653,568 | -2.0 % | 6.5 % |
| ClaimLeftover | the owner claims after the final bid | 123,443 | 123,208 | -0.2 % | 1.2 % |
| CheckSolvency | nothing to do | 257,647 | 257,091 | -0.2 % | 2.6 % |
| CheckSolvency (Freeze) | freezes new debt at the stablecoin | 338,997 | 338,359 | -0.2 % | 3.4 % |

"Before" is `main` at `d6f7da3`: the figures of 2026-12-22 for `Liquidate`, and a run on 2026-12-23 on the same machine as
"Now" for the rest. In the costliest case both the last accrual and the last rate update are now `2^29 - 1` ms old. Before,
the accrual was 8,192 ms younger, which was the worst for an engine that compounded both.

- **Elapsed time costs the engine nothing any more while the redemption rate is one.** The five `ObserveFeed` rows with a
  gap are the same figure. What still varies in `Liquidate` is the stablecoin's own accrual and mint.
- **The costliest case still compounds three times**: the redemption price in the engine and again in the stablecoin, and
  the fee accumulator in the stablecoin. The engine must know the redemption price to price the collateral. Each of the
  three takes 57 steps there, the most the rule of 2026-12-22 allows.
- **The budgets are the owner's and were not changed**: 2,600,000 for `Liquidate` and 1,500,000 for `ObserveFeed`. They
  were set on the old rows, so they now leave 752,376 and 661,465 of room, which is loose for a regression gate.
- The mock kind's budgets were not changed and all hold.
- **Not measured here:** a bid at the costliest gaps, a system auction with a standard reference price (`ref_scale` 2,
  decision D7), a real proof. The averaging oracle as the collateral's price source is in the next section. A sequencer: the runs of
  2026-12-26 print the cycles of every transaction, simulated just before it was sent (ADR-095 in `docs/design-log.md`).

## The upstream kind on the Logos price average (ADR-096, 2026-12-26)

The same scenario as the rows "1 day of fees" and the two bids after it, with the collateral's price from upstream's
averaging oracle in place of the probe. In-process, dev mode, simulated on the chain
(`the_same_rows_on_the_logos_price_average`, `v04/upstream_host_tests/tests/cycles_upstream.rs`).

| Transaction | Probe | Logos average | Change | Share of the gas cap |
|---|---|---|---|---|
| ObserveFeed (1 day) | 249,273 | 253,212 | +3,939 | 2.5 % |
| Liquidate (1 day of fees) | 1,106,929 | 1,110,816 | +3,887 | 11.1 % |
| Bid (partial) | 510,655 | 514,594 | +3,939 | 5.1 % |
| Bid (final) | 641,985 | 645,924 | +3,939 | 6.5 % |
| RecordTick, sent by a keeper | none | 552,414 | | 5.5 % |
| PublishPrice, sent by a keeper | none | 369,719 | | 3.7 % |

- **Reading the average costs the engine nothing worth counting.** The price actor holds one price. The ring of 2,048
  entries, 32,861 bytes, is loaded to record and to publish only.
- **The keeper pays for the ring.** It always has its full size, so a record costs the same on the first day as later. At
  one record for every 15 s block that is 5,760 records a day, 5.5 % of what one block may execute each time.
- **Not measured here:** the costliest gaps with this price source, a trading pool as the source.
