# Plan 11: Health-Aware Discount Cap, Chunked Liquidation and the Stairstep Preset — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Correct the mock host's price convention, let the host seize part of a position (host interface v3), liquidate oversized positions in room-fitted chunks (E5), cap an auction's discount by the position's health at seize time (E4), and ship a stairstep schedule preset for private bidding (E6).

**Architecture:**
- Pure rules live in `v04/risk_core`: a new `health` module (the cap), a new `chunk` module (room fitting), three appended `RiskArgs` fields, and `stairstep` in `presets`.
- `mock_host_core` owns the corrected unsafe test and the split of a seizure; the mock host guest applies it.
- `engine_core` carries `min_cr_ray` from the Observe block to the quote and caps the schedule snapshot in `quote_seized`. The config computes the chunk limit in `on_liq_ctx`. No new `EngineMsg` variant.

**Tech Stack:** Rust 1.98.1, risc0 zkVM guest, borsh, proptest, Kani (where installed), LEZ v0.4.0-rc1; Python 3 for the doc generators.

**Spec:** `docs/superpowers/specs/2026-11-08-tier2-engine-design.md` §3.0, §3.4 (E4), §3.5 (E5), §3.6 (E6), §4, §5 (Plan 11 row), §8 (Plan 11 row). ADR-077, ADR-078, ADR-079.

**Out of scope:** E7–E8 (Plan 12), new refusal codes (none in this plan), the upstream host (the mock host only), events, SDK state views.

**Branch:** `feat/tier2-plan-11`, cut from `feat/tier2-plan-10` at `5fc297c` (PR #12, not merged yet).

## Global Constraints

Plan 10's Global Constraints apply unchanged (`docs/superpowers/plans/2026-11-13-plan-10-pinned-grace-f8-gaps.md`, lines 22-37): frozen v0.2.4 paths, cargo only inside WSL from `v04/` with the command given there, the per-task gate, lints, signed commits with no attribution, never push without the user's go-ahead, the copy rule. What differs:

- **Workspace runs.** `cargo test --locked --workspace --no-fail-fast` is run by the user in their own terminal at the end of Tasks 1, 4, 6 and 8. Always `--no-fail-fast`: Plan 10's fail-fast run hid two stale tests behind the first failure.
- **Existing tests keep their assertions.** Allowed edits to an existing test: the appended fields at their legacy values (`health_slope_bps: 0, health_floor_bps: 0, max_liquidation_debt: 0` through `..RiskArgs::legacy()` or literally; `min_cr_ray` on `LiqCtx`/`Open`/`QuoteCtx` literals; `max_debt: u128::MAX, min_remainder: 0` on `LiquidatePosition` literals); in Task 1 only, the edits R11-2 lists. Every other changed expectation is named in the task report with the old and new value and why.
- **Wire format.** No new variant, no index moves (`msg_tests.rs` pins them). `EngineMsg::LiqCtx` and `EngineMsg::Open` gain `min_cr_ray: u128` last. `HostMsg::LiquidatePosition` gains `max_debt: u128, min_remainder: u128` last. `SetCollateral.risk` and `Configure.risk` carry the longer `RiskArgs` (+20 bytes).
- **State layout.** Append only: `RiskArgs` (inside `CollateralExt.risk`), `QuoteCtx.min_cr_ray`, `PendingObserve.min_cr_ray`, the host's `PendingLiquidation` and `SeizeOrder`. Migration note: local 0.4 state does not decode after this plan; recreate it; tags unchanged.
- **Refusal codes.** None added. An out-of-range argument stays `EngineError::InvalidConfig` (6005); a full cap stays `CapacityExhausted` (6033).
- **File size.** No file over 800 lines. Near the limit now: `engine_core/src/state.rs` 769, `harness/src/world.rs` 738, `engine_core/src/system.rs` 737. New types and tests go in new files.
- **Generated docs.** `README.md`'s test-count block and `docs/architecture/refusal-codes.md` are regenerated only in Task 9.

## Review Focus

1. **A position that is safe at the engine's price convention.** Today the mock host seizes `(500_000, 600_000)` at price 0.5 with a 150 % minimum ratio, although its collateral ratio is 1.67. Expected: `Liquidate` reverts with `host: PositionSafe` and moves nothing. Test: `a_position_safe_at_collateral_per_coin_is_not_seized` (Task 1).
2. **A host ratio or price at the edge of `u128`.** `min_cr_ray = u128::MAX` (the high-price cycle scenario uses it) or a price of 1 overflows the health products. Expected: the cap saturates (deepest or healthiest case) and `Liquidate` is never refused by the health rule. Test: `extreme_inputs_saturate_and_never_refuse` (Task 5); the high-price row of `cycles_tier2` still passes (Task 8).
3. **`max_debt = 0` reaching the host.** A zero limit would seize nothing and open an empty auction. Expected: the host refuses with `host: BadMaxDebt`; the engine never sends 0. Test: `a_zero_max_debt_is_refused` (Task 2).
4. **A remainder below `debt_floor` when the room is nearly full.** The host seizes everything, which may exceed the room. Expected: the quote's cap check refuses it with 6033 unless the auction is alone, and nothing moves. Test: `a_dust_remainder_over_the_room_is_refused_when_not_alone` (Task 4).
5. **`SetCollateral` between two chunks of one position.** Expected: the first auction keeps its capped schedule; the second chunk is sized and capped by the new values. Test: `a_setting_change_between_chunks_binds_only_the_next_chunk` (Task 6).

---

## Rulings this plan makes (the spec leaves them open)

- **R11-1 The corrected unsafe test needs 384 bits.** Spec §3.4 says "exact 256-bit products", but `C * RAY^2` and `D * min_cr_ray * P` are three-factor products of up to 384 bits. `is_unsafe` keeps its signature and compares them exactly as three 128-bit limbs.
- **R11-2 The harness keeps its prices and raises the host ratio (deviation from spec §3.4, which says to adjust the price).** `harness::world::MIN_CR_RAY` and `sdk::session::MIN_CR_RAY` become `2 * RAY`. At 200 % the standard scenario `(500_000, 600_000)` is unsafe at both prices the tests use (0.9 and 0.5; ratios 0.93 and 1.67), so every quote assertion and every `CYCLES.md` row keeps its numbers. Changing the price instead would move every quoted amount in about 50 places. `open_unsafe_position` keeps publishing `debt * (RAY * 3 / 4) / collateral` (the value it publishes today, now a named constant `SCENARIO_PRICE_FACTOR_RAY`); only if the position is not unsafe there does it publish `ceil(collateral * RAY / (debt * MIN_CR_RAY / RAY)) * 5 / 4 + 1` (25 % past the threshold, inside the sanity window for the pairs in use). Tests whose scenario price changes through that second branch (`(1_000, 600)`, `(2_000, 900)` in `harness/tests/mock_host.rs` and `engine_admin.rs`) and the mock host's own unit tests may update their expectations. `SAFE_PRICE_RAY` keeps its value; its doc comment says the name is historical.
- **R11-3 Chunking is on only when `max_liquidation_debt > 0`.** With 0 the config sends `max_debt = u128::MAX` and does no room check, so legacy behaviour is byte-for-byte today's (the quote's cap check still refuses, as today). Spec §3.5 reads as if room fitting always applied; that would turn existing legacy refusals into partial liquidations.
- **R11-4 Chunk limit when nothing is reserved and the room is below `debt_floor`:** the config sends `max_debt = u128::MAX` (full seizure; the "alone" rule decides, as today).
- **R11-5 `RiskArgs` grows by three fields, appended in this order:** `health_slope_bps: u16, health_floor_bps: u16, max_liquidation_debt: u128`. Legacy `0, 0, 0`. Recommended `10_000, 500, 0`; the chunk size depends on the type, so the SDK fills it (R11-7). Bounds: `health_slope_bps <= 50_000`; `health_floor_bps <= MAX_DISCOUNT_BPS` (3_000); `health_floor_bps` must be 0 when the slope is 0; `max_liquidation_debt` is 0 or `>= debt_floor`. `validate` becomes `validate(&self, max_oracle_age_ms: u64, band_lo_bps: u32, band_hi_bps: u32, debt_floor: u128)`.
- **R11-6 Health rounding and saturation.** `value` floors, the required value ceils, `h` floors (health is never overstated, so the cap is never understated). Overflow or a zero divisor never refuses: `value` overflow, `P = 0`, `D = 0` or `h` overflow give `under = 0`; overflow of the required value gives `under = 10_000`.
- **R11-7 SDK.** `recommended_risk(bounds)` is unchanged. New `recommended_risk_for(bounds: OracleBounds, type_cap: u128, penalty_bps: u16, debt_floor: u128) -> RiskArgs` sets `max_liquidation_debt = floor(type_cap * 10_000 / (10_000 + penalty_bps) / 2)`, or 0 when that is below `debt_floor`.
- **R11-8 Existing recommended-preset fixtures.** With `MIN_CR_RAY = 2 * RAY` the standard scenario's cap is `min(1_000, max(500, 200, 1_666)) = 1_000`, the schedule's own maximum, so those tests do not move. A pre-existing test that fails only because the cap lowers its discount switches to `harness::tier2::recommended_no_health()` (the recommended preset with slope and floor 0), the way Plan 10 used `recommended_no_grace()`; the report names it.
- **R11-9 Test homes.** New harness files: `harness/tests/chunks.rs`, `harness/tests/health_cap.rs`, `harness/tests/stairstep.rs`. New `engine_core/src/liquidation_health_tests.rs`. New `risk_core/src/args_health_tests.rs`.
- **R11-10 Kani.** `health_cap_within_floor_and_schedule` is added to `risk_core/src/kani_proofs.rs`. If `cargo kani` is not installed in WSL, the proptest twin of the same property is the gate and the task report says Kani was not run.

---

### Task 1: The mock host judges safety in collateral per coin

**Files:**
- Modify: `v04/programs/mock_host_core/src/lib.rs` (`is_unsafe`, its unit tests)
- Modify: `v04/harness/src/world.rs` (`MIN_CR_RAY`, `open_unsafe_position`), `v04/sdk/src/session.rs` (`MIN_CR_RAY`), `v04/sdk/examples/slice.rs` (its unsafe-price helper)
- Test: `v04/harness/tests/mock_host.rs`

**Interfaces:**
- Produces: `mock_host_core::is_unsafe(collateral: u128, normalized_debt: u128, price_ray: u128, min_cr_ray: u128) -> bool`, true iff `collateral * RAY * RAY < normalized_debt * min_cr_ray * price_ray` (exact). `harness::world::MIN_CR_RAY == 2 * RAY`.

- [ ] **Step 1: Replace the unit test of `is_unsafe`** with `unsafe_reads_the_price_as_collateral_per_coin`:

```rust
let min = RAY * 3 / 2;
assert!(!is_unsafe(500_000, 600_000, RAY / 2, min));      // ratio 1.67
assert!(is_unsafe(500_000, 600_000, RAY / 2, 2 * RAY));
assert!(is_unsafe(500_000, 600_000, RAY * 9 / 10, min));  // ratio 0.93
assert!(!is_unsafe(1_500, 1_000, RAY, min));              // exactly at the ratio
assert!(is_unsafe(1_499, 1_000, RAY, min));
assert!(!is_unsafe(0, 0, 0, min));
assert!(is_unsafe(u128::MAX / 2, u128::MAX, RAY, min));
assert!(is_unsafe(50_000_000_000, 600_000, 2_000_000 * RAY, u128::MAX));
assert!(!is_unsafe(u128::MAX, 1, 1, u128::MAX));
```

- [ ] **Step 2: Run** `cargo test --locked -p mock_host_core`. Expected: FAIL on the first assertion.
- [ ] **Step 3: Implement** the comparison with a private `mul3_wide(a, b, c) -> [u128; 3]` (most significant limb first) built on the existing `mul_wide`; add `const RAY`. Update the doc comment to state the convention.
- [ ] **Step 4: Run** the same target. Expected: PASS.
- [ ] **Step 5: Add the harness test** `a_position_safe_at_collateral_per_coin_is_not_seized` in `harness/tests/mock_host.rs`: a host with `min_cr_ray = RAY * 3 / 2`, position `(500_000, 600_000)`, price `RAY / 2`; `LiquidatePosition` from the bound engine actor reverts with `host: PositionSafe`; position and vault balance unchanged.
- [ ] **Step 6: Apply R11-2** in `world.rs`, `session.rs` and `slice.rs`; update the expectations R11-2 allows.
- [ ] **Step 7: Run** `cargo test --locked -p harness --test mock_host --test liquidate --test engine_admin --test twap`. Expected: PASS.
- [ ] **Step 8: Gate, then commit** `fix(v04): the mock host judges safety in collateral per coin (ADR-078)`.
- [ ] **Step 9: Ask the user** for the workspace run. Expected: 0 failed. A failure outside R11-2's list is reported, not edited away.

### Task 2: Host interface v3 — a seizure can take part of a position

**Files:**
- Modify: `v04/programs/mock_host_core/src/lib.rs` (`HostMsg::LiquidatePosition`, `PendingLiquidation`, `SeizeOrder`, new `seize_parts`), `v04/programs/mock_host_core/Cargo.toml` (dependency `risk_core`, for `math::mul_div_floor`)
- Modify: `v04/programs/methods/guest/src/bin/mock_host.rs` (`liquidate`, `on_oracle_reply`, `seize`), `v04/programs/methods/guest/src/bin/engine/liquidate.rs:88-92` (the literal)
- Test: `v04/harness/tests/mock_host.rs`

**Interfaces:**
- Produces: `HostMsg::LiquidatePosition { position, custody, reply_to, max_debt: u128, min_remainder: u128 }`; `PendingLiquidation` and `SeizeOrder` end with the same two fields;
  `pub struct SeizeParts { pub collateral: u128, pub debt: u128 }`;
  `pub fn seize_parts(collateral: u128, debt: u128, max_debt: u128, min_remainder: u128) -> SeizeParts`.
- In this task the engine sends `max_debt: u128::MAX, min_remainder: 0`.

- [ ] **Step 1: Write the failing unit tests** in `mock_host_core`:

```rust
#[test] fn partial_seize_is_proportional() {
    assert_eq!(seize_parts(1_000_000, 600_000, 200_000, 50_000),
               SeizeParts { collateral: 333_333, debt: 200_000 });
}
#[test] fn dust_remainder_seizes_fully() {
    assert_eq!(seize_parts(1_000_000, 600_000, 580_000, 50_000),
               SeizeParts { collateral: 1_000_000, debt: 600_000 });
}
#[test] fn max_debt_max_reproduces_full_seizure() {
    assert_eq!(seize_parts(7, 3, u128::MAX, 0), SeizeParts { collateral: 7, debt: 3 });
}
#[test] fn rounding_favours_the_owner() {
    assert_eq!(seize_parts(10, 3, 1, 1), SeizeParts { collateral: 3, debt: 1 });
}
#[test] fn the_rest_is_never_less_collateralised() {   // proptest
    // for any c, d >= 1, max_debt in 1..d: (c - part.collateral) * d >= c * (d - part.debt)
}
```

- [ ] **Step 2: Run** `cargo test --locked -p mock_host_core`. Expected: FAIL (`seize_parts` not found).
- [ ] **Step 3: Implement `seize_parts`:** everything when `debt <= max_debt` or `debt - max_debt < min_remainder`; otherwise `debt = max_debt`, `collateral = floor(collateral * max_debt / debt)`.
- [ ] **Step 4: Carry the two fields** through `liquidate` → `PendingLiquidation` → `SeizeOrder`; `liquidate` asserts `max_debt > 0` with `host: BadMaxDebt`. In `seize`: a full seizure is today's code path; a partial one moves exactly `parts.collateral` out of the vault with the token's transfer message (same actor and VAULT seed as the sweep), keeps `collateral - parts.collateral` and `normalized_debt - parts.debt` in the position, and reports `Seized` with the parts.
- [ ] **Step 5: Add harness tests** in `mock_host.rs`: `a_partial_seizure_leaves_the_rest_of_the_position` (position `(1_000_000, 600_000)`, `max_debt 200_000`, `min_remainder 50_000`: custody holds 333_333, the vault 666_667, the position reads `(666_667, 400_000)`, `Seized` carries `(333_333, 200_000)`); `a_zero_max_debt_is_refused`.
- [ ] **Step 6: Run** `cargo test --locked -p mock_host_core` and `-p harness --test mock_host --test liquidate`. Expected: PASS; `liquidate_opens_an_auction_and_pays_the_keeper` unchanged.
- [ ] **Step 7: Gate, then commit** `feat(v04): host interface v3: max_debt and min_remainder on LiquidatePosition (ADR-078)`.

### Task 3: `RiskArgs` gains the health and chunk fields

**Files:**
- Modify: `v04/risk_core/src/args.rs` (fields, `validate`, new private `check_health_and_chunk`), `v04/risk_core/src/presets.rs`, `v04/risk_core/src/lib.rs` (re-exports)
- Create: `v04/risk_core/src/args_health_tests.rs`
- Modify: every caller of `validate` (the guest's `admin.rs` on `SetCollateral` and `Configure` passes the type's `debt_floor`), `v04/sdk/src/builder.rs` (`recommended_risk_for`), `v04/sdk/src/lib.rs` (re-export), `v04/harness/src/tier2.rs` (`recommended_no_health`)
- Test: `v04/harness/tests/risk_args.rs`

**Interfaces:**
- Produces: the three fields and `validate` signature of R11-5; `pub const HEALTH_SLOPE_MAX_BPS: u16 = 50_000`; `sdk::recommended_risk_for` (R11-7); `harness::tier2::recommended_no_health() -> RiskArgs`.

- [ ] **Step 1: Write the failing tests** in `args_health_tests.rs` (all call `validate` with the three arguments the existing recommended-preset test in `args.rs` uses, plus `debt_floor = 1_000`, on a copy of `RiskArgs::recommended()` with the named change): `legacy_and_recommended_validate`; `slope_above_50_000_is_refused` (50_001 → field `health_slope_bps`; 50_000 accepted); `floor_above_the_max_discount_is_refused` (3_001 → `health_floor_bps`); `floor_without_slope_is_refused` (slope 0, floor 500 → `health_floor_bps`); `chunk_below_the_debt_floor_is_refused` (999 → `max_liquidation_debt`); `chunk_zero_or_at_the_floor_is_accepted` (0 and 1_000).
- [ ] **Step 2: Run** `cargo test --locked -p risk_core --features presets args_health`. Expected: FAIL to compile (unknown fields).
- [ ] **Step 3: Implement** the fields, the bounds and the presets; `check_health_and_chunk` runs last in `validate`.
- [ ] **Step 4: Update callers and literals** (legacy values only), and the encoded-size pins in `msg_tests.rs` (+20 bytes where a `RiskArgs` is counted).
- [ ] **Step 5: SDK test** `recommended_risk_for_halves_the_room_or_turns_chunking_off` in `sdk/tests/builder.rs` (if that file would pass 800 lines, a new `sdk/tests/presets.rs`): `type_cap 1_130_000, penalty 1_300, debt_floor 1_000` → `max_liquidation_debt == 500_000`; `debt_floor 600_000` → 0.
- [ ] **Step 6: Harness test** `set_collateral_refuses_a_chunk_below_the_debt_floor` in `risk_args.rs`: reverts with 6005.
- [ ] **Step 7: Run** `-p risk_core --features presets`, `-p engine_core`, `-p sdk --test builder`, `-p harness --test risk_args`. Expected: PASS.
- [ ] **Step 8: Gate, then commit** `feat(v04): RiskArgs gains the health cap and chunk size`.

### Task 4: Chunked liquidation, room-fitted at the config

**Files:**
- Create: `v04/risk_core/src/chunk.rs`; modify `v04/risk_core/src/lib.rs`
- Modify: `v04/programs/methods/guest/src/bin/engine/liquidate.rs` (`on_liq_ctx`)
- Create: `v04/harness/tests/chunks.rs`

**Interfaces:**
- Consumes: Task 2's `LiquidatePosition` fields; Task 3's `max_liquidation_debt`.
- Produces:

```rust
pub struct Room { pub type_cap: u128, pub type_reserved: u128, pub global_cap: u128, pub global_reserved: u128 }
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkLimit { Unlimited, Debt(u128) }
/// No room for a `debt_floor` chunk while something is reserved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoRoom;
pub fn chunk_limit(room: &Room, penalty_bps: u16, max_liquidation_debt: u128, debt_floor: u128) -> Result<ChunkLimit, NoRoom>
```

- [ ] **Step 1: Write the failing unit tests** in `chunk.rs`:

```rust
let room = |tr, gr| Room { type_cap: 1_130_000, type_reserved: tr, global_cap: 5_000_000, global_reserved: gr };
// legacy: no chunking (R11-3)
assert_eq!(chunk_limit(&room(900_000, 900_000), 1_300, 0, 1_000), Ok(ChunkLimit::Unlimited));
// the configured size binds
assert_eq!(chunk_limit(&room(0, 0), 1_300, 400_000, 1_000), Ok(ChunkLimit::Debt(400_000)));
// the room binds: 1_130_000 - 565_000 = 565_000; floor(565_000 * 10_000 / 11_300) = 500_000
assert_eq!(chunk_limit(&room(565_000, 565_000), 1_300, 800_000, 1_000), Ok(ChunkLimit::Debt(500_000)));
// no room for a floor chunk, something reserved
assert_eq!(chunk_limit(&room(1_129_500, 1_129_500), 1_300, 800_000, 1_000), Err(NoRoom));
// no room, nothing reserved: alone rule (R11-4)
let tiny = Room { type_cap: 500, type_reserved: 0, global_cap: 500, global_reserved: 0 };
assert_eq!(chunk_limit(&tiny, 1_300, 800_000, 1_000), Ok(ChunkLimit::Unlimited));
```

and the proptest `any_unsafe_position_partly_liquidatable_when_room_at_least_chost`: for any room, penalty `<= 3_000`, `max_liquidation_debt >= debt_floor >= 1` with `floor(room * 10_000 / (10_000 + penalty)) >= debt_floor`, the result is `Ok(Debt(m))` with `m >= debt_floor` and `ceil(m * (10_000 + penalty) / 10_000) <= room`.

- [ ] **Step 2: Run** `cargo test --locked -p risk_core chunk`. Expected: FAIL (module missing).
- [ ] **Step 3: Implement `chunk_limit`** per spec §3.5 with R11-3 and R11-4; reserved amounts above a cap count as no room (`saturating_sub`).
- [ ] **Step 4: Wire `on_liq_ctx`:** build `Room` from `collateral.type_cap/type_reserved` and `cfg.global_cap/global_reserved`; `Err(NoRoom)` fails with the refusal the quote returns for a full cap today (6033), before any message is sent; `Unlimited` sends `max_debt: u128::MAX`; `Debt(m)` sends `max_debt: m`; `min_remainder` is `collateral.debt_floor` in both cases.
- [ ] **Step 5: Write the harness tests** in `chunks.rs` (fixture: `World::new_tier2` with `recommended_no_grace()` plus `max_liquidation_debt`, a position several chunks large, constant price): `oversized_position_is_liquidated_in_chunks` (every auction's `debt_principal <= max_liquidation_debt` except the last; the position ends at `(0, 0)`); `chunk_fits_the_free_room` (with an auction already reserving, the next chunk's `amount_to_raise <= room`); `chunks_use_increasing_nonces` (record count 0, 1, 2); `split_liquidation_neutrality` (each chunk and one full liquidation in a twin world are bought out at `start_ms`: total `debt_raised` equal, total `collateral_sold` within one unit per chunk); `capacity_refusal_moves_nothing` (6033; position, record count and host `pending` unchanged); `a_dust_remainder_over_the_room_is_refused_when_not_alone` (Review Focus 4).
- [ ] **Step 6: Run** `-p risk_core chunk`, `-p harness --test chunks --test liquidate`. Expected: PASS.
- [ ] **Step 7: Gate, then commit** `feat(v04): chunked liquidation fitted to the free room (ADR-078)`.
- [ ] **Step 8: Ask the user** for the workspace run. Expected: 0 failed.

### Task 5: The health cap as a pure rule

**Files:**
- Create: `v04/risk_core/src/health.rs`; modify `v04/risk_core/src/lib.rs`, `v04/risk_core/src/kani_proofs.rs`

**Interfaces:**
- Produces:

```rust
pub struct HealthInput { pub collateral: u128, pub debt: u128, pub p_liq_ray: u128, pub min_cr_ray: u128 }
/// 0..=10_000: how far below the host's minimum ratio the position is at `p_liq_ray` (R11-6).
pub fn under_bps(input: &HealthInput) -> u16
/// min(sched_max, max(floor, sched_first, under * slope / 10_000)).
pub fn discount_cap_bps(under_bps: u16, slope_bps: u16, floor_bps: u16, sched_first_bps: u16, sched_max_bps: u16) -> u16
/// The schedule with every discount capped; `slope_bps == 0` returns it unchanged.
/// `None` is unreachable (a capped valid schedule is valid); the engine maps it to `EngineError::Math`.
pub fn cap_schedule(schedule: &Schedule, input: &HealthInput, slope_bps: u16, floor_bps: u16) -> Option<Schedule>
```

- [ ] **Step 1: Write the failing tests** in `health.rs`, all on the schedule `[(0, 200), (2_700_000, 1_000)]`, `P = RAY / 2`, `min_cr = 2 * RAY`, `D = 600_000`, slope 10_000, floor 500 unless stated:
  - `standard_scenario_under_is_1666`: `C = 500_000` → `under_bps == 1_666`.
  - `barely_unsafe_owner_capped_at_the_floor`: `C = 599_000` → `under_bps == 16`, points `[(0, 200), (2_700_000, 500)]`.
  - `deep_underwater_keeps_the_full_schedule`: `C = 100_000` → `under_bps == 8_333`, schedule unchanged.
  - `cap_never_below_the_start_discount`: floor 100, `C = 700_000` → points `[(0, 200), (2_700_000, 200)]`.
  - `safe_at_engine_price_gets_the_floor`: `C = 700_000` → `under_bps == 0`, last point 500.
  - `slope_scales_the_cap`: `C = 599_000`, slope 50_000, floor 0 → `discount_cap_bps == 200` (80 is below the start discount).
  - `slope_zero_is_the_identity`: any input, slope 0 → the same schedule.
  - `capped_schedule_validates` (proptest): any valid schedule and input → `Some`, first point unchanged, non-decreasing, every discount `<=` the original.
  - `extreme_inputs_saturate_and_never_refuse`: `min_cr = u128::MAX` → `under_bps == 10_000`; `p_liq_ray = 1` with `C = u128::MAX` → 0; `D = 0` → 0; `p_liq_ray = 0` → 0; each with `cap_schedule(..).is_some()`.
  - `health_cap_within_floor_and_schedule_prop` (proptest): for `first <= max <= 3_000`, `floor <= 3_000`, any `under <= 10_000` and slope `<= 50_000`: `first <= cap <= max`; and `cap >= min(max, max(floor, first))`.
- [ ] **Step 2: Run** `cargo test --locked -p risk_core health`. Expected: FAIL (module missing).
- [ ] **Step 3: Implement** with `math::mul_div_floor` / `mul_div_ceil`, mapping each `Err` as R11-6 says.
- [ ] **Step 4: Add the Kani proof** `health_cap_within_floor_and_schedule` (the property of the proptest twin, over `discount_cap_bps`). Run it per R11-10.
- [ ] **Step 5: Run** `cargo test --locked -p risk_core --features presets`. Expected: PASS.
- [ ] **Step 6: Gate, then commit** `feat(v04): health-aware discount cap as a pure rule (ADR-077)`.

### Task 6: The engine caps the schedule at `Seized`

**Files:**
- Modify: `v04/engine_core/src/scratch.rs` (`PendingObserve.min_cr_ray: Option<u128>`, `QuoteCtx.min_cr_ray: u128`, both last), `v04/engine_core/src/msg.rs` (`LiqCtx`, `Open`), `v04/engine_core/src/liquidation.rs` (`quote_seized`), `v04/engine_core/src/msg_tests.rs` (size pins)
- Create: `v04/engine_core/src/liquidation_health_tests.rs`
- Modify: guest `observe.rs` (store `params.min_cr_ray` beside the redemption price at the host reply; pass it in `liquidate_then`), `engine.rs` (dispatch), `liquidate.rs` (`LiqCtx` struct, `Open` literal), `auction.rs` (`OpenArgs`, `QuoteCtx` literal)
- Create: `v04/harness/tests/health_cap.rs`

**Interfaces:**
- Consumes: Task 5's `cap_schedule` and `HealthInput`; Task 3's two health fields; Task 4's chunks.
- Produces: `quote_seized` caps with `HealthInput { collateral: report.collateral, debt: report.nominal_debt, p_liq_ray: ctx.price_ray, min_cr_ray: ctx.min_cr_ray }` and uses the capped schedule for the quote's parameters, the stale cap, `Auction::open` and the stored snapshot.

- [ ] **Step 1: Write the failing `engine_core` tests** in `liquidation_health_tests.rs` (a `QuoteCtx` with the Task 5 schedule, price `RAY / 2`, `min_cr_ray 2 * RAY`, report `(599_000, 600_000)`): `legacy_slope_leaves_the_schedule_untouched` (slope 0: the opened auction's schedule equals the type's); `the_opened_auction_stores_the_capped_schedule` (slope 10_000, floor 500: last point 500); `the_stale_cap_uses_the_capped_schedule` (D4 on: `stale_cap_ray == stale_cap(price, capped)`).
- [ ] **Step 2: Run** `cargo test --locked -p engine_core liquidation_health`. Expected: FAIL to compile (`min_cr_ray` missing).
- [ ] **Step 3: Implement** the plumbing and the cap. The quote reads the Observe block's `min_cr_ray`; a missing value at `liquidate_then` is the same refusal as a missing redemption price.
- [ ] **Step 4: Write the harness tests** in `health_cap.rs` (fixture: `World::new_tier2(recommended_no_grace())`): `health_cap_is_snapshotted_at_seize` (after `Liquidate` of `(599_000, 600_000)`, the auction's last discount is 500; a later `SetCollateral` with slope 0 leaves it 500); `capped_auction_still_clears_at_the_floor` (past the schedule's end, a bid fills at a 5 % discount and the auction settles); `a_chunk_has_the_health_of_its_position` (chunking on: both chunks carry the same capped schedule); `a_setting_change_between_chunks_binds_only_the_next_chunk` (Review Focus 5).
- [ ] **Step 5: Run** `-p engine_core`, `-p harness --test health_cap --test liquidate --test bid --test stale_bids --test twap`. Expected: PASS. Apply R11-8 only where a pre-existing test moves, and report it.
- [ ] **Step 6: Gate, then commit** `feat(v04): the discount cap is written into the auction's schedule at Seized (ADR-077)`.
- [ ] **Step 7: Ask the user** for the workspace run. Expected: 0 failed.

### Task 7: The stairstep preset

**Files:**
- Modify: `v04/risk_core/src/presets.rs`, `v04/sdk/src/lib.rs` (re-export `stairstep`, `stairstep_private`, `PRIVATE_BID_PROVE_MS`)
- Create: `v04/harness/tests/stairstep.rs`

**Interfaces:**
- Produces:

```rust
/// Proving time of a non-final bid's three executions, ms (`docs/design-log.md:811`; re-measured in M4).
pub const PRIVATE_BID_PROVE_MS: u64 = 938_200;
/// `levels` flat steps of `step_ms`, joined by 1 ms risers; point k is `start_bps + k * rise_bps`.
pub fn stairstep(start_bps: u16, rise_bps: u16, levels: u8, step_ms: u64) -> Result<Schedule, ConfigError>
pub fn stairstep_private() -> Schedule   // stairstep(200, 250, 4, 1_800_000)
```
  `levels == 0` → `ConfigError::EmptySchedule`; `levels > 4` → `TooManyPoints`; a discount that overflows `u16` → `DiscountAboveMax`; everything else is `Schedule::new`'s verdict.

- [ ] **Step 1: Write the failing tests** in `presets.rs`: `stairstep_is_a_valid_schedule` (`stairstep_private().points()` equals `[(0,200),(1_799_999,200),(1_800_000,450),(3_599_999,450),(3_600_000,700),(5_399_999,700),(5_400_000,950)]`); `stairstep_quote_constant_within_a_step` (`discount_ray` equal at 0, 1 and 1_799_999; equal at 1_800_000 and 3_599_999; the two values differ); `the_riser_has_no_interior_millisecond` (`discount_ray(1_799_999)` is 200 bps and `discount_ray(1_800_000)` is 450 bps); `stairstep_refuses_bad_shapes` (levels 0, levels 5, `step_ms 1`, `stairstep(200, 1_000, 4, 60_000)` above the 3_000 maximum); `one_level_is_a_flat_schedule`.
- [ ] **Step 2: Run** `cargo test --locked -p risk_core --features presets stairstep`. Expected: FAIL (not found).
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Write `harness/tests/stairstep.rs`:** `stairstep_step_exceeds_measured_private_proving_time` (asserts `1_800_000 > PRIVATE_BID_PROVE_MS * 3 / 2 + engine_core::check::MAX_SLACK_MS`, i.e. `> 1_707_300`); `stairstep_auction_quote_survives_a_proving_window` (a type whose schedule is `stairstep_private()`; after `Liquidate`, the simulated quote of the same bid at `start + 60_000` and at `start + 60_000 + 1_407_300` is identical; at `start + 1_800_000` it is larger).
- [ ] **Step 5: Run** `-p risk_core --features presets`, `-p harness --test stairstep`. Expected: PASS.
- [ ] **Step 6: Gate, then commit** `feat(v04): stairstep schedule preset for private bidding (ADR-079)`.

### Task 8: Cycles and the e2e stage

**Files:**
- Modify: `v04/harness/tests/cycles_tier2.rs`, `v04/CYCLES.md`, `v04/sdk/examples/tier2.rs`, `v04/scripts/e2e.sh` (header and the `tier2` stage)

**Interfaces:**
- Consumes: everything above.

- [ ] **Step 1: Re-measure** the `Liquidate` rows of `cycles_tier2` with the health cap on, at both prices, and add a row `Liquidate (chunk)` with `max_liquidation_debt` binding. The existing assertion `<= 1_000_000` stays; a measured row above it is reported as BLOCKED, not relaxed. Rows of `Bid`, `ObserveFeed`, `SetCollateral` must not move by more than the `SetCollateral` message growth; the report gives before and after.
- [ ] **Step 2: Update `v04/CYCLES.md`** from the measured rows (Before columns from the Plan 10 table).
- [ ] **Step 3: Extend the `tier2` e2e stage** after `grace_refused`, keeping every earlier step's values: one `SetCollateral` that turns on the health cap (10_000 / 500) and a chunk size that splits a new position P4 into exactly two chunks; then `Liquidate` P4 twice. The stage prints `health_cap ok: <last discount bps>` (read from the first auction) and `chunks ok: nonces <n>,<n+1>`, and fails with a clear message if P4 is not at `(0, 0)` after the second.
- [ ] **Step 4: Run** `-p harness --test cycles_tier2 --test cycles`, then the local e2e `tier2` stage (`v04/scripts/e2e.sh`, about 25 min, detached). Expected: PASS; the two new lines appear.
- [ ] **Step 5: Gate, then commit** `feat(v04): cycles re-measured; tier2 e2e shows the health cap and a chunked liquidation`.
- [ ] **Step 6: Ask the user** for the workspace run. Expected: 0 failed.

### Task 9: Docs and generators

**Files:**
- Modify: `docs/design-log.md` (ADR-077, ADR-078, ADR-079 in the existing format), the spec (as-built notes under §3.4, §3.5, §3.6, including R11-1..R11-4 as recorded deviations), `REQUIREMENTS.md` (F1 chunks, F2 health cap and the v04 schedule-change test, R3/P2 notes), `docs/architecture/f8-parameters.md` (three fields with bounds and both presets), `docs/architecture/pricing-model.md` (§1 health cap; the stairstep recommendation), `docs/architecture/hooks.md` and the dependency table (host interface v3; the price convention), `v04/README.md`, `README.md` (generator only)

- [ ] **Step 1: Write the docs** listed above. ADR-078 states both halves (convention fix, v3 interface) and that `max_debt = u128::MAX` reproduces v2.
- [ ] **Step 2: Regenerate** the test counts (`scripts/count-tests.py`) and the refusal-code catalogue (`scripts/gen-refusal-codes.py`; expected: no diff, no code was added).
- [ ] **Step 3: Run** `python3 -m unittest discover -s scripts/tests -v`, `scripts/check-requirements.py`, `scripts/check-frozen-v024.sh`, `scripts/check-guests.sh --sha-only`. Expected: all exit 0.
- [ ] **Step 4: Commit** `docs: Plan 11 — health cap, chunked liquidation, stairstep preset; ADR-077 to ADR-079`.

The proposal draft's F1/F2 and host-interface rows live in the other checkout (`lez-auction-engine/docs/outreach/`, untracked) and are the author's to update.
