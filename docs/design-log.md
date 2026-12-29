# Design Log

Every spike outcome is appended here as a new ADR or an amendment.

ADRs are numbered in decision order and appear in the order they were written, so the numbering is not always monotonic in the file (ADR-028, ADR-029 and ADR-031 appear after ADR-030; ADR-035 appears after ADR-036).

## ADR-001: Track B Toolchain

**Context**
RFP-014 was developed against LEZ v0.2.4, SPEL `1ef0500f`, and Rust 1.94.0. The public testnet moved to v0.3.0 on 2026-10-01, but SPEL has no v0.3 support yet, and the RFP requires SPEL. Using Track B (v0.2.4) lets us deliver the PoC now.

**Options**
- (A) Track B: build against LEZ v0.2.4, SPEL, and deliver on v0.2.4 logic.
- (B) Track A: wait for SPEL v0.3 support; deliver to the public testnet.

**Decision**
Use Track B with a pure core crate (`auction_core`) that is LEZ-independent. All on-chain logic lives in `auction_core`, and the SDK keeps an encoding seam so the v0.3 port is rewritable in the program layer only.

**Trade-offs**
The public testnet deployment is blocked until SPEL supports v0.3. The v0.3 port is planned in `docs/v03-port-plan.md` and assigned to milestone M6.

**Status**
Accepted (spec v5)

---

## ADR-002: Standalone Repo with Upstream Hooks

**Context**
The engine uses three new LEZ program instructions in the stablecoin: `set_liquidation_engine`, `liquidate_position`, and `engine_freeze_new_debt`. These are offered upstream as a PR to the stablecoin (lez-programs).

**Options**
- (A) Embed a vendored copy of the stablecoin and modify it locally.
- (B) Vendor the stablecoin cleanly, offer hooks upstream as a PR, and integrate them locally after acceptance.

**Decision**
Vendor lez-programs `64c0120` as-is, append the new instructions to both the enum and guest functions (keeping IDL order intact per spel-cli fact §3.2), and offer the hooks upstream. The PoC runs with the vendored+patched version while the PR is reviewed.

**Trade-offs**
The hook placement is inflexible: new instructions must append, not insert, so the enum index equals the IDL index.

**Status**
Accepted (spec v5)

---

## ADR-003: GEB Increasing-Discount Auction with Maker Rails

**Context**
The collateral auction (F6) needs a pricing model that is both efficient (single-pass discount evaluation) and robust to parameter changes (the price is re-read at every bid, so a restart would only reset the discount from its maximum back to the start). Reflexer's GEB uses an increasing-discount design; Maker uses caps and dust rules for safety.

**Options**
- (A) Maker-style fixed-price auction with expiry and restart.
- (B) GEB-style increasing Dutch auction with no restart and no expiry.
- (C) Hybrid: GEB pricing, Maker safety rules (caps, dust, keeper reward carved from penalty).

**Decision**
Use GEB increasing-discount design (no restart, no expiry) combined with Maker safety rails: keeper reward carved from the penalty (not extra), caps that reserve collateral (with an oversized-alone rule), dust rules per minimum bid and debt floor, and slippage bounds on every bid.

**Trade-offs**
An unsold auction keeps its cap reservation indefinitely; the lot sits at max discount. This is visible in the CLI/GUI and documented in `THREAT_MODEL.md`. Partial liquidation (M1) reduces this impact.

**Status**
Accepted (spec v5)

---

## ADR-004: LiquidationRecord Nonce Addressing

**Context**
Auction PDAs must be precomputable at signing time (§3.2). A position can be liquidated multiple times, and accounts cannot be released. A clock-based seed is unknowable at signing time.

**Options**
- (A) Use a global sequence counter; concurrent keepers would collide.
- (B) Use a per-position counter in a `LiquidationRecord` PDA; increment on each liquidation.
- (C) Use a hash of (position, timestamp); breaks at signing time.

**Decision**
Create a `LiquidationRecord` PDA on first use (Claim::Pda), keyed by position. Liquidation asserts `nonce == record.count`, increments, and uses the tuple `(position, nonce)` in the auction seed. This lets the keeper precompute the auction address before signing.

**Trade-offs**
None significant. The record is created once and persists.

**Status**
Accepted (spec v5)

---

## ADR-005: Band-Clamped Market Price with Strict Validity

**Context**
The oracle provides collateral per stablecoin. The price must be fresh, confident, and not wildly inverted. No fallback is acceptable (RFP R2).

**Options**
- (A) Use the raw oracle price; accept staleness.
- (B) Fall back to the redemption price R if the oracle is stale.
- (C) Validate freshness, confidence, and a band `[R/2, 2R]`; pause if invalid.

**Decision**
Validate:
- Age: `now − M.timestamp ≤ max_oracle_age_ms`
- Confidence: `M.confidence_interval · 1e4 ≤ max_conf_bps · M.price`
- Band: `R/2 ≤ M.price ≤ 2R` (detects mis-scaled or inverted feeds)

Clamp to the band: `P = clamp(M.price, R·lo_bps/1e4, R·hi_bps/1e4)` with defaults `lo = 9000, hi = 11000`.

If any check fails, pause the instance. No fallback.

**Trade-offs**
The confidence check never triggers with producers that write 0 (documented in `REQUIREMENTS.md`). TWAP live in M2 once the scale question is settled upstream.

**Status**
Accepted (spec v5)

---

## ADR-006: Piecewise-Linear Discount Schedule

**Context**
Discount rates evolve over auction time. The schedule must be efficient (computed on every bid) and safe (bounded, no sudden changes).

**Options**
- (A) Exponential decay: fast convergence, hard to reason about.
- (B) Stairstep: discrete jumps, griefable at transitions.
- (C) Piecewise-linear: simple, predictable, snapshots well.

**Decision**
Use a piecewise-linear table of up to 8 `(elapsed_ms, bps)` points. Time is strictly increasing, discount non-decreasing. Hard max is 3000 bps. The schedule is snapshotted into each auction. Discount `d` is interpolated in RAY and rounded down. Default (RAI): 2% → 10% over 45 min, then held.

**Trade-offs**
Eight points is a conservative limit to avoid griefing via complexity.

**Status**
Accepted (spec v5)

---

## ADR-007: Type-Level Pause Clock with Frozen Discount

**Context**
An invalid oracle feed should pause liquidations without pausing the whole stablecoin. Pauses may end and resume. The discount should not advance while paused.

**Options**
- (A) Global pause; affects all collateral types.
- (B) Per-type pause with a clock; lets other types continue.

**Decision**
Pause clock lives in `CollateralConfig` (per type, and there is one type per host). Effective elapsed time is:
`t_eff = (now − start) − (paused_total − auction.type_paused_total_at_start) − (paused_since ? now − max(paused_since, start) : 0)`, floored at 0.

When the feed becomes invalid, start the pause clock. When it becomes valid again and there is no admin pause, close the clock.

When a stale period starts (onset, decision in spike S5):
- (a) at observation time; or
- (b) at `last_seen_oracle_ts + max_age`; or
- (c) (b) bounded by the oracle's history.

Acceptance: a property test shows that adversaries controlling oracle-update or observation timing get no more discount than the schedule gives over unpaused time, within one block.

**Trade-offs**
Onset precision is a residual risk documented in `THREAT_MODEL.md`.

**Status**
Accepted (S5): `DerivedFromOracle`, option (b). Assumes every t_eff evaluation is preceded by a pause observation at the same instant; see docs/spikes/S5.md

---

## ADR-008: No On-Chain Auction List; Block-Scan Discovery

**Context**
Clients need to find live auctions. An on-chain list could be griefed into exhaustion and costs cycles to maintain.

**Options**
- (A) Keep a `live_auctions` list on-chain; expensive and griefable.
- (B) Clients scan blocks for transactions listing `EngineConfig`; O(blocks) off-chain.

**Decision**
No on-chain list. Every `liquidate` includes `EngineConfig` in its accounts, so the block scanner keeps transactions that mention it and derives auction PDAs from `(position, nonce)`, reading status on-demand.

**Trade-offs**
Off-chain work; no real-time push. Mitigated by a UI/CLI "Rescan" button and a persisted cursor tracking the last scanned block.

**Status**
Accepted (spec v5)

---

## ADR-009: Nonce-Based Transaction Confirmation

**Context**
LEZ v0.2.4 has no `poll_transaction_status` (that arrives in v0.3). We need to know if a submission succeeded or was dropped.

**Options**
- (A) Sleep and retry; unreliable.
- (B) Poll the signer nonce; indirect but available in v0.2.4.
- (C) Use an indexer; not available to the PoC.

**Decision**
Record signer nonce `n0` and block height `h0`. Submit, then poll the nonce every 2 s.
- `nonce > n0` → **Included**.
- Still at `n0` at `h0 + 5` → **Dropped** (re-quote and resubmit).

**Trade-offs**
Switches to `poll_transaction_status` after v0.3 port.

**Status**
Accepted (spec v5)

---

## ADR-010: Debt-First Payment; Penalty to Buffer

**Context**
When a bidder fills an auction, they pay with stablecoin (burn debt) and collateral goes out. Surplus goes to the protocol. How is the payment split?

**Options**
- (A) Penalty first, then debt: surplus accrues early.
- (B) Debt first, then penalty: simpler accounting, penalty feeds the buffer.

**Decision**
Debt-first:
1. Burn the debt part from the bidder.
2. Transfer the penalty part to `SurplusBuffer`.
3. Transfer collateral to the bidder.

Accounting is engine-only; the buffer is a single stablecoin holding outside the host's accounting.

**Trade-offs**
None significant.

**Status**
Accepted (spec v5)

---

## ADR-011: UI on Basecamp Color Grid and AppManagerView Layout

**Context**
The GUI is built on Basecamp's design system. It must respect the theme and fit the AppManager layout.

**Options**
- (A) Custom colors; won't integrate.
- (B) Use Basecamp's `Logos.Theme` and `Logos.Controls` tokens; integrates cleanly.

**Decision**
Build on Basecamp's color grid and AppManagerView layout. The primary button has a black label (audit outcome).

**Trade-offs**
Constrained by existing Basecamp design; no custom brand colors.

**Status**
Accepted (spec v5)

---

## ADR-012: Full Seizure with Oversized-Alone Rule; No Restart or Expiry

**Context**
An auction can be larger than the type cap. Should it be blocked? Should unsold lots expire?

**Options**
- (A) Reject oversized positions; limits usability.
- (B) Allow oversized but hold both caps; caps themselves become restrictive.
- (C) Allow oversized alone (if all existing caps are free, liquidate alone).

**Decision**
(C): An oversized position `(amount_to_raise > cap − reserved)` is allowed only if both type and global reservations are 0 (it goes alone). When it settles, it releases its (over-size) reservation. There is no restart. The price is re-read at every bid, so a restart would only reset the discount from its maximum back to the start. There is no expiry: `redo` in Maker exists because Maker fixes the starting price; we don't. Expiry would book a shortfall while unsold collateral exists (minting against recoverable debt, dilution without loss). Instead, unsold auctions sit at max discount until settled.

Vault sweep (full seizure only): the hook requires vault balance ≥ position collateral (not equal); on full seizure, transfer the **whole** vault balance, sweeping any donations. Shortfall is booked only when the lot is exhausted.

**Trade-offs**
One oversized auction at a time can hold the global cap. This is documented in `THREAT_MODEL.md` as an accepted residual. Partial liquidation (M1) reduces the impact.

**Status**
Accepted (spec v5)

---

## ADR-013: Engine-First PoC with Thin GUI; F4/F5 in the PoC

**Context**
The RFP and the timeline push for early engagement. The UI is "a separate RFP" (ecosystem#210). The engine and F4/F5 are the core of the RFP.

**Options**
- (A) Full GUI in the PoC; 2–3 weeks for UI polish.
- (B) CLI only; no visual proof.
- (C) Engine + F4/F5 + thin GUI; 2 days for the Live view and bid flow.

**Decision**
(C): Build the engine first, then F4/F5 (debt and surplus auctions with mock token), then a thin GUI showing the Live auctions view and bid flow. The At-risk positions view, full confirmation dialog, and state variants are designed (in `docs/design/ui/`) but unbuilt; they move to M5 or the separate UI RFP. The CLI carries the full PoC demo.

**Trade-offs**
The GUI is not a showcase; the CLI demo is. If schedule slips, the GUI is cut first (cut order ADR-015).

**Status**
Accepted (spec v5)

---

## ADR-014: Withdrawn

Recorded a bid price, which is not an engineering decision. Removed on 2026-12-22: the RFP process asks for pricing
in private. The number is kept so that later references do not shift.

---

## ADR-015: Cut Order: GUI, Then Two-Instance Test, Then Kani

**Context**
If the schedule slips, some scope must be descoped. What order?

**Options**
- (A) Cut core first; lose the point of the PoC.
- (B) Cut systematically: non-critical UI, then tests, then tooling.

**Decision**
Never cut: engine, hooks, F4/F5, CLI, real-proof CI.
Cut in order:
1. GUI: the CLI demo carries U2–U5, and full GUI moves to M5.
2. Two-instance R4/R5 test: single-instance pause and per-type tests stay; two-instance moves to M2.
3. Kani: proptest and differential model remain; Kani moves to M6.

**Trade-offs**
The R4/R5 test and Kani are not on the critical path.

**Status**
Accepted (spec v5)

**Update (Plan 1, Task 12)**
The Kani proofs are written (`crates/auction_core/src/kani_proofs.rs`, behind `cfg(kani)`) but were not run in Plan 1: Kani does not support Windows, the development platform. Execution moves to M6 per this ADR; the proptest suite and the Python differential model remain the Plan 1 gates.

Kani `schedule_bounded` unwind(3) unverified; revisit at M6.

---

## ADR-016: Final Partial-Capable Hook Shape

**Context**
Partial liquidation (M1) requires the hook to accept amounts smaller than the full position. The final shape must be future-proof.

**Options**
- (A) `liquidate_position(pc)`: full only. Breaks at M1.
- (B) `liquidate_position(collateral_to_seize, normalized_debt_to_cover)`: supports any amounts now.

**Decision**
(B): The PoC passes full amounts `(collateral_amount, normalized_debt)`, so M1 is an engine-only change with no second upstream PR. The host enforces a proportionality bound (owner protection independent of engine correctness):
`collateral_to_seize ≤ min(Position.collateral_amount, ceil(Position.collateral_amount · normalized_debt_to_cover / Position.normalized_debt · (1e4 + MAX_PENALTY_BPS) / 1e4))`

*Amended by ADR-026 (Task 5 review): the rounding is `floor`, not `ceil`.*

Vault sweep applies on full seizure only: transfer the entire vault balance (sweeping donations).

**Trade-offs**
None; this is the final shape.

**Status**
Accepted (spec v5)

---

## ADR-017: F4/F5 Safety: Absolute Mint Cap, Oracle Clamp, Logged Prices

**Context**
F4 (debt auction) and F5 (surplus auction) need to start protocol-token minting and burning safely. The mint cap and oracle behavior are critical.

**Options**
- (A) Derive mint cap from price; oracle moves break the cap.
- (B) Absolute mint cap, optional oracle with fallback, logged admin price changes.

**Decision**
(B): An absolute mint cap (demo: 5,000 mock tokens) set at init and never price-derived. The `protocol_token_ref_price` is an admin parameter (RAY). Optionally, if `protocol_token_oracle_id` is set and valid, override it, clamped to ±20% of the admin price (a manipulated oracle cannot move it further). An invalid optional oracle falls back to the admin price; it does not pause.

The `bad_debt_freeze_threshold` is an absolute value set by the admin, default 1,000 LSC, bounded to ≥ `debt_lot`. This is an interpretation of F4.

`check_solvency` freezes only when `unbacked_debt > bad_debt_freeze_threshold` AND one of:
- (a) `protocol_token.is_none()` (no protocol token configured); or
- (b) `freeze_on_bad_debt` is true, no debt auction is live, and `start_debt_auction` would revert with exactly one of: `MintCapConfig`, `MintAuthorityMissing`, or `ProtocolTokenMismatch`.

If a debt auction is live, `check_solvency` reverts with `RecoveryInProgress` and freezes nothing. With a protocol token configured and working, `check_solvency` never freezes, even if debt auctions keep closing untaken.

**Trade-offs**
With a working protocol token configured, `check_solvency` never freezes, even if debt auctions keep closing untaken (accepted residual recorded in `THREAT_MODEL.md`; governance monitors). The freeze threshold departs from F4's literal "exceeds the buffer" wording but prevents one-unit rounding errors from freezing the system.
- `start_amount == 0` is reported as `MintCapConfig` and is therefore freeze-eligible (ADR-024).

**Status**
Accepted (spec v5)

---

## ADR-018: S1 Outcome: Toolchain, Multi-Instance Build, Chained-Call Budget

**Context**
Spike S1 (docs/spikes/S1.md) ran the pinned toolchain end to end: logos-execution-zone v0.2.4 (`47eba256`), lez-programs `64c01210`, risc0-zkvm 3.0.5.

**Decision**
- Confirmed commands: Docker guest build `make build-programs` (output `target/guest/*.bin`, deterministic; token and twap_oracle ImageIDs equal the live testnet ones), standalone sequencer `sequencer_service <config> --home .. -p 3040` with `RISC0_DEV_MODE=1`, wallet `deploy-program`, `spel` for instructions, offscreen Basecamp bundle with the inspector on 3768. Caveat: the inspector answered on :3768, but lez_core load into Basecamp is NOT verified (0 `lez_core` matches in logs/basecamp*.log although s7/user/modules/lez_core existed); Plan 4 must first confirm it loads. The Basecamp revision built was not recorded (floating ref; bundle store path in S1.md). Details and environment workarounds are in S1.md and `spikes/s1/run.sh`.
- Second host build: `#[used] static HOST_INSTANCE_TAG: [u8; 8] = *b"INST-B01";` in the stablecoin guest changes the ImageID (A `c655d477...`, B `6032adb2...`); other guests stay byte-identical. Two instances run independently with separate PDAs and oracles.
- Chained-call budget: `MAX_NUMBER_CHAINED_CALLS = 10`; public txs may run 11 programs, private 10. Modelled liquidate (hook, init-holding, withdraw_collateral, token transfer) = 4 executions, 865,665 cycles excluding the hook. Re-measure with the real hook in Plan 3.
- Module-builder pin for Plan 4 (from lez-programs/flake.lock; absent from the Basecamp master lock, so not proven to match the Basecamp build): `logos-module-builder` `6ef42ea8661121831ece79e6b702e27ac1cf46e7`, with lez_core `acf0cd501b262c4c15969e3735e85318297b85bf`.
- Operational constraints: signers must be `auth-transfer init`-ed before first use (a default-owned account can sign a stablecoin tx only once); spel at this rev cannot encode i128. Consequence: the stablecoin controller gains are i128; the u128 IDL copy only works for non-negative values (0 was used for both instances), so Plan 2/3 clients or tests that need signed gains need another encoder or a spel fix.

**Trade-offs**
Heavy, slow builds (about 70 min cold guests, 75 min lez_core from source); network flakiness needed retries. The hook cost is not yet measured.

**Status**
Accepted (S1)


---

## ADR-019: S2 Outcome: Host Authentication of the Engine via Caller Program ID plus Engine Authority PDA (Variant C)

**Context**
Spike S2 (docs/spikes/S2.md) compared three guards for calls from the host program into engine-only entry points (`liquidate_position`, `engine_freeze_new_debt`): A, `caller_program_id == stored engine program id`; B, the stored engine authority PDA is authorised in the call; C, both. Tested in-process on lee v0.2.4 (`47eba256`) with SPEL `1ef0500f` and risc0-zkvm 3.0.5. The brief's four tests (legitimate call, direct call, impostor program, user-signed tx listing the PDA) all pass for all three variants and originally selected B. Fix round 1 added a fifth attack, authorisation laundering: lee propagates authorisation down the call chain (`validated_state_diff/mod.rs:262-290`, monotonically growing authorised set), so if the engine chains with the `ENGINE_AUTH` seeds to any program X, X can chain to `callee.guarded_*` with the PDA authorised and B accepts it. The spike's `call_guarded` takes a caller-supplied program id, which makes this reachable. Test results: B accepts the laundered call (the bypass); A and C reject it with `guard A: caller program is not the engine program`.

**Decision**
Variant C (A and B together). The brief's decision rule ("cheapest variant passing all four tests") rested on an incomplete attack set and is superseded by the spec's requirement that only the engine can invoke the hook. A's check uses the immediate caller, which lee enforces per call (`MismatchedCallerProgramId`, `validated_state_diff/mod.rs:184-191`). Cycles of the legitimate transaction (caller + callee, 2 executions): A 367,644, B 372,606, C 372,891; C costs +285 over B (+0.08%) and +5,247 over A (+1.43%).
B's guarantee, stated correctly: the engine authority PDA is authorised somewhere in the chain that led to the call; it does not say the engine is the caller.
Invariants for Plan 2 (defence in depth): (i) the engine never authorises `ENGINE_AUTH` for any program other than the stored host program id (no caller-supplied program ids); (ii) the host never chains to an untrusted or user-chosen program while the engine authority is authorised in its call.
(iii) Confused deputy: every engine instruction that supplies the `ENGINE_AUTH` seeds derives the callee program id and the hook arguments (amounts) only from engine-validated on-chain state read in the same transaction. Any caller-supplied account id (e.g. `position`) is re-derived or checked against `EngineConfig` (host program id, `ProtocolParameters`, stablecoin definition) before it is forwarded. `ENGINE_AUTH` seeds are supplied only on calls to the stored host program. Every other program reachable later in the same transaction (token) is a pinned program id, never user-chosen, because lee keeps an authorised account authorised for later calls in the chain.

**Trade-offs**
- Zero ids: SPEL sets `ctx.caller_program_id` to zeros for top-level calls (`spel-framework-core/src/context.rs:30-33`), so A and C accept a direct call if the stored `engine_program_id` is zero or uninitialised. The config initialiser must reject zero program ids and zero authorities (Plan 2 test). The config was inserted with `force_insert_account`; creation and rotation are untested.
- Private path untested, wider scope: in the circuit `authorized_accounts` is one set for the whole transaction (`privacy_preserving_circuit/src/execution_state.rs:54,601-608`), so laundering reaches sibling calls too; forgery is still blocked (`output.rs:38`, `circuit/mod.rs:420-433`, `execution_state.rs:285-305`); a PDA first seen inside a chained call is not seed-checked in the Vacant branch, so the engine must list the authority in its own accounts. `caller_program_id` is enforced in the circuit per call (`execution_state.rs:164-170`), so C's immediate-caller check holds there, but this is from source reading only; a private-path test is an open item for Plan 2.
- Both A and B bind to the engine ImageID (PDA derived from the program id): a second or upgraded engine needs its own stored config.
- Upstream fit of B: the stablecoin uses plain `is_authorized` assertions (`lez-programs/programs/stablecoin/src/checks.rs:109`, `src/freeze.rs:58`); those have the same laundering property when the authority is a PDA. The upstream hook PR must either add an immediate-caller check to those paths or document that admin and freeze authorities must stay user keys.
- The brief's `guarded(expected_caller)` argument was replaced by a stored config (an argument chosen by the caller is not a guard). Lee rejects forged flags itself (`InvalidAccountAuthorization`), which stopped the forgery attacks on B.
- Cycles are executor cycles (dev mode, natively built guests), not proving cost. Nothing was run on a sequencer. Evidence excerpt: `spikes/s2_s3_s7/logs/final-excerpt.log`.

**Status**
Accepted (S2, revised in fix round 1: B superseded by C)

---

## ADR-020: S3 Outcome: Arg-Seeded PDAs Created on First Use

**Context**
Spike S3 (docs/spikes/S3.md) checked whether SPEL at `1ef0500f` can create `["LIQREC", config, position]` on first use with `Claim::Pda` and derive `["AUCTION", config, position, nonce]` from instruction arguments, and whether the off-chain derivation equals the on-chain one. All 7 tests pass in-process.

**Decision**
Use these forms (exact syntax in S3.md): record `#[account(mut, pda = [literal("LIQREC"), account("config"), arg("position")])]` with an explicit `AccountPostState::new_claimed_if_default(.., Claim::Pda(seed))` (the `init` attribute fails with `AccountAlreadyInitialized` on a non-default account, so it cannot express create-if-absent); auction `#[account(init, pda = [literal("AUCTION"), account("config"), arg("position"), arg("nonce")])]`, claimed either by the macro (two-segment `SpelOutput::execute(vec![idents], ..)`) or explicitly (three-segment path). Seed encoding: literal zero-padded to 32 bytes, `account` is the 32-byte id, `[u8;32]` raw, `u64` little-endian zero-padded, several seeds combined as SHA-256 of the concatenation. Off-chain code must use the same rule; `spike_core::combine_seeds` is verified equal to `spel_framework::pda::compute_pda` and to the addresses actually claimed. A replayed nonce is rejected (by `AccountAlreadyInitialized` first, by the `nonce == count` assertion second); a skipped nonce is rejected by the assertion. Cycles (`caller` only): `open_record` about 158k create / 165k update, `open_auction` about 224k to 231k, macro-claim variant 244k.

**Trade-offs**
- Tested in-process only: no sequencer submit, no `spel` CLI call with arg-seeded PDAs, no IDL generation check for the array/u64 args.
- Counter owner (controller ruling): `count` is incremented only by auction creation. This is the spike's `open_auction` reading (record created if absent inside `open_auction`, `nonce == count`, `count += 1`). The standalone `open_record` that also bumps `count` is the rejected shared-counter design: a permissionless `open_record` lets anyone bump `count` and front-run or grief auction creation. It stays in the spike only as a create-if-absent demonstration; Plan 2 removes the standalone bump.
- `config` was a plain default account and must be validated in Plan 2; the instructions are permissionless for any signer, so access control is not part of this result.
- The macro rewrite to `execute_with_claims` only happens for the exact two-segment path `SpelOutput::execute` with a `vec![idents]` argument.
- Cycles are executor cycles from natively built guests.

**Status**
Accepted (S3)

---

## ADR-021: S7 Outcome: Mock Protocol Token Minted from an Engine PDA

**Context**
Spike S7 (docs/spikes/S7.md) checked the mint-by-PDA flow of `lez-programs/programs/token_mint_authority` for the engine: a token definition whose `mint_authority` is a PDA of the engine program, minted through a chained `Token::MintWithAuthority` with PDA seeds, then burned through a chained `Token::Burn`. All 4 tests pass in-process against the token guest at lez-programs `64c01210`.

**Decision**
The engine can be the sole minter of the mock protocol token: set the definition's authority to the engine's `MINT_AUTH` PDA and chain `MintWithAuthority` with `.with_pda_seeds`. A user key cannot mint (wrong authority, or PDA listed but unauthorised, or self-authority `Mint` not signed). A holder-signed chained `Burn` works. Cycles (2 executions each): mint 465,840 (caller 285,927 + token 179,913), burn 330,939 (caller 189,074 + token 141,865).

**Trade-offs**
- The definition and the holder's holding were inserted into the test state directly; the S1 spike created a PDA-authority token on a real sequencer for the faucet PDA, but this harness did not repeat that for the engine PDA. Minting to a fresh (uninitialised) holding and burning tokens held by an engine PDA were not tested.
- Deviation from the brief, which names `Token::Mint`: the working path is `Token::MintWithAuthority` (external authority account); `Token::Mint` needs the definition account itself to sign.
- Untested paths that are prerequisites for later features, each needing a Plan 2 test: minting into a taker's possibly-fresh holding (F4 `take_debt`) and burning from an engine-PDA-held holding with seeds (`settle_debt`, F5).
- `mint_to` is open to any signer in the spike; the PDA only guarantees that the engine program is the sole minting path. Gating who may trigger a mint is engine logic and is untested here.
- Cycles are executor cycles from natively built guests, not proving cost.

**Status**
Accepted (S7)

---

## ADR-022: S4 Outcome: Keep the Piecewise-Linear Discount Schedule

**Context**
Spike S4 (docs/spikes/S4.md) measured the zkVM cost of the `auction_core` operations in a risc0 3.0.5 guest (executor cycles, dev mode, natively built guest; `auction_core` copied at `627bba4`) and compared the piecewise-linear schedule with an exponential variant `RAY * (1 - r)^t` (binary exponentiation with `mul_div_floor`, `t` up to 7 200 seconds). Marginal cycles per operation: `mul_div_floor` about 10.3k; `discount_ray` 8,889 (2 points) and 8,936 (8 points); `quote_liquidation` 38,537; `quote_bid` + `apply_bid` 19,802; `take_debt` 29,032; exponential 165,779 at `t = 7 200` and 248,565 in the worst case (`t = 6 143`).

**Options**
- (A) Piecewise-linear schedule of up to 8 points (current).
- (B) Exponential decay by binary exponentiation.
- (C) Stairstep.

**Decision**
Keep (A). The brief's rule allowed (B) only if it was within 10% of (A)'s cycles (at most about 9.8k); it costs 18.7x to 28x as much (+1,765% to +2,696%), so the "reviewers would care" condition was not needed. Inside a bid, (B) would turn 19.8k cycles into 177k to 259k (8.9x to 13.1x). (C) was not run; it needs no `mul_div`, and a piecewise schedule with closely spaced points approximates it.

**Trade-offs**
- Cycles are executor cycles of a natively built guest, not proving cost and not the Docker-built image. The ratios are the useful result; the absolute values are not a budget.
- The exponential variant's accuracy was argued, not measured: its floored multiplications slightly overstate the discount (by at most about 24 RAY units), the wrong direction for a protocol-favouring rule.
- `mul_div_floor` has no cheap path for small operands (10,365 cycles vs 10,260 with wide operands), so every `mul_div` in a hot path costs about 10k cycles; the 8-point schedule costs only 47 cycles more than the 2-point one.
- Evidence excerpt: `spikes/s4_s6/logs/cycles-excerpt.log`.

**Status**
Accepted (S4)

---

## ADR-023: S6 Outcome: `Accounting` Is Updated at Chain End, Not on Every Bid

**Context**
Spike S6 (docs/spikes/S6.md) priced updating `Accounting` per bid. Measured with the current `Accounting` struct (10 fields, 129 bytes in borsh): the borsh read-modify-write (decode, `record_bid`, encode) is 1,530 cycles, but adding the account to the instruction costs 93,374 cycles more (read as a pre-state, echoed in the program output, written as a post-state; real `lee_core` v0.2.4 types), so a per-bid update adds 94,904 cycles. The real bid chain (spec section 5.6) is the engine instruction (pause observation, oracle read, clock) chaining Burn, Transfer (penalty to the buffer) and Transfer (collateral out): three token executions. Modelled as S1's `withdraw_collateral` (626,902) plus two transfers (2 x 133,827) = 894,556 cycles, the extra cost is 10.6%; that model under-counts the bid (one token execution fewer, no oracle or pause work), so 10.6% is an upper estimate. With a third token execution (1,028,383 cycles) it is 9.2%; an account-count estimate (about 1.07 M) gives 8.9%; against the core-only bid (19,802) it is 479%. The 94,904 slightly over-attributes (full `Account` clone as post-state) and is single-program executor user cycles.

**Options**
- (A) Per-bid `Accounting` update (simpler R6 statement).
- (B) Update only at chain end, folding in the auction's cumulative `debt_raised` and `penalty_raised`.

**Decision**
(B). The brief's rule prefers (A) unless it adds more than 5% of a bid's cycles; it adds 8.9% to 10.6% under every full-bid estimate, so (B). `record_bid` is additive and the `Auction` already holds the running sums, so one application at chain end gives the same totals; nothing in the core reads `total_debt_burned` or `total_penalty_collected` to decide anything, and the supply invariant of spec section 5.8 does not use them. The final bid writes `Accounting` anyway (`record_chain_end`). Non-final bids no longer share an account across auctions, which also tightens R3 isolation. The 5% threshold would only be met by a full bid above about 1.9 M cycles.

**Trade-offs**
- The denominator is modelled (no engine program exists yet): re-measure in Plan 3 (`CYCLES.md`). If a real bid exceeds about 1.9 M cycles the decision flips cheaply.
- The counters lag for in-flight auctions: `total_debt_burned + total_penalty_collected` equals the sum of `raised()` only after each chain end. The property test `tests/invariants.rs` and any dashboard must be restated accordingly (Plan 2).
- Every chain-end path must apply the cumulative update, or counters are dropped: the settling `bid` (`apply_bid` returning a `ChainEnd`) and `settle_empty` (the raised amounts from earlier bids still need folding in, and `record_chain_end` books the shortfall). Plan 2 should add a small `Accounting::record_settled(&Auction)` helper rather than build a synthetic `BidFill`; no change was made to the reviewed core in this task.
- Whether a bid ends the auction is decided at execution time (price and `t_eff` move between signing and inclusion), while LEZ needs the account list at signing. A bid signed without the chain-end accounts (`Accounting`, `CollateralConfig`/`EngineConfig` for the reservation release) that turns out to end the auction must revert with a distinct error so the client re-quotes, or Plan 2 adds a permissionless finalize path. Clients list the accounts whenever `coin_in_max >= remaining` or the quoted fill is near the lot. If most bids end up listing `Accounting`, re-evaluate S6: its 94,904-cycle saving assumes non-final bids omit the account.
- Per-account guest I/O is expensive because `Account.data` serialises one word per byte and `AccountId` through a string; this also matters for every other account the engine instructions take.
- Executor cycles of a natively built guest; not proving cost.

**Status**
Accepted (S6)

**Amended (Plan 3b, Task 7)**
The cost argument above counted executor cycles. With real proofs (po2 19) a non-final `bid` takes 1,638,400 cycles in 4 segments; adding the 94,904-cycle per-bid update gives 1,733,304, which fits the 2,097,152 cycles of those segments, so the update would add no segment and no proving time. The decision stays for the reason ADR-036 records (the final bid already writes `Accounting`), and the per-bid update is an M1 review item. See the ADR-036 amendment for the measurement.

---

## ADR-024: Plan 1 Core Amendments to the Spec

**Context**
Building and reviewing `auction_core` in Plan 1 (Tasks 9 to 12 and the whole-branch review) required deviations from, and additions to, the v5 spec. Each is recorded here with the spec section it changes, the reason, and its bound or cost, so Plan 2 and 3 implement the amended behaviour rather than the original text. This ADR also lists what the program layer must do because the core deliberately does not.

**Decision**
Amendments to the spec:
- Final-fill exception (Task 9), spec 5.1 "paid out rounds down". A bid that reaches the target and whose plain floor is 0 receives exactly 1 collateral base unit. Reason: with no expiry (ADR-012) such an auction would be stuck forever and keep its cap reservations pinned. Bound: at most 1 base unit per auction (see core.md Liveness).
- `settle_empty` (Task 9), spec 5.6 instruction table. New permissionless instruction that settles an auction with lot 0: the shortfall is booked and the reservation is released. Reason: a lot-0 auction cannot be settled by a bid (every bid is `ZeroFill`). Cost: one more instruction to expose.
- Price-0 guard in `quote_bid` (defensive). A zero price returns `Math` instead of dividing by zero. Cost: none in practice; it should be unreachable.
- `Accounting` gains `debt_on_auction` and `total_debt_auctioned` (spec 5.4 table). `settle_debt` burns `min(amount, buffer_balance, unbacked_debt - debt_on_auction)` (spec 5.6 formula) and is paired with `record_debt_start`, `record_debt_take` and `record_debt_close`. Reason: the debt a live debt auction is selling must not also be burned from the buffer; covering it twice would mint tokens without a matching loss, which spec 5.5 and ADR-012 forbid. This is the Maker `Ash` pattern. Bound: `debt_on_auction <= unbacked_debt`.
- `close_surplus` and `close_debt` (with `record_debt_close`) implement spec 5.11 `close_system_auction` in the core, using `system_ttl_ms`. Cost: system auctions have a time-based close; collateral auctions still have none.
- `SystemParams::validate`, spec 5.11 parameters. Bounds: discounts at most 3000 bps, lots greater than 0, `min_take <= lots`, `0 < mint cap <= hard cap`, `ttl > 0`.
- `take_debt` that would mint 0 returns `ZeroFill`; `start_debt` with `start_amount == 0` returns `MintCapConfig`, which is therefore freeze-eligible. This widens the meaning of the closed freeze list in spec 5.11 (see ADR-017). A distinct `DebtLotTooSmall` variant mapped to Freeze is a cleaner option for Plan 2.
- S7 uses `Token::MintWithAuthority`, not `Token::Mint` (ADR-021).

Program-layer obligations (Plan 2/3):
- `observed()` trusts the caller's `feed_valid`: the engine must derive it with `validate_feed` from the same `(oracle_ts, now, max_age)`.
- Every `t_eff` evaluation, including SDK and CLI previews, first simulates `observed()` at `now` (Plan 3).
- Call `CollateralParams::validate`, `FeedParams::validate` and `SystemParams::validate` at config time; core functions do not call them. Unvalidated `SystemParams` panic on `BPS - x`.
- Enforce `bad_debt_freeze_threshold >= debt_lot` (ADR-017).
- Pair `start_debt` with `record_debt_start(debt_lot)`, `take_debt` with `record_debt_take(old.lot_left - new.lot_left)`, and `close_debt` with `record_debt_close`. Transfer and burn the FILLED amount (the `lot_left` delta), never the requested amount.
- Expose the `settle_empty` and `close_system_auction` instructions.
- Reject zero program ids and zero authorities at config (SPEL's top-level `caller_program_id` is zero; ADR-019).
- Reject a zero `protocol_token_ref_price` at config. With 0, `start_debt` returns `Math`, so `check_solvency` gives `NoAction` instead of `Freeze`.
- Create `THREAT_MODEL.md` containing: the S5 residual (a re-stamping producer; unobserved publishes), the 1-unit final-fill bound, the oversized-alone limitation (both directions), and the keeper reward in a shortfall.
- Plan 4's first task confirms that `lez_core` loads in Basecamp and pins its own Basecamp revision (ADR-018).
- Plan 2 restates the `tests/invariants.rs` per-bid `Accounting` check for chain-end accounting (a `record_settled` helper; ADR-023).

**Trade-offs**
- The final-fill exception departs from "paid out rounds down" by at most 1 base unit per auction in exchange for liveness.
- Reusing `MintCapConfig` for a zero start amount keeps the core small but blurs the closed freeze list; this is the price of not adding a variant in Plan 1.
- The obligations above are not enforced by the core; each needs a Plan 2 or 3 test.

**Status**
Accepted (Plan 1)

---

## ADR-025: Vendored Stablecoin as a Committed Tree; Hooks Exported as a Patch Series

**Context**
Spec §4.2 asks for `programs/stablecoin/` "vendored @64c0120 + hook patch series" and §1 for the hooks to be offered upstream with the upstream suite unchanged. The stablecoin path-depends on `programs/token/core` and `programs/twap_oracle/core`, and its tests need the token guest.

**Options**
- (A) Pristine sources plus `.patch` files applied at build time (quilt style).
- (B) A pristine vendor commit, hooks as ordinary commits on top, and the patch series exported from history.

**Decision**
(B). The vendor commit (`vendor: lez-programs 64c01210 …`) is a `git archive` of upstream with no edits; token, twap_oracle core and idl-gen are vendored at the same paths so the stablecoin's relative path dependencies resolve unchanged. Each hook commit touches only what upstream needs; `scripts/export-hook-patches.sh` writes one patch per commit into `patches/stablecoin/` at the repo root (outside `programs/stablecoin/`, so no patch ever carries an earlier exported patch; commits tagged `[local]`, such as the instance-B build, are skipped). Patch paths equal upstream paths, so `git am` applies them at the lez-programs root; `scripts/check-hook-patches.sh` checks exactly that against a pristine `git archive` after every export.

**Trade-offs**
Builds, IDE and tests see one tree, and the series is reproducible from history. A rebase onto a newer upstream is a new pristine vendor commit followed by `git am` of the exported series. The upstream integration tests live at `programs/upstream_integration_tests/` (upstream `programs/integration_tests/`) because our engine tests own the spec's `programs/integration_tests/` path; its manifest is trimmed of crates we do not vendor (`programs/UPSTREAM.md`). Formatting of vendored code follows upstream (nightly rustfmt, not available in WSL here; stable rustfmt with the vendored config is the local check), so CI formats only our crates. Upstream's `clippy.toml`/`rustfmt.toml` live next to the vendored crates, not at the repo root. Changes under `programs/upstream_integration_tests/` are not exported (its path differs from upstream's `programs/integration_tests/`): upstream-bound hook tests live in `programs/stablecoin` as unit tests or are ported by hand in the upstream PR.

**Status**
Accepted (Plan 2, Task 3)

---

## ADR-026: Hook Binding and Authentication

**Context**
ADR-019 chose Variant C and left open how the host stores the engine and how the upstream laundering note (admin/freeze checks are plain `is_authorized`) is handled. Spec §5.10 names `LiquidationEngineState { engine_authority_id }`.

**Options**
- (A) Store only the authority id; derive nothing else.
- (B) Store `engine_program_id` and `engine_authority_id` explicitly; the admin binds both.
- (C) Store the program id and derive the authority from the engine's seed convention.

**Decision**
(B). Variant C needs the program id (immediate caller) and the authority (authorised PDA); storing both keeps the host ignorant of the engine's seed scheme. `set_liquidation_engine` rejects zero ids (SPEL reports a zero caller for top-level calls, ADR-019) and requires `caller_program_id == 0`, so the binding cannot be changed through a program in which an admin PDA was authorised. The existing admin and freeze instructions are left unchanged (upstream suite unchanged); the upstream PR documents that their authorities must remain user keys.

**Trade-offs**
Rotation is a single admin step (like `set_admin`). A wrong pair simply makes the hooks unusable until rebound. The binding names one engine configuration per host instance (ADR-027).

**Status**
Accepted (Plan 2, Task 4)

**Amendment (Task 5 review).** Spec §5.10 and ADR-016 round the proportional seize bound `min(C, C·cover/N·(1e4 + MAX_PENALTY_BPS)/1e4)` up. That lets every call take at least one collateral unit regardless of `cover` (C = 1000, N = 2,000,000, cover = 1 gives a bound of 1 against a fair share of 0.000625), so repeated tiny partial liquidations could drain a position while clearing about 0.05% of its debt. This contradicts the spec's own "never more than its share plus the maximum penalty" and the global rule that paid-out amounts round down (the owner's collateral is paid out). The bound now rounds down. Full seizure is unaffected: `floor(1.25·C) >= C`, capped at `C`. A full-collateral, partial-debt seizure can leave dust debt on a zero-collateral position; that is the engine's concern.

---

## ADR-027: Engine PDAs Are Seeded by the Engine Configuration

**Context**
One engine program (one ImageID) serves several `EngineConfig`s (spec §5.4 seeds them `["CONFIG", salt]`), one per host instance. `init_config` is permissionless by design (whoever signs becomes that config's admin). If the engine authority were a single program-wide PDA (`["ENGINE_AUTH"]`, as in spike S2), a rogue config created against host A's `ProtocolParameters` could call `liquidate_position` on A's positions with its own penalty and keeper reward, and A's Variant C guard would accept it (right caller program, authorised PDA). The same holds for the protocol-token mint authority.

**Decision**
Engine-authority and mint-authority PDAs include the config: `["ENGINE_AUTH", config]`, `["MINT_AUTH", config]`. A host binds exactly one engine config by storing that config's authority id (ADR-026). This is how the engine "identifies the host instance": the host names the config, and the config stores the host program id and `ProtocolParameters` id, re-checked on every hook call path.

The config PDA itself includes its admin: `["CONFIG", admin, salt]` (amends spec §5.4 `["CONFIG", salt]`). With `["CONFIG", salt]` anyone could front-run `init_config` at the address an operator announced and own that config; with the admin in the seed, a config initialised by a different admin with the same salt is a different account (pinned by tests added in Task 8 (`nobody_can_squat_the_admins_config_address`) and Task 16 (`rogue_config_with_the_same_salt_cannot_liquidate_the_bound_host`)). The admin is therefore immutable.

**Bind-time verification.** Before `set_liquidation_engine`, the host admin reads the `EngineConfig` it is about to bind and checks: `admin` is the expected operator, `host_program_id` and `host_protocol_parameters_id` are this host, `token_program_id` is the expected token ImageID, and the parameters (caps, penalty bounds via its `CollateralConfig`, protocol token) are the agreed ones. The runbook (Task 20) and `docs/architecture/hooks.md` carry the step; the SDK (Plan 3) automates it.

**Trade-offs**
Rotating a host to a new engine config is a host-admin `set_liquidation_engine`. Auctions opened under the old config stay settleable under it (their accounts are seeded by it). To be pinned by `nobody_can_squat_the_admins_config_address` (Task 8) and `rogue_config_with_the_same_salt_cannot_liquidate_the_bound_host` (Task 16).

**Status**
Accepted (Plan 2, Task 6)

---

## ADR-030: Spel-Encodable Arguments and Optional-Account Slots

**Context**
spel-cli encodes only `bool`, `u8`, `u32`, `u64`, `u128`, `string`, `account_id`, `program_id`, byte arrays, some `Vec`s and `Option` (`spel-cli/src/serialize.rs:122-139`); no `u16`, no `i128` (ADR-018), no nested structs. LEZ needs every account at signing time and rejects duplicate account ids (`validated_state_diff/mod.rs:72-75`), so an "optional" account cannot be omitted or repeated.

**Decision**
Instruction arguments use only `bool`, `u8`, `u32`, `u64`, `u128`, `Vec<u32>`; bps travel as `u32` (range-checked to ≤ 10_000, band hi to ≤ 20_000); schedules as interleaved `(elapsed_ms, bps)` `u32` pairs, so a schedule point's elapsed time is at most `u32::MAX` ms (about 49.7 days), far beyond any schedule. The host program id is read from the `ProtocolParameters` account owner, not passed. Optional accounts (protocol-token reference oracle, protocol-token definition) occupy fixed slots; when not configured the caller passes the never-initialised PDA `["UNUSED", config, slot]`, and the engine asserts that exact id, so a caller can never substitute an account that changes a decision (e.g. force a freeze in `check_solvency`).

**Trade-offs**
Instruction structs are wide and flat. The slot convention must be followed by the SDK (Plan 3).

**Status**
Accepted (Plan 2, Task 6)

---

## ADR-028: The Engine Prices from the Host's Market Oracle

**Context**
Spec §5.4 stores an `oracle_id` in `CollateralConfig`; spec §5.10 makes the hook check the host's market oracle for freshness. LEZ rejects duplicate account ids in a transaction, so listing "engine oracle" and "host oracle" separately when they are the same account is impossible, and listing two different oracles would let the host's health check and the engine's price disagree within one liquidation.

**Decision**
`set_collateral_config` requires `oracle_id == ProtocolParameters.market_price_oracle_id`, and `liquidate` re-checks it against the live `ProtocolParameters` (`OracleMismatch` if the host admin rotated its oracle; the engine admin then re-runs `set_collateral_config`). One `oracle` account serves both the engine's validity/price and the hook's freshness gate. Bids keep using the stored id.

**Trade-offs**
A host oracle rotation pauses new liquidations until the engine admin follows; bids on live auctions are unaffected.

**Status**
Accepted (Plan 2, Task 9)

---

## ADR-032: `observe_feed` Is Permissionless; Reverted Observations Are Dropped

**Context**
Spec §5.7: `liquidate`, `bid` and `observe_feed` observe the feed; any panic reverts the whole transaction (spec §3.2), so a `liquidate` or `bid` that finds the feed invalid cannot persist the pause it observed.

**Decision**
`observe_feed` is permissionless and never reverts on a bad feed; it is the one way to persist an observation of an invalid feed. `liquidate`/`bid` observe in memory, revert when paused, and their observation is lost. Two failure classes are distinct: an *invalid reading* (stale, low confidence, out of range, zero price) is a valid observation that is **recorded as a pause and never reverts** in `observe_feed` (and reverts, dropping the observation, in `liquidate`/`bid`); an *undecodable or wrong oracle account* (`WrongAccount`, `OracleMismatch`) **reverts everywhere**, including `observe_feed`, and policy (b) recovers the unobserved gap at the next successful observation. Policy (b) (S5, ADR-007) derives the stale onset from `last_seen_oracle_ts + max_age`, so a lost observation does not move the onset; the S5 property test bounds an adversary's extra discount to one block. Keepers and the app call `observe_feed` on refresh (Plan 3).

**Trade-offs**
An observation costs a transaction; the residual (unobserved publishes, a re-stamping producer) is the S5 residual recorded in `THREAT_MODEL.md`.

**Status**
Accepted (Plan 2, Task 9)

---

## ADR-029: Two Bid Instructions; a Bid That Turns Final Without `Accounting` Reverts

**Context**
ADR-023 (S6) updates `Accounting` only at chain end, and its consequence 6 asks Plan 2 to decide what happens when a bid signed without the chain-end accounts turns out to end the auction (price and `t_eff` move between quote and inclusion). In this design the reservation release writes `CollateralConfig` and `EngineConfig`, which every bid already lists (pause observation and validation), so `Accounting` is the only chain-end-only account.

**Options**
- (A) Revert with a distinct error so the client re-quotes with the account.
- (B) A permissionless `finalize` that applies chain-end effects later (an extra "settled, not finalized" state).
- (C) Always list `Accounting` (gives up the S6 saving).

**Decision**
(A), as two instructions sharing one handler: `bid` (no `Accounting`; reverts `ChainEndAccountsMissing` if the fill ends the auction) and `bid_with_settlement` (lists `Accounting`; any fill). Spec §5.5/§5.6 require chain-end effects "in the same transaction" and "exactly once"; (B) would let `unbacked_debt` lag a settled shortfall, which `check_solvency` and `start_debt_auction` read, and adds a state. Rest-account (`Vec<AccountWithMetadata>`) optional lists exist in the SPEL macro but were never exercised in the spikes; two fixed lists use only confirmed features and keep the IDL simple. Clients (Plan 3) use `bid_with_settlement` whenever `coin_in_max >= remaining_target` or the quoted fill is within the slippage margin of emptying the lot. If most bids end up listing `Accounting`, revisit S6 (Plan 3 `CYCLES.md`).

**Trade-offs**
A racing bid can revert and need a re-quote; nothing is applied when it does (test `bid_that_turns_final_without_accounting_reverts`).

**R3 deviation (M8).** Spec §5.4 lists a non-final bid's writes as its auction, vault, buffer and the bidder's holdings. Here every bid also writes `CollateralConfig` (the type-level pause clock observed before `t_eff`, spec §5.7) and lists `EngineConfig` (echoed unchanged unless the bid settles). Both are per-instance shared state by design; no other auction's data changes (test `r3_a_bid_touches_only_its_own_auction`).

**Status**
Accepted (Plan 2, Task 11)

---

## ADR-033: Sweep Rules for Engine-Held Holdings

**Context**
Anyone can raise any holding's balance (spec §3.2); spec §5.13 invariant 2 says terminal sweeps take the whole balance.

**Decision**
A fill that empties the lot transfers the whole auction-vault balance to the bidder; `claim_leftover` transfers the whole vault balance to the owner; `settle_debt` burns from the buffer's actual balance; `close_surplus_auction` returns the whole surplus-vault balance to the buffer. `settle_empty` (lot 0) moves nothing: any donation into such a vault stays there (the donor's loss, no protocol effect). Balances are only ever compared with `>=`.

**Trade-offs**
Donations go to whoever the sweep pays; they never change a booked number.

**Status**
Accepted (Plan 2, Task 11)

---

## ADR-031: System-Auction Accounts and Lifecycle

**Context**
Spec §5.11 describes F4/F5 as instant Dutch auctions addressed by `Accounting.surplus_nonce` / `debt_nonce`, at most one of each live, closed by `close_system_auction` after `system_ttl_ms`. The core (`auction_core::system`) is stateless about liveness and the last surplus end; the protocol-token reference price may come from an optional oracle.

**Decision**
- Program-layer `Accounting` fields: `surplus_live`, `debt_live`, `last_surplus_end_ms`, and counters `total_protocol_burned`, `total_protocol_minted`, `total_surplus_lots_out`, `total_surplus_returned` (invariants 9 and 17). `start_*(nonce)` requires `nonce == *_nonce`, then increments it, so a nonce can never be replayed after its auction ended.
- The surplus lot moves into its own holding `["SURPVAULT", surplus_auction]` at start (spec: "into the auction's holding"), so `settle_debt` cannot spend coin a live surplus auction is selling. `close_surplus_auction` returns the whole vault balance (ADR-033); a fully taken auction ends at its last take.
- `ref_ray` is snapshotted into `SurplusAuction` at start (the debt auction snapshots `start_amount` in the core), so takes need no oracle account and never read `ref_oracle_max_age_ms`. The oracle, its max age and the admin price may change while an auction is live without altering that auction's price (Task 8 review carry-forward; tests `live_take_ignores_later_ref_price_and_oracle_max_age_changes`).
- Use-time protocol-token checks (Task 8 review): every instruction that spends or mints the protocol token verifies, in the same transaction, that the definition slot is the configured id (or the placeholder), owned by `cfg.token_program_id` and a fungible definition (`ProtocolTokenMismatch`), and, for minting (Task 14), that its mint authority is `["MINT_AUTH", config]` (`MintAuthorityMissing`).
- `close_system_auction` is two instructions, `close_surplus_auction` and `close_debt_auction`, because their account lists differ (the surplus close returns the vault balance to the buffer; the debt close only releases `debt_on_auction`).
- The reference oracle is pinned by id only: the engine does not check its owner. lee lets only an account's owner program write its data, so an id the admin configured can only carry data its owning program wrote; the admin must configure an initialised oracle id (an uninitialised one fails to decode and the reading counts as invalid, falling back to the admin price). The price is clamped to +/-20% of the admin price and must lie within `[admin/2, 2 x admin]` (Task 13 review fold).
- F4 (Task 14): `start_debt_auction` reserves the lot with `record_debt_start(debt_lot)` (`debt_on_auction`, `debt_live`, `debt_nonce`), every `take_debt` calls `record_debt_take(filled)` with the filled amount and burns exactly that amount, `close_debt_auction` calls `record_debt_close(lot_left)`. The mint is `Token::MintWithAuthority` from the engine PDA `["MINT_AUTH", config]`, authorised only in the call that attaches its seed; a fresh taker holding must sign (S7, `RecipientMustSign`).
- `set_engine_params` refuses to change the protocol token, its oracle or the system-auction parameters while a system auction is live (`ProtocolTokenLocked`), since takes read them.
- Reference-price step rule (plan review ruling I5): each admin change of `protocol_token_ref_price` stays within `[old/2, 2*old]` (`args::check_ref_price_step`, `RefPriceStepTooLarge`; tests `ref_price_steps_are_bounded_to_half_and_double`).
- No admin path moves surplus funds: the buffer, the surplus vault and the lot move only through the permissionless start/take/close paths.

**Trade-offs**
One more holding per surplus auction (accounts are never released). The reference price of a running auction does not follow the oracle (it is a Dutch schedule seed, ADR-017). Governance-trust residual (I5): the step bound limits one change, not repeated changes (a series of changes of at most 2x each can still move the price far over time); switching or disabling the protocol token (allowed whenever no system auction is live) remains an admin power, and disabling it lets anyone's `check_solvency` freeze the host when `unbacked_debt > bad_debt_freeze_threshold` (recorded in `THREAT_MODEL.md`).

**Status**
Accepted (Plan 2, Task 13; F4 pairing added in Task 14)

---

## ADR-034: Private Path: Variant C Holds; `liquidate` Is Public-Only on v0.2.4; Attack-Test Surface

**Context**
ADR-019 left a private-path test of Variant C open (the circuit keeps one authorised set per transaction). Spec §8: the PoC submits public transactions only; the private SDK is sub-project B (milestone M4). Task 7's review also required end-to-end attack tests through the real guests for the hook guards and for laundering.

**Decision**
- Private path, two in-process `execute_and_prove` tests (all-public identities, `security.rs`): (1) an impostor chaining to `engine_freeze_new_debt` with its own legitimately authorised PDA is rejected by the hook's immediate-caller check (circuit error `ProgramProveFailed("Guest panicked: assertion `left == right` failed: Caller program is not the liquidation engine ...")`), so Variant C holds on the private path; (2) `liquidate` is rejected by the circuit with `CircuitProvingError("Guest panicked: assertion `left == right` failed: Inconsistent authorization for account ... left: false right: true")`: the auction vault is authorised by its seed in `InitializeAccount` and passed unauthorised to the hook, which the transaction-wide set forbids, the same limitation the upstream `open_position` has. Making `liquidate` private-capable needs a different vault-initialisation shape (e.g. the hook initialising custody) and is recorded for sub-project B; nothing in the PoC depends on it.
- Public path, real lee + real guests, attacker programs in `programs/test_programs` (`impostor`, `flawed_engine`): forged `is_authorized` flag, the impostor's own PDA, an impostor chaining `liquidate_position`, one transaction chaining both hooks, and `set_liquidation_engine` through a chained call (rejected `set_liquidation_engine must be a top-level call`, binding intact) are all rejected. The cases where the authority id matches and is genuinely authorised (the host rebound to the real engine program id with the impostor's PDA as authority) leave only the immediate-caller check standing. The red check confirms this directly only for the liquidate rebound test (the attack succeeds without the check). The both-hooks rebound test still goes red, but with a different rejection (below). `impostor_own_pda_is_rejected_by_the_immediate_caller_check` uses the real binding, so without the caller check it is still rejected by the bound-authority check (`Engine authority account is not the bound engine authority`).
- Laundering: the real engine has no path that authorises `ENGINE_AUTH` for a program other than `cfg.host_program_id`, and the host's hooks chain to nothing (invariants (i), (ii)), so the attack cannot be mounted against the real engine. The test binds the host to `flawed_engine`, a test-only program that authorises its PDA for a caller-chosen program (S2's `call_untrusted`); `flawed_engine` -> `impostor` (forwards the flags it received, no seeds, nothing forged) -> `engine_freeze_new_debt` / `liquidate_position`. lee propagates the authorisation (the authority is authorised and its id matches the binding), and the hook still rejects with `Caller program is not the liquidation engine` because the immediate caller is the impostor. Observed with the immediate-caller assert removed from `liquidation_hooks.rs` (red check, Task 16 fix round 1): the laundered `engine_freeze_new_debt` and `liquidate_position` both succeeded, so the laundering tests fail with "transaction was expected to fail"; likewise `impostor_chaining_liquidate_position_with_a_rebound_own_pda_is_rejected` (host bound to the real engine id and the impostor's own PDA) fails because the transaction succeeds, and the chained `set_liquidation_engine` rebind is stopped only by its own top-level check. The forged-flag shapes are rejected by lee (`InvalidAccountAuthorization`) even without the check, so they pin the message only in the green build; the both-hooks rebound shape fails red with `InconsistentAccountPreState` (the first hook ran, the second saw a stale pre-state), not with a success.
- Documentation-only tests: the engine IDL carries no program-id argument (M5) and a config built on a fake host is accepted (I4), so clients must verify `host_program_id` / `token_program_id` against DEPLOYMENTS.md.

**Trade-offs**
Private liquidation is not available on v0.2.4 with this chain shape. Bids, claims and system auctions were not exercised on the private path in Plan 2. The laundering test needs a deliberately flawed engine, so it proves the host guard, not the real engine's invariant (i); that invariant is enforced in code and reviewed in Task 19.

**Status**
Accepted (Plan 2, Task 16)

---

## ADR-036: Chained-Call Budget per Instruction (measured)

**Context**
ADR-018: at most 11 executions per public transaction, 10 per private one. Spec section 11 asks for cycles per instruction (`CYCLES.md` is Plan 3).

**Decision**
Every engine instruction stays within 10 executions; `programs/integration_tests/tests/chains.rs` asserts it (and the exact counts of `liquidate` = 5, final `bid_with_settlement` = 4, `take_surplus` = 3, `take_debt` = 3 and the burn variants). Measured in Plan 2 by replaying each transaction's whole chain with the risc0 executor (`tests/common/measure.rs`, the S1 step 6 method): executor cycles of natively built guests in dev mode, not proving cost. The scenario is the harness default (one position, defaults from `defaults_for_tests`).

| Instruction | Executions | Total cycles |
|---|---|---|
| observe_feed | 1 | 689,818 |
| set_collateral_config | 1 | 926,597 |
| liquidate (init vault, host hook, keeper reward) | 5 | 3,151,610 |
| bid (non-final: burn, collateral out) | 3 | 1,626,443 |
| bid_with_settlement (final: burn, penalty, collateral out) | 4 | 1,960,962 |
| claim_leftover | 2 | 839,296 |
| start_surplus_auction (no implicit burn) | 3 | 1,157,463 |
| start_surplus_auction (implicit burn) | 4 | 1,352,191 |
| take_surplus | 3 | 1,216,593 |
| close_surplus_auction | 2 | 914,363 |
| settle_debt (empty buffer, nothing burned) | 1 | 591,029 |
| settle_debt (burn) | 2 | 785,555 |
| start_debt_auction (no implicit burn) | 1 | 835,255 |
| start_debt_auction (implicit burn) | 2 | 1,029,778 |
| take_debt | 3 | 1,317,796 |
| check_solvency (freeze, empty buffer) | 2 | 1,335,557 |
| check_solvency (implicit burn + freeze) | 3 | 1,530,390 |

`settle_empty`, `close_debt_auction` and `set_engine_params` are single engine executions, `init_config` is 2 (Shared Reference R3; not measured here). The maximum is `liquidate` with 5 executions, half the private-path limit. The engine execution is the largest part of every chain (0.59 to 1.96 M cycles); each token call costs 0.11 to 0.18 M and the host hook 0.27 to 0.81 M.

**Trade-offs**
Cycle numbers are indicative; Plan 3 re-measures with the real-proof pipeline and owns the regression check. The final bid (`bid_with_settlement`, 1,960,962 cycles) is above the roughly 1.9 M cycle line at which the S6 spike said to revisit ADR-023 (accounting written only at chain end); it exceeds it by about 3 percent, in executor cycles of one scenario. Revisited: ADR-023 stands. Its per-bid `Accounting` update would be added only to non-final bids, because the final bid already writes `Accounting` at chain end. Against the measured non-final `bid` (1,626,443 cycles) the S6 cost of 94,904 cycles is 5.8 percent, still above the 5 percent rule. The 1.9 M line applied to the bid that would carry the update, and the final bid does not need it.

**Status**
Accepted (Plan 2, Task 17)

**Amended (Plan 3b, Task 7)**
Real-proof re-measure (ADR-045, po2 19): non-final `bid` engine execution (`scripts/measure-proof.sh prove_bid 19`) 1,638,400 total cycles in 4 segments, 938.2 s for the three executions (712.4 s engine, 126.3 s and 99.5 s for the two token calls); the `bid` of the full-suite run (a different scenario, 1,703,936 total cycles, also 4 segments) gives the same result; the S6 per-bid `Accounting` update (+94,904 cycles, 1,733,304 in all) fits the 4 x 2^19 = 2,097,152 cycles of the segments already paid for: marginal proving cost 0. Outcome: ADR-023 stands for the reason above (the final bid already writes `Accounting`); under proving the per-bid update would cost nothing, so it is an M1 review item. No engine change in Plan 3b.

---

## ADR-035: Second Host Instance via a Guest Feature

**Context**
Spec §5.4 and S1: one stablecoin binary supports one host instance; a second needs a distinct ImageID. S1 used a patched clone and a Docker build.

**Decision**
The vendored guest gains feature `instance-b`, which adds `#[used] static HOST_INSTANCE_TAG: [u8; 8] = *b"INST-B01"` (the S1 mechanism). `programs/stablecoin/methods_b` embeds the same guest package with that feature (`embed_methods_with_options`). The commit is tagged `[local]` and excluded from the upstream patch series. `scripts/check-hook-patches.sh` applies the `programs/stablecoin` diffs of `[local]` commits after the series, so its byte-for-byte comparison still catches any un-exported, non-`[local]` change. The engine needs nothing: its seeds include the config, and each config binds one host.

**Trade-offs**
A second guest build in the test workspace (one more long first build).

**Status**
Accepted (Plan 2, Task 18)

---

## ADR-037: Plan 3 Is Split into 3a (Engine Hardening, SDK, CLI) and 3b (CI, Real Proofs, Reproducible Builds, Evidence)

**Context**
Plan 3 (ADR-018 split: SDK / CLI / CI / real proofs) gathered the spec §6.1, §6.4–§6.6, §9, §11 and §12 obligations plus eleven carry-overs from Plan 2 (`docs/architecture/programs.md`). Planned as one document it is about 30 tasks in two independent deliverables.

**Options**
- (A) One Plan 3.
- (B) 3a = engine hardening (THREAT_MODEL findings 4 and 8), test hygiene, `auction_sdk`, `auction_cli`, CLI-driven localnet smoke; 3b = program CI with risc0, real-proof CI, Docker reproducible builds and the ImageID refresh, `CYCLES.md` and the ADR-023 re-measure, `REQUIREMENTS.md` and its checker, `cargo-fuzz`, coverage gate, red-team pass, oracle publisher/keeper, one-command demo, upstream issue drafts, `SUBMISSION.md`.
- (C) Split by layer (programs vs clients).

**Decision**
(B). 3a ships working software on its own (a user drives the engine from the CLI on localnet without spel). 3b depends on 3a (its real-proof end-to-end job and the demo drive the CLI); 3a does not depend on 3b. Both on-chain changes land in 3a, so 3b's reproducible builds refresh the ImageIDs once, after the last guest change.

**Trade-offs**
Until 3b, CI still runs only the `auction_core` job, and the ImageIDs in `DEPLOYMENTS.md` remain native-build values (THREAT_MODEL I4 residual). The 3a localnet run cannot show F4 or the freeze path: both need a shortfall, which needs a moving oracle price (3b publisher).

**Status**
Accepted (Plan 3a, Task 1)

---

## ADR-038: The Protocol-Token Slot Is Validated at Config Time

**Context**
THREAT_MODEL finding 4 (MEDIUM, accepted in Plan 2): `init_config` / `set_engine_params` recorded an enabled protocol-token slot by id only. A non-token account there let `start_surplus_auction` lock the surplus lot until `close_surplus_auction` (every take fails `ProtocolTokenMismatch`), and made `start_debt` fail `ProtocolTokenMismatch`, which `check_solvency` maps to Freeze above the threshold when `freeze_on_bad_debt` is set.

**Options**
- (A) Require a fungible token definition owned by the config's token program.
- (B) (A) plus `["MINT_AUTH", config]` as its mint authority.
- (C) Keep use-time checks only.

**Decision**
(A), checked in `init_config` after the slot checks and in `set_engine_params` after the live-auction lock (so a locked change still reports `ProtocolTokenLocked`). Not (B): the token program can rotate a mint authority (`SetAuthority`), so a config-time authority check would not hold later, and a surplus-only token without a mint authority is legitimate; `MintAuthorityMissing` remains a spec §5.11 freeze reason at use time.

**Trade-offs**
The mock token must exist before a config names it (fixtures and the localnet runbook create it first). The use-time `ProtocolTokenMismatch` checks remain as defence in depth; tests reach them only through force-inserted accounts.

**Status**
Accepted (Plan 3a, Task 2)

---

## ADR-039: Fixed Relist Delay Between Debt Auctions

**Context**
THREAT_MODEL finding 8 (MEDIUM, accepted in Plan 2): `start_debt_auction` and `close_debt_auction` are permissionless and the debt side had no delay, so a griefer could keep `debt_live` true almost all the time; `set_engine_params` then refuses protocol-token, oracle and system-parameter changes (`ProtocolTokenLocked`), and the admin wins only by ordering two transactions (close, change) between the griefer's close and next start.

**Options**
- (A) A `debt_delay_ms` engine parameter: new instruction argument, `SystemParams` field in `auction_core`, `start_debt` signature change (about 60 edit sites, IDL change).
- (B) `set_engine_params` closes an expired debt auction atomically: the admin still loses when the griefer's close and start are ordered first at expiry.
- (C) A fixed program-layer relist delay after any debt-auction end, recorded in `Accounting`.

**Decision**
(C), `DEBT_RELIST_DELAY_MS = 600_000` (the spec's minimum system TTL). After any end the admin has a guaranteed 10-minute window with no live debt auction. Engine-only: no argument, account list or `auction_core` change.

**Trade-offs**
Debt auctions are at most one per `system_ttl_ms + 10 min`, so a bad-debt backlog that needs many lots clears more slowly; the delay is fixed (a griefer cannot extend it) but the admin cannot shorten it in an emergency either. The delay is not configurable (a parameter can be added in M3 if governance wants one). `AccountingState` grows by one `u64`, so existing localnet state needs a fresh deployment (Task 16 redeploys anyway).

**Status**
Accepted (Plan 3a, Task 3)

---

## ADR-040: SDK Architecture: Synchronous `Chain` Trait, Own Enum-Index Encoders, Handler-Mirroring Quotes

**Context**
Spec §6.1 asks for an SDK with its own encoders (spel-cli encodes IDL positions and mis-encodes the stablecoin, spec §3.2), PDAs, decoders, quotes that call the same `auction_core` functions as the program, plan builders, discovery and confirmation. The CLI is synchronous and the Plan 4 FFI is a synchronous `char* op(const char* json)`.

**Options**
- (A) Async SDK over the jsonrpsee client.
- (B) Synchronous SDK over a `Chain` trait; the RPC implementation owns a current-thread tokio runtime.
- (C) Wrap spel-cli.

**Decision**
(B). Encoders are `lee::program::Program::serialize_instruction` of each program's own enum (the path `Message::try_new` uses), so the first word is the enum index by construction. Quotes call `auction_engine_program::feed::{redemption_price, observe, require_live}` and the `auction_core` functions in the handler's order (ADR-024 `observed()` simulation included) instead of re-implementing them; `programs/integration_tests` proves quote == on-chain result on the real guests (Task 8). Every transaction for an engine config starts with `verify::verify_config` against a deployment file (I4); `admin init-config` and host/dev commands, which have no config to verify yet, do not.

**Trade-offs**
The SDK depends on the pure handler crate `auction_engine_program` (no zkVM), which ties it to the program's source revision; that is the point (same code). A blocking runtime per `RpcChain` is fine for a CLI, not for a server.

**Status**
Accepted (Plan 3a, Task 4)

---

## ADR-041: The SDK Reads the Wallet Keystore File Directly

**Context**
Spec §6.6: "Signing goes through the LEZ wallet keystore". The LEZ v0.2.4 `wallet` crate exposes `Storage::from_path` and `pub_account_signing_key`, but depending on it pulls `keycard_wallet` → `pcsc` (a native smart-card library) and the wallet's sync client into the SDK.

**Options**
- (A) Depend on the `wallet` crate.
- (B) Shell out to the `wallet` binary for every signature.
- (C) Read `storage.json` (the wallet's persisted format) and sign with `lee::PrivateKey`.

**Decision**
(C). The SDK parses `key_chain.accounts` (`Public` → `data.ssk`, `ImportedPublic` → `pub_sign_key`, private entries recorded to be refused) and `labels`, and checks that every key derives its stored account id. Upstream `ImportedPrivate` entries have no `account_id` and are skipped, so an unlabelled imported private account fails as `NoKey`. Accounts are created, `auth-transfer init`-ed and funded with the real `wallet` binary. Debug never prints key material: paths and labels may appear in messages and `Debug`; private keys, seeds, mnemonics and passwords never appear in `Debug`, `Display`, errors or logs.

**Trade-offs**
A future wallet storage format change breaks the reader (pinned to LEZ v0.2.4; the format is tested by `keystore_json` fixtures). Keys are unencrypted on disk in v0.2.4 (upstream has not implemented storage encryption yet); the SDK never prints them and cannot zeroize `lee::PrivateKey` (no `Zeroize` upstream). Hardware (keycard) accounts are not supported by the CLI. Unknown account-entry kinds fail the whole keystore (fail-closed) while the reader is pinned to v0.2.4.

**Status**
Accepted (Plan 3a, Task 9)

---

## ADR-042: Confirmation Without a Target-Account Check; Lock File for One In-Flight Transaction per Signer

**Context**
Spec §6.5: record the signer nonce `n0` and height `h0`; poll the nonce about every 2 s "checking that the target account changed"; `nonce > n0` is Included, still `n0` at `h0 + 5` is Dropped; one in-flight transaction per signer.

**Options**
- (A) Also compare a target account before and after.
- (B) Nonce only; per-signer lock file in the CLI state directory.
- (C) Nonce only; in-process lock only.

**Decision**
(B). On v0.2.4 the signer nonce advances only when the transaction is applied, so a nonce above `n0` already proves application; a target-account comparison adds a read and can be confused by unrelated writes to the same account. Verified in the v0.2.4 source (`lee/state_machine/src/state/mod.rs`, `V03State::apply_state_diff`): `public_account_nonce_increment()` is called there for every signer, and `apply_state_diff` is reached only with a `ValidatedStateDiff`, which `ValidatedStateDiff::from_public_transaction` (`validated_state_diff/mod.rs`) returns only after signatures, nonces, program execution and every post-state check passed; the sequencer (`lez/sequencer/core/src/lib.rs`, transaction validation in block build) logs an `Err` from `validate_on_state` and skips the transaction without touching state. So the nonce cannot advance without the transaction's effects.

The lock is a file `<state>/locks/<signer>.lock` holding `{nonce, height, owner}`, created with `create_new`, so of two racing processes exactly one succeeds. A lock is stale, and replaced, when the signer's nonce moved past its nonce, or the height reached `height + 5`, or it does not parse (torn write after a crash), so a crashed CLI never blocks a signer for more than 5 blocks. Staleness is decided on chain facts only, not on process liveness or file age: pids are not comparable across WSL, Windows, containers and machines, are reused, and a liveness probe needs platform-specific code (and `unsafe` or an extra crate); a file age is a wall-clock guess against block time. The cost is that a lock outlives a crashed holder by up to 5 blocks, and that a live holder that stalls past its window loses its lock, which is correct because its transaction is by then either applied or dropped. Replacement re-reads the file and removes it only if unchanged, and a holder removes its lock on drop only if the file still carries its `owner`, so a takeover is never undone by the old holder.

**Trade-offs**
Included means "some transaction of this signer at nonce n0 was applied", not necessarily this hash. That can differ when two processes both hold a lock (replacing a stale lock is remove-then-create, so two processes judging the same stale lock at the same instant can both proceed), when two CLIs use different state directories, or when a transaction is sent outside the lock (for example by the wallet CLI). Both transactions carry nonce n0, so at most one applies and the other is dropped by the sequencer; the loser can therefore be told Included. Callers must re-read the accounts they touched after Included. Hash-level confirmation arrives with `poll_transaction_status` after the v0.3 port, which also replaces the lock.

Dropped means "not applied by height h0 + 5". A backlogged transaction can still land later, but a re-quoted transaction reuses nonce n0, so at most one of the two applies. Polling reads the height before the nonce, because the sequencer moves the nonce before the tip; the reverse order could pair a stale nonce with a fresh height and report a false Dropped for a transaction that just landed.

After a send is attempted the lock is released only on a definite verdict (Included, Dropped, or a send error that is a definite rejection). A timeout, an unknown send result (`SdkError::SendUncertain`, which chain implementations return for a transport failure after the request may have been delivered) or a panic keep the lock file; the chain-fact staleness rule clears it within 5 blocks. The lock is written to a temp file and hard-linked into place, so a live slow writer never leaves an empty or torn lock; on filesystems without hard links it falls back to `create_new` + write, where an empty file is re-read briefly and torn files from crashes are still recovered. An empty nonce reply is an error, never nonce 0.

**Amended (Plan 3a final review, M1)**
`submit` used to read `n0`/`h0` before taking the lock. If another transaction of the same signer landed and released its lock in between, the lock was taken on a stale `n0`, and the first poll reported that other transaction as Included. `submit` now re-reads the nonces and height under the lock; a moved nonce releases the lock and repeats the read (3 attempts, then `InFlight`). The height read under the lock is written into the lock record (temp file renamed over the lock, only while this process owns it) and used for confirmation, so the lock and the confirmation share one baseline and the drop window never starts before the signing. A height that moved a whole drop window between the two reads retries as well, since other processes would already judge that record resolved.

**Amended (Plan 3b, Task 2)**
- Rebase margin (Plan 3a N1): the baseline re-read under the lock must leave at least one block of the drop window (`h1 + 1 < h0 + drop`), otherwise the lock is re-taken from a fresh baseline; a takeover between the re-read and the rename would need two blocks within microseconds. Test `a_re_read_one_block_short_of_the_window_end_retakes_the_lock`.
- Pinned behaviour: three stale attempts end in `InFlight` with no lock file left (`a_nonce_that_moves_on_every_read_exhausts_the_retries_and_leaves_no_lock`, N4); a panic after the send keeps the lock (`a_panic_after_the_send_keeps_the_lock`).

**Status**
Accepted (Plan 3a, Task 10); amended (Plan 3a final review, Plan 3b Task 2)

---

## ADR-043: Scanner Cursor Stores the Block Hash and the Discoveries

**Context**
Spec §6.4: positions and auctions are found by a `getBlockRange` scan with a persisted cursor ("Scanned to block N · Rescan"). A localnet can be restarted (block N then has another hash), the node can fail to return a block, and the process can die mid-write.

**Options**
- (A) Cursor = last block number only; discoveries recomputed each run.
- (B) Cursor = `{last_block, last_hash, auctions, positions}`; rewind `reorg_depth` blocks when the stored hash no longer matches; atomic tmp+rename writes.

**Decision**
(B). Discoveries are sets of ids, so a rescan never duplicates; list commands read each discovered account and drop ids that no longer decode. A missing or non-extending block is an error and the cursor is not advanced.

**Trade-offs**
A rewind deeper than `reorg_depth` (10) needs `rescan --from 1`. Ids discovered in rebuilt blocks that no longer exist stay in the set until they fail to decode (harmless). Production uses the indexer's `getTransactionsByAccount`, then v0.3 events (spec §6.4).

**Amended (Plan 3a final review, I1)**
The Task 11 ruling that a fork deeper than `reorg_depth` is "impossible by design (the rewind point's hash is re-read from the node)" does not hold for a replaced chain. The config address is a PDA of admin and salt, so a cursor file survives a localnet restart and a redeploy; re-reading the rewind point's hash from the new node keeps the scan self-consistent but not complete: a cursor above the new head scanned nothing, and a new chain longer than `last_block - 10` was scanned only above the rewind point, both reported as success. The cursor now also stores:
- `anchor`: the hex hash of block 2. Not block 1: the v0.2.4 sequencer builds its genesis block from its config with `timestamp: 0` (`lez/sequencer/core/src/lib.rs`), so a restarted localnet reproduces the block 1 hash; block 2 is the first block stamped with the wall clock.
- `recent`: the hashes of the last `reorg_depth + 1` scanned blocks.

Every scan reads the node's block 2 first. A different anchor (or a chain now shorter than block 2 under an anchored cursor) discards the cursor, its discoveries included, rescans from block 1 and reports `Restart::ChainReplaced`; the CLI prints one `note:` line on stderr. With a matching anchor, a changed cursor block or a cursor above the head rewinds to `min(last_block - reorg_depth, head)` as before, but the rewind is accepted only if it reaches genesis or the node's hash of the rewind block equals the one in `recent`; otherwise the scan fails, cursor unchanged, with "run `rescan --from 1`". A hash chain makes an equal hash at the rewind block prove that every block below it is the one scanned, so a successful scan is now complete. `rescan --from N` keeps working: it positions the cursor at the node's block `N-1` and records the node's anchor (the user chose the start), and still discards a cursor of another chain first.

Old cursor files still load (`anchor` and `recent` default to empty). An empty anchor means "unknown": a cursor that recorded nothing past block 1 is kept; any other is rebuilt by a full rescan from block 1 (`Restart::NoAnchor`, one stderr note), which records the anchor. A full rescan was chosen over adopting the node's current anchor because the old cursor may already belong to a replaced chain, and adopting the anchor would make that permanent and silent; the cost is one full scan per old cursor file.

Ruling (supersedes the Task 11 "deeper-than-depth fork is impossible" ruling): the scanner proves completeness from the cursor's own records (anchor, recent hashes) and never from hashes re-read from the node; when it cannot prove it, it fails and names `rescan --from 1`.

**Amended (Plan 3b, Task 2)**
`rescan --from N` applies the same rule as `scan` to an anchorless cursor past block 2: it is discarded (`NoAnchor`), so its ids are dropped and the CLI notes the skipped blocks 1..N-1 (Plan 3a N2; `start_at_resets_an_anchorless_cursor_past_the_anchor_block`, golden test `rescan_from_on_a_cursor_without_anchor_notes_the_reset_and_the_gap`).

**Amended (2026-12-27, first hosted fuzz run)**
`cursor_json` crashed on a cursor whose position id was 147 `1`s and a `3`. The panic is in `base58` 0.2.0, the decoder behind `AccountId::from_str`: a text of more than 132 characters that begins with enough `1`s underflows an index. An ordinary release build panics too, on a slice range, so no wrong id ever came out. The same text reached the decoder from the command line, the deployment file, the wallet file and the FFI (which caught the panic and answered `kind: "panic"`).

Options: (A) check the length before the decoder, in one function that every caller uses; (B) decode with another library (`bs58` is in the lock file already); (C) patch `base58`. Ruling: (A). The longest id has 44 characters, so nothing valid is refused, and one decoder still says what an id is. (B) would be a second opinion on that, and (C) a fork to maintain for one line. The input is `testing::OVERLONG_ID`, and the fuzz target stays as it is.

`load_cursor` now reads the ids too, and reports a cursor with a damaged one as corrupt. Before, `rescan --from 1` started from the ids in the file, so it kept the damaged one and could not repair the list commands (golden test `a_cursor_with_a_damaged_id_is_an_error_and_rescan_from_1_repairs_it`).

**Status**
Accepted (Plan 3a, Task 11); amended (Plan 3a final review, Plan 3b Task 2); amended 2026-12-27

---

## ADR-044: CLI Conventions: Labels or Ids, Plain Key-Value Output, Exit Codes, Golden Tests

**Context**
Spec §6.6 lists the commands; spec §9 asks for CLI golden tests. The CLI must be scriptable (the localnet runbook drives it) and its failures must be distinguishable. Two platform facts shape it: clap exits 2 on a usage error (which would collide with the verification exit code), and a scanner cursor can be corrupt or too wide for the node's 16 MiB response cap, which the scanner's own messages tell users to fix with `rescan`.

**Options**
- (A) JSON output (`--json`) and one exit code for every failure.
- (B) Plain `key value` lines, a stable exit-code table, and golden files that pin the output.
- (C) Build the CLI on spel-cli.

**Decision**
(B). Account arguments take a base58 id or a wallet label. Output is `key value` lines (key padded to 17 columns, then a space, so the last field is always the value) and one line per listed item, with no colour or tables, so scripts can `awk` it and golden files stay stable. Exit codes: 1 usage/other (including an unreadable deployment file and clap usage errors, which `main` remaps from clap's default 2), 2 verification (I4), 3 dropped (re-quote), 4 keystore. The mapping is one function, `CliError::exit_code`, fed by `From<SdkError>` (a keystore error is 4, a `Mismatch` is 2, everything else 1). `run` is generic over `Chain`; golden tests run every command against `FixtureChain` with a temporary wallet, replacing temp paths and transaction hashes. Lists read the discovered ids on chain and drop those that no longer decode (ADR-043). `rescan --from N` repositions the cursor at block N-1 (its hash read from the node) and keeps the discovered sets; `--from 1` also starts from an empty cursor when the file is corrupt. `--batch N` on every scanning command sets the `getBlockRange` size. When the deployment file names no operator, `Env::announce_admin` prints the admin read from the chain, labelled as chain-only, and every signing command must call it before signing; `config` shows it.

**Trade-offs**
No JSON output in the PoC (the Plan 4 FFI is the machine interface). Golden files must be reviewed when output changes (`UPDATE_GOLDEN=1`). spel-cli is not an option (it mis-encodes stablecoin instructions, spec §3.2). `rescan --from N` with N beyond the cursor leaves the blocks in between unscanned by design; use `--from 1` to rebuild. The CLI says so on stderr (`note: blocks X..N-1 skipped`), and warns on stderr (`warning: skipped <id>: ...`) about list candidates that decode but are the wrong account or are rejected by the engine, instead of hiding them; only gone or undecodable ids are dropped silently. A wrong-account `Mismatch` on a user-supplied id (for example `quote-bid` on a non-auction) exits 2 like a program-id or deployment mismatch; that is intended.

**Amended (Plan 3a final review, M2-M5)**
- Exit 2 also covers a config account that is not on the node (`verify_config` returns a `Mismatch`, "wrong network, or wrong --config?") and a host with no `LiquidationEngineState` in `verify_binding`, and a signer that is not the config admin (admin commands) or the host admin (`host bind`, `set-min-cr`, `set-controller-gains`); these used to exit 1. The host-admin check now runs before signing for all three host admin commands.
- `watch` reports a failed step (`observe-feed` or `list-auctions`) on stderr (`watch: round N: ... failed (continuing): ...`) and goes on; a failed `observe-feed` does not skip the listing. Setup errors (verification 2, keystore 4, usage, closed output) stop it at once. A run bounded by `--iterations` exits with the last step error if any step failed, so exit 0 still means every round succeeded.
- Signing commands (tx, `admin`, `host`, `dev`, and `watch --observe-with`) print `deployment: <absolute path> (network <name>)` on stderr once, because the default `deployments/localnet.json` (and the default state directory `.auction-cli`) resolve against the current directory. Run the CLI from the repository root, or pass `--deployment` and `--state-dir`, so that every invocation trusts the same file and shares the same locks.
- Scanning commands print one `note:` line on stderr when the scanner discarded a cursor of another chain or an old cursor without an anchor (ADR-043, amended).

**Amended (Plan 3b, Task 3)**
A bounded watch exits with the most severe step error (3 before 1), the first of equals (Plan 3a N3, keep_worst). State-changing dev commands also require the deployment file's chain_genesis_hash to match the node (ADR-046, exit 2); dev resolve, dev balance and the new dev chain-id work on any network, and print no deployment note (they sign nothing).

**Status**
Accepted (Plan 3a, Task 13); amended (Plan 3a final review)

---

## ADR-045: Real Proofs on LEZ v0.2.4 and Their CI Tiers

**Context**
Spec §1.3 and §9 ask for one real-proof (`RISC0_DEV_MODE=0`) end-to-end job per push to `main` and the full real-proof suite nightly and on tags; RFP S2 asks for end-to-end tests against a standalone sequencer with `RISC0_DEV_MODE=0`. LEZ v0.2.4 never proves public transactions (the sequencer uses the executor), and hosted runners for this private repository have 2 vCPUs, 7 GiB RAM and a 360-minute job limit.

**Options**
- (A) Treat a `RISC0_DEV_MODE=0` sequencer run as the whole requirement.
- (B) Prove every execution of each instruction's chain with the risc0 prover, in CI where it fits, plus (A).
- (C) Prove only locally and commit the logs.

**Decision**
(B), tiered by the Plan 3b Task 1 measurement (`docs/architecture/real-proofs.md`):
- RFP S2: the `localnet-e2e` job (added in Task 14) runs `scripts/demo.sh` (added in Task 14) against a sequencer with `RISC0_DEV_MODE=0` on every push to `main` (R1). The local smoke run at `RISC0_DEV_MODE=0` is deferred to Task 14 (disk).
- Segment size `AUCTION_PROVE_PO2 = 19` (R2). `prove_liquidate` passed at po2 18 (2167 s, 2368 MiB) and po2 19 (2729 s, 4719 MiB); po2 20 was not run; expected about 9.4 GiB from the po2 18→19 doubling (one measured step), above the 5632 MiB ceiling; PO2 = 19 by controller ruling.
- Per push to `main`: Tier B: `real-proof-push` proves `settle_debt` on a hosted runner; the liquidate-bid path is proved by the Tier C self-hosted job when it is enabled, plus the committed local full run (R3).
- Nightly and on tags: Tier C: a self-hosted job (disabled unless `vars.REAL_PROOF_SELF_HOSTED == 'true'`) plus a committed local full run in `docs/evidence/` (R4).
- Privacy circuit (`observe_feed`): deferred to Task 7 (disk); not scheduled until measured (R5).

**Trade-offs**
The proved guests are native builds of the same source (the deployed Docker builds have different ImageIDs, ADR-047): a receipt shows the source is provable within the limits, not that a particular deployed binary was proved. Hosted timing scales by an assumed factor of 4 from an 8-core machine; Task 7 records the first CI timings and moves a tier if they exceed the budgets. Tier B was established at po2 18 (4 × 367.6 s = 1470 s ≤ 2700 s); `settle_debt` and `bid_with_settlement` at po2 19 are deferred to Task 7's local full run (disk), which confirms it. On the Windows dev machine, proving memory grows the pagefile on C:, which limits how many local proofs can run.

**Status**
Accepted (Plan 3b, Task 1); finalised in Task 7 (CI tiers as built: PUSH B, NIGHTLY C, first hosted timings pending in docs/architecture/real-proofs.md; the workflow is not on `main` yet).

**Amended (Plan 3b, Task 7)**
What happened to the items the text above defers to Task 7. The privacy circuit (`prove_ppe_observe_feed`) was not scheduled and not re-run (`PPE_NIGHTLY=no`; the R5 deferral stands). The full ADR-036 suite was proved locally at po2 19 (42 executions, all verified, peak RSS about 4.6 GiB; `docs/evidence/real-proofs-2026-10.md`), which confirms Tier B for `settle_debt` (304 s, 2 segments). The suite has no `bid_with_settlement` label; that instruction was proved by the standalone `prove_bid_with_settlement` run at po2 19 (4 executions, 19:11.95, peak RSS 4,826,600 kB, engine execution 1,835,008 total cycles in 4 segments). Hosted timings are not recorded: `real-proofs.yml` is not on `main`, and the first `real-proof-push` timing is recorded in `docs/architecture/real-proofs.md` after the merge. No tier moved.

**Amended (Plan 3b, final review)**
The local smoke run at `RISC0_DEV_MODE=0` deferred above happened: the full demo ran locally with `--sequencer-dev-mode 0` (973 s, 37 transactions, every check ok; see `DEMO.md`), which closes the deferred R1 check. `scripts/demo.sh` was added in Task 13 (not Task 14); the `localnet-e2e` job was added in Task 14 and has not yet run on a hosted runner (its first hosted run is recorded after the merge to `main`).

---

## ADR-046: Chain Identity for State-Changing Dev Commands

**Context**
Plan 3a M6: the dev commands (mock tokens, mock oracles) were guarded by the deployment file's `network` label only, so `--rpc` could aim them at any node with a file that says `localnet`. The read-only `dev resolve` and `dev balance` were blocked off localnet for no reason.

**Options**
- (A) Refuse `--rpc` for dev commands.
- (B) Refuse non-loopback RPC URLs.
- (C) Record the chain in the deployment file and compare it with the node before signing.

**Decision**
(C). The deployment file gains `chain_genesis_hash`, the hash of block 1. LEZ v0.2.4 builds block 1 from the sequencer config with timestamp 0, so it identifies a chain's configuration: a restarted localnet keeps it, a testnet or another configuration does not. `verify_chain_identity` compares it before any state-changing dev command signs (`Mismatch`, exit 2). The scripts record it right after starting the sequencer (`auction-cli dev chain-id`). The read-only `resolve`, `balance` and `chain-id` run on any network. The committed `deployments/localnet.json` keeps `null` (the value is recorded per run), so state-changing dev commands refuse with the committed file until a run records it.

**Trade-offs**
Two localnets started from the same config share block 1; both are throwaway, so this is accepted. The scanner keeps its own anchor at block 2 (ADR-043), which also changes across restarts.

**Amendment (2026-10-17)**
The signing dev commands run on a short allowlist of named dev networks, `localnet` and `testnet-legacy` (the public LEZ v0.2.4 legacy testnet, `docs/architecture/testnet-legacy.md`), and still only when the recorded `chain_genesis_hash` equals the node's block 1. The label alone still never suffices. On the legacy testnet the mock token and mock oracle are our own accounts; nothing there is a market price.

**Status**
Accepted (Plan 3b, Task 3); amended 2026-10-17

---

## ADR-047: Reproducible Docker Guest Builds; Committed Binaries; Native ELFs Stay in Tests

**Context**
I4: clients compare a config's program ids with `DEPLOYMENTS.md`, which until now held native-build ImageIDs that nobody else could reproduce (THREAT_MODEL I4 residual). The upstream guests are Docker-built and their ImageIDs match lez-programs' own DEPLOYMENTS.md (S1).

**Options**
- (A) Keep native builds.
- (B) `RISC0_USE_DOCKER` for every test build.
- (C) Build the deployable guests with the upstream Docker recipe, commit the binaries with a manifest, check reproduction in CI; tests keep native ELFs.

**Decision**
(C). `scripts/build-guests.sh` runs lez-programs' recipe (builder image pinned by digest, same rustflags, the vendored `risc0-packager`) for stablecoin (with hooks) and auction_engine. The two binaries and the three upstream ones (token, twap_oracle, token_mint_authority from lez-programs `make build-programs`) are committed in `artifacts/guests/` with `manifest.json` (sha256, ImageID, source). `deployments/localnet.json` and `DEPLOYMENTS.md` carry these ImageIDs (`guest_manifest_matches_the_localnet_deployment`). CI job `guest-repro` rebuilds our two guests on every push and pull request touching their inputs and requires identical bytes; it also checks every committed binary against the manifest (sha256 and ImageID). The three upstream guests are rebuilt from the pinned lez-programs 64c01210 source only on the nightly and `workflow_dispatch` runs; on push and pull request they are only hash-checked against the pinned manifest. The localnet scripts deploy the committed binaries, so a demo needs no Docker.

**Trade-offs**
About 2.3 MB of binaries in git. Two ImageID sets exist: the deployed Docker one and the native one of the in-process tests and of the Task 7 receipts (ADR-045). Every later guest change must rebuild and refresh the manifest in the same commit (Plan 3b Global Constraints).

**Status**
Accepted (Plan 3b, Task 5)

---

## ADR-048: Cycle Baseline, Transaction Sizes and the 10 % Regression Rule

**Context**
Spec §11: `CYCLES.md` records cycles per instruction against 32 Mi and transaction sizes; CI fails on a regression above 10 %. ADR-036 measured the chains once.

**Options**
- (A) Assert hard-coded numbers in tests.
- (B) A committed baseline compared by a script, with the table generated from the same data.
- (C) Real-proof cycles as the baseline.

**Decision**
(B). `chains.rs` records every measured instruction (`CYCLES_OUT`, executor cycles and borsh size of the signed transaction, built by the same helper that submits it); `scripts/check-cycles.py` fails on growth above 10 % (exactly 10 % passes), on a label added or removed without a baseline change, on more than 10 executions and on any execution over 32 Mi; `CYCLES.md` is generated from the same file. Under `AUCTION_PROVE=1` nothing is recorded and the summary line is `PROOF[..] TOTAL`, so prover and executor cycles are never mixed. The baseline is the local native build; CI measures its own native build. Executor cycles are deterministic for one ELF and input, and toolchain differences between native builds stay well inside 10 %. Measured on the first hosted run: the CI cycles differ from the local baseline on 16 of the 17 labels, the largest relative difference being 0.082 % (`start_surplus(burn)`); the gate passed and the baseline was kept. The 17 measured totals are within 0.63 % of the ADR-036 table (Plan 3a and 3b code changes since). The P2 load test asserts two things: a first-round bid with 6 live auctions stays within 5 % of the same bid with exactly 1 live auction (1,611,475 to 1,612,210 cycles against a reference of 1,612,060), and the 18 interleaved bids (6 auctions, 3 rounds) are uniform within 5 % (measured spread 0.05 %).

**Trade-offs**
Executor cycles, not proving time: proving is tiered separately (ADR-045). Refreshing the baseline is a reviewed change in the same commit as its cause.

**Status**
Accepted (Plan 3b, Task 6)

---

## ADR-049: Coverage Gate: 80 % Lines per Crate, Our Five Crates, Tests Excluded

**Context**
Spec §9: TDD throughout and at least 80 % coverage on the Rust crates. A workspace total would let a well-tested crate hide a weak one, and counting test files inflates the figure.

**Options**
- (A) `--fail-under-lines 80` on the workspace total.
- (B) Per-crate threshold over production files only.
- (C) No gate, a report only.

**Decision**
(B). `cargo llvm-cov` over `auction_core`, `auction_engine_core`, `auction_engine_program`, `auction_sdk` (features `testing`, `rpc`) and `auction_cli`; files matching `(/tests/|_tests\.rs$|/testing/|/methods/|/examples/)` are not counted (test code, test fixtures, the guest wrappers that run only inside the zkVM, the localnet tool). `scripts/check-coverage.py` requires 80 % of lines per crate. Measured at Plan 3b Task 8: `auction_core` 99.4 %, `auction_engine_core` 95.6 %, `auction_engine_program` 80.3 %, `auction_sdk` 93.7 %, `auction_cli` 88.5 %. Excluded production files: None.

**Trade-offs**
Line coverage, not branch coverage. Guest code (`methods/guest`) runs in the zkVM and is covered by the real-guest integration suites, not by this gate.

**Status**
Accepted (Plan 3b, Task 8)

---

## ADR-050: Localnet Price Publisher by Oracle Rotation

**Context**
Localnet finding 2: the localnet oracle has no publisher, so it goes stale after an hour, and without a price move there is no shortfall, hence no F4 debt auction and no freeze path on localnet. The oracle is a twap_oracle `OraclePriceAccount` created at RAY scale; twap's `PublishPrice` writes a Q64.64 TWAP of ticks (lez-programs #401), and the engine and host read one scale per instance (spec §5.2, `Ray` in the PoC).

**Options**
- (A) Use twap `PublishPrice` and switch the instance to `Q64x64` (the host reads 1e27; mixing scales is the open upstream question).
- (B) A test-only oracle program.
- (C) Rotation: a new RAY price account for the same source at the next free window, the host's `SetMarketPriceOracle`, then the engine's `set_collateral_config` with unchanged parameters and the new oracle.

**Decision**
(C), as `auction-cli dev oracle-publish` and `dev keeper` (localnet only, ADR-046; extended to the legacy testnet on 2026-10-17, see the ADR-046 amendment). The price is checked on the engine's own feed path (`oracle::check_new_price`: `feed::observe` + `feed::require_live`) before anything is signed; both admins are checked before signing. The keeper re-publishes the current price when the oracle's age plus `--refresh-before-ms` reaches the configured maximum age. Proved on the real guests mid-auction (`rotating_the_oracle_mid_auction_keeps_bids_on_the_new_feed`).

**Trade-offs**
Three transactions per move. Between the host rotation and the engine follow-up, `liquidate` fails with `OracleMismatch` (ADR-028); a failure there leaves the two pointing at different oracles, and re-running `oracle-publish` fixes it. Each move uses a new account (accounts are never released; localnet only). Production needs a real publisher once the oracle scale is settled (M2).

**Status**
Accepted (Plan 3b, Task 10)

---

## ADR-051: Demo Scenario Parameters

**Context**
Spec §1.1: the one-command reproduction must drive a shortfall into the debt auction, a surplus into the surplus auction, and show the "no protocol token, so the host freezes new debt" path. With the default band (9000–11000 bps) the clamped price cannot leave the lot short of the debt, and a localnet run is too slow to tune by trial.

**Options**
- (A) Make positions underwater through the stability fee (slow, host-parameter dependent).
- (B) Move the market price inside the validity range with a wider band.
- (C) Inject state (not possible on a real node).

**Decision**
(B), pinned on the real guests by `demo_scenario_runs_f1_to_f5_and_the_freeze_path` with `auction_sdk::demo` (the same values as `cli/params/demo-*.json`, pinned by `the_demo_files_carry_the_pinned_scenario`). The defaults change in three places: `band_hi_bps = 20000` (the bound in spec §5.12), `debt_lot = 5000` and `bad_debt_freeze_threshold = 5000`. The price moves to 1.9 R (valid: R/2 ≤ 1.9 R ≤ 2R). A 500_000 / 300_000 position (R = 1) then raises at most about 257_850 coin from its lot, leaving a shortfall of at least about 42_150 whatever the discount at inclusion (2 % to 10 %). After the buffer (29_500) and one debt lot (5_000), at least about 7_650 of bad debt remains, above the threshold, so disabling the protocol token lets `check_solvency` freeze the host.

**Trade-offs**
The demo's band is wider than the PoC default; that is a parameter choice within spec bounds, stated in DEMO.md. The in-process scenario runs at R = 0.5 with twice the debt (the harness's standard position): same proportions, different absolute numbers.

**Status**
Accepted (Plan 3b, Task 11)

---

## ADR-052: Chain Reads Stay in Rust; Signing and Submission Go Through `lez_core`

**Context**
The Plan 4 spec ("How it is built") makes the FFI "brain only": no chain I/O and no signing. Basecamp's `lez_core` wallet module (0.4.1, `acf0cd50`, built on LEZ v0.2.4) signs and sends. But `lez_core` 0.4.1 has no block-range call, and discovery is a block scan (ADR-043). Every IPC call between modules times out after 20 s, so no call may block on a confirmation or a full scan.

**Options**
- (A) Every read through `lez_core`. Not possible: it has no block-range call, so it cannot scan.
- (B) Reads and scans in Rust, through the SDK's synchronous `Chain` over the sequencer RPC. Only signing and submission go through `lez_core.send_generic_public_transaction`.
- (C) Everything in Rust, including keystore signing and `confirm::submit`. This is the spec's fallback (designer's call 2) in case `lez_core` does not load.

**Decision**
(B), the designer's call 1:
- **Reads.** The FFI opens `RpcChain::connect_with_timeout(deployment.sequencer_url, 5 s)`. Views and plans use `ReadRetry { attempts: 2, first_delay: 1 s }`; the transaction ops use `ReadRetry::NONE`.
- **Time limits.**
  - Every FFI call has a deadline: 12 s by default (R8), or `ctx.budget_ms`, clamped to at most 15 s. Against the node, `RpcChain::with_deadline` caps each read try's timeout at the time left, makes a retry only if its pause ends before the deadline, and starts no read after it (R54, replacing R13's overrun). A call therefore ends within its budget plus the time to build its reply.
  - A module method that makes several FFI calls shares one 15 s budget (`budget_ms`, R10). Each FFI call gets what is left less what the module keeps for later steps (`budget.h`): 1 s to return the reply, and 6 s before a step's `tx_begin` and send. A view gets about 14 s for all its reads; `prepare` and `tx_poll` about 8 s. The `lez_core` send starts only if at least 3 s remain.
  - Scans are paged: `scan_page` reads at most `max_blocks` per call (default 100, at most 500).
- **Plans and signing.** The FFI returns plans as `{program_id hex, accounts [{id hex, signer}], instruction_words}`. The module turns them into `lez_core` arguments (`toLezArgs`, words as little-endian bytes) and sends. Keys never reach the FFI.

The fallback (C) was not needed. In Task 6 a token transfer sent through `lez_core` in Basecamp `e09962f5` was included by the sequencer.

**Trade-offs**
- Two clients talk to the node: `lez_core`'s and the FFI's. Both use the same wallet home (`LEE_WALLET_HOME_DIR`, the `storage.json` the SDK reads).
- The RPC endpoint is trusted, as for the CLI (sdk.md, "Program-id verification"). The FFI takes the URL from the deployment file, not from `lez_core.get_sequencer_addr`.
- The app shares the CLI's lock directory (`AUCTIONS_STATE_DIR`). The CLI and the app therefore see each other's in-flight transactions.
- A transport failure during the send is an unknown outcome, and the lock is kept (ADR-042). So is a `success:false` from `lez_core`: it may come after the request reached the sequencer (a proxy 502, a response timeout), so a retry could act twice (R53). Only failures before the send starts (our own prepare, argument building, `tx_begin`) are `not_sent` or `dropped`.

**Evidence**
- The skeleton end-to-end through `lez_core`: `apps/auctions/tests/skeleton.mjs`, commit b8623c3, written up in `docs/architecture/basecamp-app.md`.
- The whole story, standalone and installed as `.lgx`: 17e7911, f4f46e1, f7d7b2a.
- FFI tests: `view_against_a_closed_port_fails_within_12_s`, `tx_poll_stops_starting_reads_once_the_call_budget_is_spent`, `tx_begin_stops_starting_reads_once_the_call_budget_is_spent`, `budget_ms_shortens_the_call_deadline`, `scan_view_takes_one_page_and_saves_the_cursor`; the deadline tests `an_overview_of_twenty_slow_reads_finishes_inside_the_view_budget` and `a_stalled_read_near_the_deadline_ends_at_the_deadline` (`crates/auction_ffi/tests/deadline.rs`). Module tests: `a_view_gets_about_fourteen_seconds_for_all_its_reads`, `tx_status_polls_with_what_is_left_less_a_begin_and_send`.
- Module tests (LOGOS_CMOCK): `each_ffi_call_gets_what_is_left_of_the_module_budget`, `the_send_is_not_started_with_less_than_three_seconds_left_and_the_lock_is_released`, `open_wallet_treats_already_open_as_success`, `rescan_is_one_page`.
- Commits a4c0a7f, 33cbf7b, 168e7cb, 4de8cf5, 7c66352, b8623c3.

**Status**
Accepted (Plan 4, Tasks 3, 4 and 6)

---

## ADR-053: Confirmation by Polling a Cheap `txStatus`, Not by a Module Event

**Context**
The Plan 4 spec leaves one choice to the builder: an event or polling for confirmation, after checking the module host's threading (unverified). ADR-042's nonce rule must hold, and so must one in-flight transaction per signer. The CLI's `confirm::submit` blocks until it has a verdict, which would exceed the 20 s IPC timeout.

**Options**
- (A) A worker thread in the core module polls and emits `txStatus(hash, Included|Dropped)`.
- (B) `submit` returns a `txId` at once. The app polls `txStatus(txId)` every 2 s, and each poll is one FFI `tx_poll`: one height read, then one nonce read, with no loop.

**Decision**
(B). It needs no threads in a module host whose threading is unverified, and every call stays bounded (ADR-052).
- **SDK.** Confirmation is split into three steps:
  - `track_begin` takes the signer's lock and records the baseline.
  - `poll_once` runs one step of the same `verdict()`.
  - `track_end` releases the lock on a definite outcome.
- **FFI.** It exposes these as `tx_begin`, `tx_poll` and `tx_end`. `tx_end` refuses a lock path outside `<state_dir>/locks` (R7).
- **CLI.** It keeps `lock_with_current_baseline` and `confirm`. These share `verdict()` and the lock removal with the new functions, so the CLI's output is unchanged byte for byte (R6).
- **Multi-step actions.** The oracle publish is three transactions. After a step is included, `txStatus` ends it, then begins and sends the next step.
- **Replies.** Every error and every reply that ends a sequence carries `outcome: not_sent|dropped|unknown` (R27). Pending and dropped replies echo `drop_after_blocks` (R29).
- **Lane.** When the module cannot know the outcome, the lane shows "outcome unknown, lock kept", never "Dropped". It sends one `txStatus` at a time.
- **Heartbeat.** The header uses the cheap `blockHeight()` every 5 s, not a full overview (R28).

**Trade-offs**
- Pending transactions live in the module's memory. A Basecamp restart forgets them, and their lock files clear by the staleness rule within 5 blocks (ADR-042).
- A verdict reaches the screen up to 2 s late, and each active lane costs one IPC call every 2 s.
- "Included" still means "some transaction of this signer at nonce n0 applied" (ADR-042). The screens re-read their views after Done.

**Evidence**
- SDK tests: `poll_once_is_pending_until_the_nonce_moves`, `poll_once_reports_dropped_after_the_window`, `track_begin_twice_for_one_signer_is_in_flight`, `track_end_with_unknown_outcome_keeps_the_lock`.
- FFI tests: `tx_poll_reports_included`, `tx_poll_reports_dropped_after_the_window`, `tx_end_included_releases_the_lock_and_unknown_keeps_it`, `tracking_outside_the_lock_dir_is_refused`, `a_failed_tx_begin_leaves_no_lock_file`.
- Module tests: `tx_status_submits_the_next_step_after_inclusion`, `a_dropped_middle_step_stops_the_sequence`, `oracle_publish_runs_three_steps_in_order`, `a_transport_failure_of_the_send_keeps_the_lock_as_unknown`, `a_failed_send_keeps_the_lock_as_unknown`, `a_chain_error_from_tx_poll_keeps_the_transaction_and_its_lock`, `a_transaction_in_flight_is_polled_under_the_ctx_it_was_sent_with`.
- QML tests (`tst_txflow.qml`): `test_lane_shows_unknown_not_dropped`, `test_lane_sends_one_txstatus_at_a_time`, `test_lane_polls_every_two_seconds`.
- Live: the story's 172 steps spent 283 s (standalone) and 284 s (installed) in lane waits, and no lane dropped.
- Commits 3127f06, a4c0a7f, 4de8cf5, e7c2aea, d3581f1, 1ba11e1, 8b21389.

**Status**
Accepted (Plan 4, Tasks 2, 3, 4, 10 and 11)

---

## ADR-054: The App Is Tested Against the Design System Basecamp Master Ships (88330d04)

**Context**
The app must look native in Basecamp. It uses Logos.Theme tokens only (no legacy hex) and the board components `LogosNotice`, `LogosStageLane`, `LogosLink` and `LogosIcon`.

A `ui_qml` view runs on the design system of the Basecamp that loads it. If the view uses a component that this design system lacks, it does not compile, and the app's icon just spins.

Two pins are involved:
- The pinned `logos-module-builder` is `de169fd`, the one Basecamp master `e09962f5` pins. Its build graph carries design system `e43a4817` (R12).
- Basecamp `e09962f5` itself ships `88330d04`.

Our QML tests need one fixed design system and the Qt the app runs on.

**Options**
- (A) Test against whatever design system the builder graph resolves.
- (B) Build with the builder Basecamp master pins, and run the QML tests against the design system Basecamp master ships (`88330d04`) on the runtime Qt.
- (C) Vendor a copy of the design system into the repository.

**Decision**
(B). `scripts/basecamp/qml-tests.sh`:
- pins `DESIGN_SYSTEM_REV=88330d04968954be956311b0be429048a41da2ea` on the QML import path;
- takes Qt from the nixpkgs that the builder in `apps/auctions/flake.lock` uses. That is Qt 6.9.2, the runtime Qt, not the root flake's 6.12 (fixed in Task 5);
- runs `qmltestrunner` offscreen with the Basic style, as Basecamp does (R2).

Of the design system, the app's QML imports only Logos.Theme and Logos.Controls, and it contains no hex colour literals.

**Trade-offs**
- The QML tests prove the app against `88330d04` only. A Basecamp that ships another design system can change the look or refuse a component. A bump is one constant plus a test run.
- `88330d04` has no eye icon, so the reveal columns use text headings.
- `LogosIcon` renders blank in the offscreen runner (MultiEffect). Icons are therefore checked in the app, not in the tests.

**Evidence**
- `scripts/basecamp/qml-tests.sh` (4d0585c; Qt fix 0149948). 171 QML tests passed at Task 16 (17e7911, f4f46e1).
- The live story ran in Basecamp `e09962f5`, both in standalone mode and installed as `.lgx` in the full Basecamp, with no QML load errors (`docs/architecture/basecamp-app.md`).
- Rulings R2, R11 and R12 (Plan 4 ledger).

**Status**
Accepted (Plan 4, Tasks 4 and 5)

---

## ADR-055: A Fixed FFI ABI with Generic `view` and `prepare`, Dispatched on a JSON Name

**Context**
Spec §6.2 and the Plan 4 spec set the shape of the FFI:
- one `char* op(const char* json)` per operation, with panics caught;
- an `{ok, value | error{kind, message}}` envelope;
- u128 values as decimal strings;
- a committed cbindgen header, which CI checks for drift.

The screens need about 17 views and quotes and 16 actions. With one C symbol per operation, every new view would change four things: the header, the module's C++ glue, the app's `.rep` and the module's Nix build.

**Options**
- (A) One extern function and one module method per operation (`auction_ffi_quote_bid`, …).
- (B) A fixed set of seven symbols: `auction_ffi_version`, `auction_ffi_view`, `auction_ffi_prepare`, `auction_ffi_tx_begin`, `auction_ffi_tx_poll`, `auction_ffi_tx_end` and `auction_ffi_free`. `view` dispatches on `{"view": name, …}` and `prepare` on `{"action": name, …}`.

**Decision**
(B).
- **`view`** serves `deployment`, `overview`, `scan`, `live`, `settled`, `at_risk`, `auction`, `position`, `accounts` and the `quote_*` views. An unknown name is refused before the context opens.
- **`prepare`** is a serde-tagged `Action`. It maps each action to its `auction_sdk::ops::prepare_*` (ADR-040, Task 7). The reply `{steps, facts, touched}` therefore carries exactly the plans and facts the CLI prints.
- **The core module** passes `view(req)` through with its configured context. `submit(request)` runs `prepare`, then `tx_begin`, then the `lez_core` send. `accounts()` is a separate method, because a `LogosMap` reply cannot carry a list.

**Trade-offs**
- The header has not changed since a4c0a7f, although every later view and action was added behind it (header drift 0).
- Type checking moves from the C ABI into JSON. A misspelt name or field fails at run time as `bad_request`, not at compile time. Three kinds of test cover it:
  - Rust tests per view and per action;
  - parity tests against the CLI goldens;
  - QML tests on fixtures generated from the real FFI (`scripts/basecamp/gen-qml-fixtures.sh`).
- No CI step checks the fixtures for drift (parked).
- The QtRO boundary does not keep JS types:
  - lists arrive as array-likes (R43, handled by `Format.list`);
  - integers echoed from a reply arrive as doubles (`slippage_bps`, fixed in f4f46e1).

**Evidence**
- FFI tests: `an_unknown_view_is_bad_request`, `unknown_or_missing_view_is_a_bad_request`, `unknown_action_or_missing_field_is_a_bad_request`, `liquidate_plan_equals_ops`, `bid_plan_equals_ops`, `oracle_publish_plan_equals_ops`, `disable_protocol_token_plan_equals_the_cli_demo_step`, `prices_and_amounts_are_decimal_strings`, `quote_bid_view_equals_the_cli_quote`, `overview_accounting_equals_the_cli_config_line`.
- Module tests: `view_passes_ctx_and_request`, `accounts_maps_the_view`.
- CI: `scripts/ci/ffi-header-drift.sh` (`programs` job, R9).
- QML tests: `test_list_accepts_array_likes`, `test_accounts_reply_as_array_like_is_read`.
- Commits a4c0a7f, 720bdc2, e7c2aea, f4f46e1.

**Status**
Accepted (Plan 4, Tasks 3, 9 and 10)

---

## ADR-056: The 0.4 Actor Layout; `ENGINE_AUTH`, `MINT_AUTH` and Account Slots Retire

**Context**
LEZ 0.4 replaces account lists with actors `(account, program)` and messages (design note §2, §3). Every piece of engine state needs an actor. The v0.2.4 authority PDAs (`ENGINE_AUTH`, `MINT_AUTH`) and the ADR-030 unused slots existed only because a callee could not see who called it. Spike S9 showed that a message's `from` is the whole sending actor, and that a check on the program alone lets a second config of the same engine through (S9 finding 2).

**Options**
- (A) Keep the v0.2.4 PDAs and pass them along as authorisation grants.
- (B) The design note §3 layout: engine state at `(pda(E, seeds), E)` with today's seeds; token holdings and engine vaults at `(.., T)`; callers identified by the whole `from` actor; the authority PDAs and slots dropped.

**Decision**
(B), with three refinements made while building the slice (Plan 5):
- **Engine actors.** Config, collateral, accounting, liquidation record and auction are `(pda(E, ..), E)` with the ADR-020 seeds, `E` = the deployed program address. The auction vault `(pda(E, ["VAULT", auction]), T)` and the surplus buffer `(pda(E, ["BUFFER", config]), T)` hold token state on engine seeds (design note §3 table).
- **Retired.** `ENGINE_AUTH`: the host stores the bound engine actor `(K, E)` and checks `from == Some(engine_actor)` (§5). `MINT_AUTH`: a token definition names its minting actor (§6). `UnusedSlot(k)`: no account lists exist, so `None` in the config is enough.
- **User holdings live on the user's account** `(user, T)` (ruling R-3a). A signing bidder, keeper or owner admits its own fresh holding by its signature. A fresh holding of a non-signer needs `PublicAccountEvidence::Key`.
- **Holdings are multi-definition** (ruling R-3b): `Holding { balances: BTreeMap<definition, u128> }`, and debits name their definition. A junk token credited first cannot block a real one, so squatting a vault PDA does nothing. This corrects design note §6, whose "nobody can squat a holding" premise did not hold.
- **Host routing** (ruling R-5a): host root messages go to the params actor `P = (params, H)`; owner actions go through the owner's proxy `(owner, H)`. Positions are `(pda(H, ["POSITION", owner]), H)` and accept only `from == P`.

**Trade-offs**
- Every check compares a full `Actor`. A bare account-id check would accept `(config, AttackerProgram)`.
- A holding PDA that a token `Credit` creates (rather than its own program) must be admitted with `Pda` evidence (ruling R-5b). The SDK attaches it (ADR-061).
- Engine actors re-derive every address from their own stored fields, so the caller cannot substitute an account (ADR-019 (iii) holds by construction).

**Evidence**
- Design note §3, §5, §6; spikes S8 (admission) and S9 (whole-actor checks, PDAs created by their own program).
- Tests: `squatter_cannot_init_another_admins_config`, `squatting_a_fresh_holding_with_a_junk_token_does_not_block_the_real_one`, `two_definitions_coexist_in_one_holding`, `rogue_config_of_the_same_engine_cannot_seize`, `engine_actor_at_an_attacker_account_cannot_either`, `impostor_program_at_the_config_account_cannot_send_internal_messages`.
- Live: `v04/scripts/e2e.sh` (Plan 5, Task 13) runs the slice on a standalone sequencer with this layout.

**Status**
Accepted (Plan 5, Tasks 3, 5, 7-10)

---

## ADR-057: Five Conversation Blocks, Whole-Actor Checks and Seeded Probes

**Context**
0.4 has no return values and no cross-program reads. A handler returns its state and a list of messages, which run depth-first after it returns (design note §2, §4.1). Each v0.2.4 instruction must become a conversation that still commits atomically and cannot be steered by a caller or by a program the engine did not name.

**Options**
- (A) Ad-hoc message sequences per instruction.
- (B) The design note §4.1 blocks, used everywhere: **Proxy**, **Relay**, **Read**, **Sentinel**, **Assert**, plus the **Observe** composite at the collateral actor.

**Decision**
(B).
- **Proxy.** A signer's root message goes to `(signer, E)`, which forwards only if `is_authorized`; the receiver checks `from == (signer, E)`. Init, SetCollateral, Liquidate and ClaimLeftover use it.
- **Relay.** An actor writes its state, then messages the next one. The receiver checks `from` against an actor it re-derives from its own fields.
- **Read.** `ReadState` → `StateReply`. The reply is accepted only from the actor read, and only while a pending scratch field expects it.
- **Sentinel.** The last message of a response is a self-message: `Proceed` closes a Read and continues, `Finish` closes a whole conversation at the auction (ruling R-7d). Depth-first order runs it after every earlier subtree. It panics if a reply is missing, so a half-done conversation never commits.
- **Assert.** A message that only checks a precondition and panics otherwise, e.g. the clock's `AssertTimestamp` (ADR-058).
- **Seeded probes** (ruling R-8b). Grants are inherited down the call tree, so a PDA seed is attached only to a message whose subtree is empty. Where an engine message must reach a PDA that may not exist yet, a seeded leaf `Probe` goes first and the real message follows unseeded as its sibling. The engine therefore reports its own error for an absent auction or config, and no seed reaches the host.

**Trade-offs**
- Executions grow: `Liquidate` is 27 and a final `Bid` 18 (CYCLES.md), against 5 and 3-4 on v0.2.4 (ADR-036). Cycles stay under 8 % of the 10M cap.
- Each probe costs one execution.
- The SDK must declare every actor a conversation touches (ADR-061).

**Evidence**
- Design note §4.1, §4.3 (c); spike S9 (the Read/reply/Sentinel shape, atomic rollback on a later panic).
- Tests: `forged_seized_and_finish_are_refused`, `seized_outside_awaiting_seize_reverts`, `host_that_never_replies_leaves_no_auction`, `root_messages_to_internal_actors_revert`, `collateral_grant_does_not_reach_the_host`, `bid_on_an_absent_auction_reverts_with_engine_error`, `claim_before_liquidation_reverts_with_engine_error`, `forged_bid_ctx_settled_and_release_are_refused`.

**Status**
Accepted (Plan 5, Tasks 6-10)

---

## ADR-058: Claimed Time, Asserted Against the Clock with `slack_ms`

**Context**
An engine actor cannot read the clock account, because 0.4 has no cross-program reads. The pause clock, discounts and feed age all need the current time.

**Options**
- (A) Read `CLOCK_01` with a `ReadState` round trip on every time-dependent instruction.
- (B) The caller claims `now_ms` in the root message. The engine sends `AssertTimestamp { at_least: now_ms, at_most: now_ms + slack_ms }` to `(CLOCK_01, clock)` (design note §4.1, "Time").

**Decision**
(B).
- `slack_ms` is a config field set at `Init`.
- The claim can only be earlier than the clock, by at most `slack_ms`. Discounts, `t_eff` and the pause clock use `now_ms`, which favours the protocol. Feed-age checks use `now_ms + slack_ms`, so an understated claim cannot make a stale feed look fresh.
- The assert runs inside the Observe composite, with the host and oracle Reads, before the Sentinel `Proceed`.
- `slack_ms` must cover the block interval plus the wait for inclusion: a claim made at the head block is checked against the clock of the block that includes it. The harness uses 6 s. The standalone sequencer makes a block every 15 s, so the live e2e initialises with 60 s.

**Trade-offs**
- One Assert execution instead of a Read and a reply.
- A too-small `slack_ms` makes every time-dependent transaction revert, and each revert pays its whole gas limit (S8). A too-large one lets a caller backdate a claim by up to `slack_ms`.
- The slice has no setter: a wrong value means a new config.

**Evidence**
- Design note §4.1; spike S8 (15 s blocks on `networks/local.json`).
- Tests: `liquidate_with_now_outside_the_clock_window_reverts`, `stale_feed_pauses_and_reverts_liquidate`, `clock_assert_matches_the_clock_program`, `feed_age_counts_the_slack`.
- Harness: `Chain::set_now_ms` writes the clock actor as the sequencer's tick does (ruling R-P2). The live e2e exercises the same assert on the sequencer.

**Status**
Accepted (Plan 5, Tasks 2, 7-9, 13). The assert half is superseded by ADR-083 (Plan 13, LEZ v0.4.1): the claim is checked against the clock's rounded reading; the invariant and `slack_ms` stand.

---

## ADR-059: One Bid Message, Rooted at the Collateral Actor

**Context**
ADR-029 split `bid` from `bid_with_settlement` only because `Accounting` had to be in the v0.2.4 account list. On 0.4 the engine names every actor itself (design note §4.2 notes).

**Options**
- (A) Keep two variants.
- (B) One `Bid` message. The chain end (`Settled` to accounting, `Release` to collateral and config) runs whenever the fill ends the auction.

**Decision**
(B).
- `Bid { bidder, config, collateral_def, position, nonce, max_debt_in, min_collateral_out, now_ms }` is a root message at the collateral actor `C`, signed by the bidder. `C` runs Observe and sends `BidCtx` to the auction. The auction quotes and moves tokens: it burns the debt part, transfers the penalty to the buffer, and transfers or sweeps collateral from the vault to the bidder. At the chain end it settles.
- The bid stays rooted at `C`, not at a bidder proxy. The bidder's signature on its own holding is the authorisation; a proxy would add two executions and no safety (ruling R-9c).
- `SettleEmpty` (an empty lot after the keeper reward) is a separate permissionless message rooted at the config, so an absent auction reports the engine's error (rulings R-9a, R-9d).
- The `ChainEndAccountsMissing` revert disappears; the SDK always declares accounting.

**Trade-offs**
- An unsigned or underfunded bid fails with the token's error, not the v0.2.4 engine error. `VaultBelowBook` surfaces as the token's `Sweep` floor (ruling R-9c).
- Program bidders are not supported in the slice, because a program cannot sign.

**Evidence**
- Design note §4.2 rows 5-8 and notes.
- Tests: `partial_bid_then_final_bid_settles_once`, `split_bid_neutrality_holds`, `lot_emptying_final_bid_sweeps_the_vault_and_books_the_shortfall`, `a_bid_needs_the_bidder_signature_and_funds`, `empty_lot_auction_settles_and_releases_reservations`.
- Live: the e2e's partial and final bids (Task 13).

**Status**
Accepted (Plan 5, Task 9)

---

## ADR-060: Host Interface v2: `LiquidatePosition` and the `Seized` Report

**Context**
The engine can no longer read a position and the host vault before calling the host (design note §4.3 (a)). It must still book exactly what was seized (R6).

**Options**
- (A) The auction reads the position with `ReadState` and sends exact amounts; the host asserts they equal the whole position.
- (B) The host seizes and reports. `LiquidatePosition { position, custody, reply_to }` arrives from the bound engine actor; the host sweeps the whole vault to custody first, then replies `Seized` to `reply_to`.

**Decision**
(B), as in design note §5, implemented by the mock CDP host (option B there):
- **Encoding** (ruling R-P1): `EngineMsg::Seized` is variant index 5, with fields `position, owner, collateral, normalized_debt, nominal_debt`. The host encodes it without depending on the engine crate, and a test pins the index.
- **Acceptance** (ruling R-5d): the auction accepts `Seized` only in phase `AwaitingSeize`, which never survives a transaction. It accepts it only from exactly `Actor(requested_position, H)`, where `H` is the bound host's program and `requested_position` the position the `Liquidate` named.
- **Health check in the host**: `P` Reads the oracle before judging the position unsafe (ADR-028 moves into the host).
- **Order** (Transfer, then `Seized`): pinned by `liquidate_opens_an_auction_and_pays_the_keeper`. The keeper reward is paid from the auction vault inside the `Seized` subtree, so it only succeeds if the sweep landed first. The relay-sink test `liquidate_sweeps_to_custody_then_reports_seized` checks the report's content and the final balances, not the order.
- **Type match** (ruling R-F2): the collateral actor's Observe block fails `HostMismatch` unless the host's `params.collateral_def` is the type's definition, so a config cannot configure (and so cannot liquidate) a type the bound host does not hold.
- **Positions obey only their `P`**: `Seize` and `AddDebt` at a position fail `host: NotItsParams` unless they come from the params actor that created it, so a rogue `P'` of the same host program (its own oracle and bound engine) cannot seize or add debt to another `P`'s position.
- **Custody floor** (ruling R-5e): donations can reach a host vault before a seizure, so custody may receive more than `Seized.collateral`. The engine books the reported amounts, and `Finish` asserts `vault ≥ collateral − reward`. Because this is a floor, a 1-unit donation cannot block every liquidation.

**Trade-offs**
- Two fewer executions than (A), and the host stays the only reader of its own state.
- Donated surplus stays in the vault, unaccounted. This does not affect the invariant on booked amounts.
- The interface is our proposal until upstream ports the stablecoin (design note §8 task 12). The mock's layout is not upstream's, so `Init` validates the host's `ProtocolParameters` only since ADR-065 (ruling R-7c), and only against the mock's `Params`.

**Evidence**
- Design note §4.3 (a), §5; spike S9 (engine → host → engine reply, rogue config refused).
- Tests: `liquidate_sweeps_to_custody_then_reports_seized`, `liquidate_opens_an_auction_and_pays_the_keeper` (order), `seized_index_matches_the_host_encoding`, `donation_to_the_host_vault_does_not_block_liquidation`, `liquidate_refused_before_binding_and_from_any_other_actor`, `liquidate_refused_while_safe`, `collateral_type_the_host_does_not_hold_is_refused`, `seize_from_another_params_actor_reverts`, `add_debt_from_another_params_actor_reverts`.

**Status**
Accepted (Plan 5, Tasks 5, 8)

---

## ADR-061: Simulate, Then Send with a Fitted Gas Limit

**Context**
On 0.4 every public transaction must carry a `FeeDeclaration`, and a revert is charged its whole gas limit (spike S8, findings 1 and 3). A flat large limit makes every lost race expensive. Simulation with the right admitted set predicts settlement exactly (S8 finding 4).

**Options**
- (A) A flat gas limit per instruction.
- (B) The SDK simulates each plan against current state right before sending and declares `gas_limit = ceil(cycles × 1.2)`.

**Decision**
(B), in `v04/sdk`:
- **Plans** declare the root, every touched actor, the signers and the admission evidence. Evidence is attached only for fresh holdings that a token `Credit` creates at an engine PDA: the auction vault on `Liquidate` and the buffer on the first `Bid` (ruling R-5b). Signers admit their own holdings. Engine actors created by their own seed-granted messages need none (S9).
- **Simulation** is one pure function over any `StateSource`, either the live sequencer through `Snapshot` or the in-process harness (ruling R-P3). It admits what settlement admits: signers, the payer, existing accounts and evidence.
- **Fee**: `gas_limit = fit_gas(cycles)`, refused above the 10M cap, and `tip = 0`. `max_fee = gas_limit × exec price + (wire bytes + 64) × storage price`, where each price is the higher of the head base fee and the next block's ceiling. The payer is billed the cycles used, never `max_fee`.
- **Confirmation**: poll `getTransaction` until the transaction is included, then read the block's `reverted` list. A reverted transaction is included and charged, so inclusion alone does not mean it applied.
- Nothing is sent after a failed simulation.

**Trade-offs**
- One simulation per send.
- A state change between simulation and inclusion can still revert a send, at a cost of at most 1.2 × its cycles.
- `send_signed` takes explicit keys for signers the wallet does not hold (the e2e's derived actors).

**Evidence**
- Design note §4.3 (b), §8 task 9; spikes S8 and S9.
- Tests: `plans_declare_every_touched_actor`, `undeclared_fresh_recipient_is_caught_in_simulation`, `fit_gas_adds_twenty_percent_and_caps`, `max_fee_prices_gas_and_wire_bytes_at_the_next_block_ceiling`.
- Live: `v04/scripts/e2e.sh` sends every slice transaction this way; its run is recorded in `v04/README.md`.

**Status**
Accepted (Plan 5, Tasks 12, 13)

---

## ADR-062: Token Holdings Are One Actor per (Owner, Definition)

**Context**
A holding was `T`'s single actor state on the owner's account, a map `definition → balance`; any `Transfer`/`NewDefinition { initial_to }` may credit any account, so anyone (not only the owner) can stuff junk definitions into a host vault, an auction vault or the buffer until `Sweep`/`Transfer`/`Burn`, which decode and re-encode the whole map, exceed the 10M gas cap (THREAT_MODEL "LEZ 0.4 port", Plan 5 final review).

**Options**
- (a) One holding actor per `(owner, definition)`.
- (b) Debits whose cost does not depend on the map. (b) is not achievable on 0.4: a handler receives its whole `pre_state` and commits a whole post-state, so even a zero-decode patch costs O(state) cycles plus the state commitment.

**Decision**
(a). The holding of `owner` for `definition` is the token actor at `pda(T, ["HOLDING", owner, definition])`, state `{ owner, definition, balance }`. The owner's own token actor `(owner, T)` is a stateless proxy: it accepts `Transfer`/`Sweep`/`Burn` only if `is_authorized` (signature or the engine's/host's PDA seed, unchanged for callers) and forwards an unseeded `Debit` to the holding, which accepts it only from `(o, T)` where `o` re-derives the receiver with the message's definition. `Credit` goes straight to the recipient holding with `T`'s `HOLDING` seed (a leaf), which admits a fresh holding without transaction evidence (S9 finding 3).

**Consequences**
- Junk credited to an account lands in other actors and never changes the cost of a debit.
- Nothing but `NewDefinition` ever writes `(X, T)`, so a PDA definition address can no longer be pre-blocked by a credit.
- One extra execution per debit (CYCLES.md, "Liquidation slice": `Liquidate` +2, final `Bid` +3).
- Readers (engine Reads, harness, SDK) read `holding_actor(T, owner, def)`; holdings at zero keep their state.
- Admission evidence: ADR-061's `Pda` evidence for the auction vault (`Liquidate`) and the buffer (first `Bid`) is no longer needed. The one evidence left is `Pda { T, holding_seed(buffer, stable_def) }`, on a system op whose accounting reads the buffer while the buffer holding's **account** is absent (no credit yet). The SDK (`buffer_evidence`) and the harness (`World::buffer_evidence`) both test account existence, not token state (Task 8 review).

**Evidence**
- Tests (`v04/harness/tests/holdings.rs`): `junk_definitions_in_a_host_vault_do_not_change_liquidation_cost`, `junk_in_the_buffer_and_an_auction_vault_does_not_change_bid_cost` (ruling R-1a: the final bid credits the buffer in both worlds at equal cycles), `holding_lives_at_the_token_pda_and_owner_actor_stays_stateless`, `debit_only_from_the_owner_actor`, `credit_to_a_mismatched_holding_reverts`, `a_credit_cannot_pre_block_a_definition_address`; `token_core`: `holding_seed_matches_its_literal`, `holding_actor_is_the_token_pda`, `only_the_owner_actor_may_debit`; `engine_params.rs`: `protocol_definition_cannot_be_pre_blocked`; `security_system.rs`: `holding_debit_not_from_its_owner_actor`.
- Live: the slice and the system example run on this layout (`v04/scripts/e2e.sh`, `v04/README.md`).

**Status**
Accepted (Plan 6, Task 1)

---

## ADR-063: System Instructions Rooted at the Config, One Read Block at the Accounting; the Protocol Token as an Engine-PDA Definition Created at `Init`

**Context**
Design note §4.2 rows 9-16 root `settle_debt` at `Acc` and the surplus and debt takes and closes at `S`/`D`, and have `K` and `Acc` each read (ref oracle and protocol definition at `K`, buffer at `Acc`). On 0.4, `Acc` does not store its config, and a root at an absent `S`/`D` cannot report the engine's error (the reason `settle_empty` moved to `K`, ruling R-9d). v0.2.4's mint authority was a `MINT_AUTH` PDA and the protocol definition an admin-named slot, checked by a definition read at `start_debt_auction` and `check_solvency`. On 0.4 a PDA definition address could also be pre-blocked (fixed by ADR-062).

**Options**
- (A) The rows as written: roots at `Acc`/`S`/`D`, reads at both `K` and `Acc`, an admin-named protocol definition with a minter check at every debt start.
- (B) Every system root at `K`; one Read block at `Acc`; the protocol definition is the engine's PDA, created at `Init` with `minter = (K, E)`.

**Decision**
(B) (Plan 6 decisions, Tasks 2-6).
- **Roots at `K`, permissionless**: `SettleDebt`, `StartSurplus`/`TakeSurplus`/`CloseSurplus`, `StartDebt`/`TakeDebt`/`CloseDebt`, `CheckSolvency`. `K` checks `receiver == (config, E)` and that a config decodes (`WrongAccount("config")`), sends `AssertTimestamp` for every op except `SettleDebt` (ADR-058), then relays a `SystemCtx` snapshot of its config. Settle, starts and the check go to `Acc` as `System { op, now_ms, ctx }`. Takes and closes go to `S`/`D` as a seeded `Probe`, then `SurplusTake`/`SurplusClose`/`DebtTake`/`DebtClose`, so an absent auction reports the engine's error (ADR-057, seeded probes).
- **One Read block at `Acc`** replaces the separate `K` and `Acc` reads. `Acc` writes a `SystemPending`, reads the buffer's stablecoin holding and, for timed ops, the reference oracle, then sends `Proceed`. A reply is accepted only from exactly the actor read and only while pending; a second one is `WrongAccount("pending")`. An absent buffer holding reads 0 (Review Focus 1). An empty or foreign oracle reply falls back to the admin price (v0.2.4's `OutOfRange` fallback). The decision is `auction_core`'s, through the pure `engine_core::system` and `engine_core::solvency` functions, which the SDK planners also run.
- **Auctions** `S = pda(E, ["SURP", K, nonce])` and `D = pda(E, ["DEBT", K, nonce])` are created by seeded leaf messages from `Acc` (`SurplusOpen`, `DebtOpen`). `phase: Live → Ended` replaces v0.2.4's `live` and only moves forward. `S`/`D` accept takes and closes only from `(S.config, E)`. `Acc` accepts `SurplusTaken`/`SurplusReturned`/`DebtTaken`/`DebtClosed` only from the auction it re-derives from `(config, nonce)`. These guards are pure `engine_core::assertions` functions with unit tests (Task 7b).
- **Protocol token**: every `Init` sends a seeded `NewDefinition { minter: Some(K), initial_to: genesis.to, initial_supply }` to `(pda(E, ["PROTOCOL", K]), T)`; `config.protocol_token = Some(def)` iff `protocol_token_enabled`. A debt take mints through `K`: `D → K Mint` (accepted only from `debt_actor(E, K, nonce)`), then `K → def MintTo`. `token_ok`/`mint_authority_ok` are true by construction, so rows 13 and 16's definition read is dropped and `MintAuthorityMissing`/`ProtocolTokenMismatch` are unreachable.
- **Freeze**: a `Freeze` decision sends `Acc → K Freeze → host EngineFreezeNewDebt`. The host refuses it from any other `(K, E)`, and the whole check reverts (Review Focus 4).
- **Config state** (the encoding changed, so a fresh deployment is required): `pending_genesis` is scratch between `Init` and `InitReads`, `None` in every committed state. `collateral_def` is the config's one collateral type, recorded at its first `SetCollateral`; `SetEngineParams` always asserts that type's cap against a new global cap (ruling R-2a). A reference oracle may not be a token-program actor or sit at the stablecoin definition (ruling R-3b).
- **SDK plans** declare the may-touch actors (ruling R-8b): the buffer's burn pair whenever `unbacked_debt > 0` (on `StartSurplus` only if the start simulates as successful), and the host on `CheckSolvency` whenever the config can freeze. A 1-unit buffer donation therefore cannot revert a pending `CheckSolvency` or `Start*`. Residual race: the burn pair is keyed on `unbacked_debt` at planning time, so a plan built at zero leaves it out. If a shortfall is booked together with a buffer credit before inclusion, the send reverts and is charged its gas limit (ADR-061), and the keeper re-plans from fresh state.

**Trade-offs**
- `K` is on every system path: one more execution than a root at `Acc`, and timed ops pay the clock assert. Every system op stays under 3 % of the gas cap (CYCLES.md).
- Accepted divergences from v0.2.4 (ruling R-9c): an unsigned or underfunded take fails with the token's error, and v0.2.4's take-time `VaultBelowBook` surfaces as the token's `InsufficientBalance` (unreachable: only `E` debits a surplus vault). A donation to a surplus vault after its auction ended stays there, because close needs a live auction. A donation before the start is returned and booked at close (Review Focus 2).
- `MintAuthorityMissing` and `ProtocolTokenMismatch` stay in the error table but cannot occur.
- Claimed time (ADR-058) also backdates a surplus or debt auction's `start_ms` and the accounting's `last_surplus_end_ms`/`last_debt_end_ms` by up to `slack_ms`: that moves bounded value from the protocol to takers and lets the next start, including the relist, come up to `slack_ms` early.
- The config's own protocol definition `protocol_def(E, K)` is refused as the stablecoin (`Init`) and as the collateral (`SetCollateral`) with `WrongAccount("protocol_token")`, whether or not the protocol token is enabled. This is stricter than v0.2.4's `check_distinct_slots`, which compared slots only when the token was configured: in 0.4 the definition exists from `Init` with `K` as minter, and `SetEngineParams` can enable the token later, so a permissionless debt take could otherwise mint the config's collateral or stablecoin.

**Evidence**
- Design note §4.2 rows 9-16 and its "As built (Plan 6)" note; ruling R-9d; Plan 6 Tasks 2-8.
- Tests: `settle_debt_on_a_fresh_config_reads_an_absent_buffer_as_zero`, `donation_to_a_future_surplus_vault_is_returned_and_booked`, `unpublished_reference_oracle_falls_back_to_the_admin_price`, `relist_delay_boundary_uses_the_claimed_time`, `fresh_config_without_protocol_token_freezes_above_threshold`, `freeze_after_the_host_was_rebound_reverts_atomically`, `init_creates_the_protocol_definition_with_minter_k`, `impostor_at_engine_accounts_cannot_send_system_internals`, `rogue_config_conversations_land_only_on_its_own_actors`, `duplicate_buffer_reply_reverts`, `system_plans_attach_buffer_evidence_only_when_absent`, `check_solvency_plan_survives_a_donation_to_the_buffer`.
- Live: `v04/sdk/examples/system.rs` (stage `system` of `v04/scripts/e2e.sh`) runs `settle_debt`, one debt auction, one surplus auction and `check_solvency` on a standalone sequencer; the run is recorded in `v04/README.md`.

**Status**
Accepted (Plan 6, Tasks 2-9)

---

## ADR-064: Bounded `slack_ms` and a `SetSlack` Admin Instruction

**Context**
`slack_ms` is the clock slack for claimed time (ADR-058). It was set at `Init` only and had no bounds. A value too small makes every timed transaction miss the claim window, and each revert pays its whole gas limit (S8). A value too large lets a caller backdate a claim by that much. A wrong value meant a new config. Plan 6 kept it unsettable because each collateral actor caches it in its `ObserveCtx`.

**Options**
- (A) Leave it fixed at `Init`, unbounded.
- (B) Bound it at `Init` and let the admin change it, within the same bounds, with the collateral actor's copy updated in the same transaction.

**Decision**
(B) (Plan 7, Task 2 and fix round 1, ruling R-2a).
- **Bounds**: `MIN_SLACK_MS = 1_000` and `MAX_SLACK_MS = 300_000`, in `engine_core::check` with `slack_in_range`. Outside them the engine returns the existing `InvalidConfig` (code 5). No new error variant: the error enum is in a frozen crate.
- **Floor**: 1 s only guards against an obviously wrong value, such as 0, whose every timed transaction would revert at its full gas limit (S8). It is not a safe value. The operator must still set at least the block interval plus the inclusion wait (ADR-058).
- **Ceiling**: 300 s is the most a claim can be backdated. Backdating moves value to takers and brings auction starts forward (ADR-058, ADR-063), so it must have a limit.
- **`Init`** checks the bounds next to `params.validate()`.
- **`SetSlack { salt, slack_ms }`** is variant 45, appended after `Freeze`. It follows the `SetEngineParams` route: the admin's proxy sends a seeded `Probe { Config }`, then the message to the config. The config checks the admin and the bounds and writes `slack_ms`.
- **The relay**: if the config has a recorded collateral type, it also sends `SlackUpdate { slack_ms }` (variant 46) to `collateral_actor(E, K, def)`, behind a seeded `Probe { Collateral }`, as `SetEngineParams` does for `AssertCapAtMost`. The collateral actor accepts it only from its own config (the same whole-actor sender check as `Configure` and `AssertCapAtMost`), writes only `ctx.slack_ms` and sends nothing. With no recorded type there is nothing to relay. This supersedes Plan 6's "slack is not settable because each collateral actor caches it in `ObserveCtx`": the cache is now refreshed by `SlackUpdate` as well as by `SetCollateral`.
- **No lock check**: `SetSlack` skips the cap check and `AssertSystemIdle`. Slack is not a locked field, and no live auction's stored terms change, because an auction keeps the `start_ms` it already has.
- **When the new value applies**: the config and the collateral actor hold it when the transaction lands, so the next `ObserveFeed` or `Liquidate` uses it. Each system instruction copies it from the config when it relays its context, so the next one uses it too. A transaction already included keeps the value it ran with.

**Trade-offs**
- `SetSlack` costs two more executions while a collateral type is recorded.
- An admin can raise the slack up to the ceiling at any time. The ceiling is the limit on that power.

**Evidence**
- Tests: `set_slack_updates_config_and_next_observation_uses_it`, `set_slack_without_collateral_type_only_updates_config`, `slack_update_rejected_from_non_config_sender`, `set_slack_accepts_bounds`, `set_slack_rejects_out_of_range`, `set_slack_rejects_non_admin`, `init_rejects_out_of_range_slack`, `set_slack_round_trips_at_index_45`, `slack_update_round_trips_at_index_46`, `plan_set_slack_declares_proxy_config_and_collateral`, `plan_set_slack_without_collateral_declares_proxy_and_config`.
- Cost: the `SetSlack` row in `v04/CYCLES.md` (5 executions with a recorded type).

**Status**
Accepted (Plan 7, Task 2)

---

## ADR-065: `Init` Checks the Host's Parameters Against Its Own (R-7c)

**Context**
`Init` takes `host`, `token`, `stable_def` and `oracle` as separate arguments and checked none of them against each other. An admin could bind a config to a host that mints a different stablecoin, uses another token program, or reads another oracle; every later liquidation would then judge positions by one oracle and seize by another, or settle in a stablecoin the host does not mint. Ruling R-7c deferred the check because the upstream host's parameters were not ported (ADR-060).

**Options**
- (A) Leave the arguments unchecked and rely on the admin (ADR-060's position).
- (B) The config reads the host in the same transaction as the oracle read and compares.
- (C) Compare at `SetCollateral`, which already reads the host for the redemption price.

**Decision**
(B). The config is created with `pending_host_read: true` (a new last field of `ConfigState`, so the layout of the fields before it is unchanged). `InitReads` sends `ReadState` to `config.host` beside the oracle's. A `StateReply` is accepted at the config only from exactly `config.host` while `pending_host_read` is set. It must decode as the mock's `Params`, and `check::host_params_match` compares:
- `stable_def` and `token` with the config's: otherwise `HostMismatch` (11);
- `oracle` with the config's oracle, whole actor: otherwise `OracleMismatch` (13).

A reply that is not `Params` is `HostMismatch`. The `Proceed` sentinel fails with `HostMismatch` while `pending_host_read` is set, so a host that never answers reverts the whole transaction and nothing `Init` creates survives. No new error code or message variant: `EngineError` is frozen and `EngineMsg` is append-only.

**Re-point when the upstream host lands (design note §8 task 12)**
The check reads our mock's `Params` layout (`mock_host_core::Params`), which is not upstream's. When the upstream host is ported, `on_host_reply` in `read.rs` and the arguments of `host_params_match` are replaced by the upstream `ProtocolParameters` and its oracle slot; the flag, the sentinel and the tests stay.

**Trade-offs**
- `Init` costs one more read (two executions) and the host's actor joins its declared actors: the SDK's `plan_init` and the harness's `proxy_actors` list `args.host`.
- A host that cannot be read at `Init` cannot be used. That is intended: the engine needs the host's state for every later read.
- Threat model: the check catches admin mis-configuration. It does not authenticate the host program: any program whose state decodes as `Params` with matching fields passes.
- The check is made once, at `Init`. A host that later rebinds to another oracle is not noticed here; that is the host's own authority to guard.

**Evidence**
- Tests: `host_params_match_accepts_equal`, `host_params_match_rejects_stable_def`, `host_params_match_rejects_token`, `host_params_match_rejects_oracle` (unit); `init_succeeds_with_matching_host`, `init_reverts_when_host_names_another_stablecoin`, `init_reverts_when_host_names_another_token`, `init_reverts_when_host_names_another_oracle`, `init_reverts_when_host_never_replies`, `init_refuses_a_matching_params_reply_from_an_actor_that_is_not_the_host` (harness).
- Cost: the `Init` row in `v04/CYCLES.md`.

**Status**
Accepted (Plan 7, Task 3)

---

## ADR-066: Discovery by Root-Call Block Scan, Candidates Confirmed by State Reads

**Context**
A keeper has to find the auctions, positions, surplus auctions and debt auctions of a config. LEZ 0.4 has no account-listing RPC and no event stream a client can rely on: a standalone sequencer never finalizes, so anything that waits for finality never fires. Plan 7 needs the discovery core before the live wiring (Task 5).

**Options**
- (A) Subscribe to events.
- (B) Scan the blocks and read the root call of each transaction.
- (C) Keep an index in the engine's own state.

**Decision**
(B) (Plan 7, Task 4), ported from the v0.2.4 scanner (ADR-008, ADR-043).
- **Root-call discovery**: every user-initiated action that creates or touches an auction is a root call to the engine program whose message names the config. `collect` reads a transaction only if it did not revert, its `root_to` is an actor of the engine program, and its message decodes as an `EngineMsg` naming the scan's config. `Liquidate` yields the auction `(position, nonce)` and the position; `Bid`, `ClaimLeftover` and `SettleEmpty` yield the auction; `StartSurplus` and `StartDebt` yield the nonce. All other variants are ignored, and a message that does not decode is skipped, not an error.
- **Candidate, then state read**: what the scan finds are candidates. A transaction can be included and still have been built to look right (a message a different version would decode, an auction since settled). The caller confirms each candidate by reading its actor's state, as the v0.2.4 list commands read each id and dropped those that no longer decoded. The sets are sets, so a rescan never duplicates, and a candidate that no longer exists is harmless.
- **No events**: (A) is rejected because a standalone sequencer never finalizes. (C) is rejected because the engine's state is frozen and the index would cost every transaction.
- **The anchor**: the cursor records the hash of block 2 (`ANCHOR_BLOCK`). Block 2 is the first block whose contents depend on the run (it is the first stamped with the wall clock), so it differs on any re-created chain whatever genesis holds. Block 1 (genesis, timestamp 0) also differed across our re-created chains on 0.4, so genesis evidently carries per-run data there; but that depends on how genesis is configured and a fixed-genesis deployment could reproduce it, so block 1 is not relied on (ruling R-5a). A restart on the same data directory was not exercised. A node with another anchor, or an anchorless cursor that has passed block 2, discards the cursor and rescans from block 1 (`restarted`). The cursor also keeps the hashes of its last `reorg_depth + 1` blocks (`recent`). A rewind (after a changed cursor block or a cursor above the head) goes back `reorg_depth` blocks and is accepted only if it reaches genesis or the node's hash of the rewind block equals the recorded one. Otherwise the scan fails with `SdkError::ScanFork { at }` (also for a block that does not extend the last, or for block 2 changing mid-scan), and the caller rescans from block 1. A block the node does not return is `SdkError::MissingBlock(id)`.
- **Live check (Plan 7, Task 5)**: on a standalone LEZ v0.4.0-rc1 sequencer, an `e2e.sh down` / `e2e.sh up` cycle (`up` wipes the home and sets the chain up afresh, so this re-created the chain; it was not a restart on the same data directory) gave block 1 hash `aee83220...fc3a` and `22ddf4bd...9531`, both with timestamp 0, and block 2 hashes `69c1eb7f...2de7` and `dde300d4...0b63` with wall-clock timestamps. So block 1's hash did NOT repeat across the down/up cycle. Block 2 stays the anchor (R-5a). `SequencerClient` supplies `BlockSource`: `getBlockRange(from, to)` is inclusive and stops at the first block the node lacks, block timestamps are milliseconds, hashes are `HashType([u8; 32])`; `live_auctions` confirms the candidates by reading each auction's engine state.
- **Shape**: `BlockSource` is two async methods (`last_block_id`, `blocks(from, to)` inclusive), so the core runs against an in-memory chain in tests and the live `SequencerClient` supplies it in Task 5. `scan` is a loop over `scan_page`, which reads at most `max_blocks` new blocks (0 counts as 1) so a caller with a time budget can page. Neither `scan` nor `collect` mutates its input: a failed scan leaves the caller's cursor as it was.
- **Persistence**: the cursor is plain data with borsh derives, and the caller stores it. Hashes are `[u8; 32]`, not hex strings, and absent values are `Option`, not empty strings. `Found` holds `AccountId`s directly, because `AccountId` is `Ord` and borsh-serializable in the pinned version.

**Trade-offs**
- Work is O(blocks) off-chain, with no push. A persisted cursor and paging bound it.
- `recent` bounds a reorganisation to `reorg_depth` (default 10); deeper needs a rescan from block 1.
- `collect` clones the sets once per call; the scan itself uses an in-place variant on its own copy.
- A discovered candidate is not proof of an auction; the state read is mandatory.

**Evidence**
- Tests (`v04/sdk/tests/scan.rs`, 18): `finds_auctions_and_positions_incrementally`, `rewinds_on_changed_hash`, `rewind_arithmetic_is_exact`, `replaced_chain_rescans_from_genesis`, `matching_anchor_scans_incrementally`, `anchorless_cursor_is_rebuilt_once`, `cursor_above_head_rewinds_only_when_provable`, `fork_deeper_than_reorg_depth_fails`, `missing_cursor_block_is_an_error`, `cursor_unchanged_on_missing_block`, `scan_page_stops_at_max_blocks_and_reports_done`, `collect_finds_liquidate_bid_surplus_debt`, `collect_ignores_other_config`, `collect_skips_reverted_tx`, `collect_ignores_other_program`, `collect_skips_undecodable_root_message`, `cursor_round_trips_through_borsh`, `collect_ignores_set_slack_and_init_root_calls`; and in `v04/sdk/tests/scan_live.rs`: `live_auctions_drops_candidates_without_state`, `live_auctions_empty_when_nothing_found`.

**Status**
Accepted (Plan 7, Task 4; live wiring and e2e check Task 5)

---

## ADR-067: Live Oracle Pricing on Every Bid; Bounded Last-Good TWAP Under a Stale Feed (Built on v04, Plan 9)

**Context**
A Dutch collateral auction can fix its price when it opens or read the market at every bid. Public designs that fix it, such as Maker's Clipper with `top = feed x buf` at `kick`, need restart machinery (`redo`, allowed past `tail` or below `cusp`, with a reward) because the price drifts from the market after `kick`. Separately, RFP R5 asks that operations continue under a pause. Today a stale, low-confidence or out-of-range feed pauses the type and every bid is refused (ADR-005), so no debt is recovered during an outage.

**Options**
- Pricing: (A) fix the price at open and add `redo`/`cusp`/`tail`; (B) re-read the oracle at every bid, with a time-rising discount only.
- Stale feed: (A) refuse bids (today); (B) freeze the price seen at auction open; (C) keep bidding at the last good TWAP, only while it is younger than a configurable maximum age and never below the auction's floor.

**Decision**
- **Pricing: (B), as built.** Every bid validates the feed and computes `P = clamp(M, R·lo, R·hi)`, then pays `floor(coin x P / (1 - d))` with `d` from the auction's schedule (capped at 30%). No restart and no expiry (ADR-012): with a live market term a reset would only move the discount back to its start. Inside the band the auction follows the market both ways; outside it the band edge holds (ADR-005), which is the one case where it can stop being worth bidding or sell below market. That happens when `M` leaves `[R·lo, R·hi]`: above it, bidding stops once `M > R·hi / (1 - d_max)` (with `hi = 11000` and the 10 % maximum of the `rai_default` test schedule, that is `M > 1.1R / 0.9`, inside the `[R/2, 2R]` validity range); below it, the sale is under market by the gap to `R·lo`.
- **Stale feed: (C), decided (spec D4), not built.** Bids on live auctions continue at the last good TWAP within the maximum age and above the floor. Risk-reducing operations (settle, claim leftover, settle debt, owner actions) run under every pause level. The TWAP is M2 (E1); the stepped pause levels that apply D4 are M1 (E2). Until then the as-built rule stands: bids are refused on an invalid feed and the discount clock stops while the type is paused.
- (A) is rejected because no debt is recovered while the feed is down, the lot carries the market risk and its cap reservation stays held. (B) is rejected because it is the fixed-price drift with no `redo` to escape it.
- **OEV**: the rising discount competes the bidder-side value back to the protocol; the keeper reward (zero below `debt_floor`, otherwise `min(tip + chip x debt, reward_cap, penalty)`) and the schedule's starting discount (2% in `rai_default`) are the only fixed prizes. Both are per-type parameters, and the reward is capped. Oracle-level recapture (SVR, Oval, API3) is outside the engine.

**Trade-offs**
- Every bid pays for a feed read: on 0.4 the Observe block is 7 of the 15 executions of a partial bid.
- The band clamp trades price fidelity for protection against a bad feed.
- (C) prices bids on data up to the maximum age old; the age bound and the floor limit that, and a TWAP resists one bad print better than spot. The floor's definition and the age default belong to the Tier 2 engine design.
- A bidder who sees the market move before the oracle can trade the lag, within the maximum age and the band.

**Evidence**
- Code: `quote_bid` (`crates/auction_core/src/auction.rs` lines 91-150), `validate_feed` and `bid_price` (`crates/auction_core/src/price.rs`), `live_price` (`v04/engine_core/src/feed.rs`), the keeper reward (`crates/auction_core/src/liquidation.rs` lines 86-93).
- Tests (as built): `bid_rejects_invalid_feed`, `discount_frozen_while_paused` (an admin pause), `unsold_auction_holds_max_discount_and_keeps_its_reservation` (`programs/integration_tests/tests/bid.rs`); for a stale feed's frozen clock, `derived_onset_closes_unobserved_gap` (`crates/auction_core/src/pause.rs`) and `observe_feed_persists_stale_pause` (`programs/integration_tests/tests/observe.rs`); `a_stale_feed_stops_the_bid` (`v04/harness/tests/bid.rs`, still passing under the legacy preset, D4 off). D4's tests are listed under Status and in ADR-074.
- Cost: `Liquidate`, `Bid (partial)` and `Bid (final)` rows in `v04/CYCLES.md`; breakdown in `docs/architecture/pricing-model.md` §4.
- Research: `docs/research/2026-11-07-evm-engines.md` §A1 (Clipper `redo`/`cusp`/`tail`), §A15 (OEV).

**Status**
Pricing accepted (as built since spec v5). Stale-feed rule decided (spec D4) and **built (Plan 9)** on the v04 engine only; the v0.2.4 engine is frozen (ADR-069) and keeps refusing bids on an invalid feed.
- As built, D4 is per type and off unless `RiskArgs.stale_bid_max_age_ms > 0` and the TWAP is on; the floor is `stale_cap_ray = floor(P_liq · RAY / (RAY − d_max_eff))`, fixed at `Seized`; the discount stays frozen during the outage (ADR-074). The TWAP is ADR-070; the stepped pause levels are ADR-073.
- On v04, live bids now also take the confidence edge and a one-sided TWAP anchor (ADR-071, ADR-072); under the legacy preset at confidence 0 the bid price is `clamp(M, R·lo, R·hi)` as above.
- Tests (D4): `stale_feed_bid_uses_the_last_good_twap`, `stale_feed_bid_refused_past_max_age`, `stale_feed_bid_refused_without_min_obs`, `stale_feed_bid_refused_on_an_auction_opened_without_d4`, `stale_feed_bid_held_at_the_floor`, `discount_stays_frozen_across_fallback_bids`, `fallback_final_bid_settles_and_releases` (`v04/harness/tests/stale_bids.rs`); `every_operation_with_a_stale_feed` (`v04/harness/tests/pause_matrix.rs`).

---

## ADR-068: Withdrawn

Recorded a bid price (superseding ADR-014). Removed on 2026-12-22 for the same reason.

---

## ADR-069: Tier 2 Leaves the v0.2.4 Sources Untouched; New Pure Logic in `v04/risk_core`

**Context**
The `rfp014-poc` guest, the v0.2.4 engine's public evidence, compiles `programs/**`, `crates/auction_core/src/**` and `crates/auction_engine_params/src/**`, and embeds their paths and line numbers in panic locations. Any edit to those files, even one behind a cargo feature, moves lines and so changes the guest. The Tier 2 engine design (spec 2026-11-08) needs new refusal codes, new per-type parameters, a parameterised feed check and new pure logic.

**Options**
- (A) Grow `auction_core` behind a cargo feature (the parent spec's S2).
- (B) Edit nothing on those paths. Put new pure logic in a new v04-only crate and new fields in v04-only structs appended to v04 messages.

**Decision**
(B) (spec §2, supersedes S2).
- **Frozen**: every file under the root `programs/`, `crates/auction_core/` and `crates/auction_engine_params/`, and the root `Cargo.toml` and `Cargo.lock`. `v04/programs/` is not frozen.
- **Consequences**: `EngineError` gains no variant, so the new codes are `risk_core::RiskError` (ADR-076). `CollateralArgs` gains no field, so the Tier 2 parameters travel in `RiskArgs`, appended to `SetCollateral` and `Configure` (ADR-082). v0.2.4's `validate_feed` is re-implemented as `risk_core::feed::validate_feed_ext`, with the sanity window and the pin bounds as `FeedPolicy` fields; under `FeedPolicy::legacy` it returns exactly what `validate_feed` returns, and v04's `feed::observe` uses it.
- **`v04/risk_core`**: pure, with no LEZ dependency; `no_std` outside its tests (`#![cfg_attr(not(test), no_std)]`, with `alloc`) and `forbid(unsafe_code)`. It depends on `auction_core` for math, units, the schedule and the price types; its `borsh` derives sit behind a `borsh` feature that `engine_core` and the guest enable, and its presets behind `presets` (ADR-082). It builds for the host and the riscv guest. Because `auction_core::math` is frozen, `risk_core` carries its own multiply-divide wrapper (ADR-070).
- **The check**: `scripts/check-frozen-v024.sh [BASE]` runs `git diff --stat BASE -- programs/ crates/auction_core/ crates/auction_engine_params/ Cargo.toml Cargo.lock` (default base `23a57bb`) and exits 1 on any output. `guests.yml` runs it next to `scripts/check-guests.sh` and the rebuild-and-byte-compare.

**Trade-offs**
- `validate_feed_ext` duplicates `validate_feed`; a differential test holds them equal under the legacy policy.
- A `git diff` against a commit does not see an untracked new file under a frozen path. A clean CI checkout does.
- Two crates now hold price logic; the v04 engine runs `risk_core`'s.

**Evidence**
- Script: `scripts/check-frozen-v024.sh`; tests `test_clean_tree_passes`, `test_frozen_file_change_fails`, `test_v04_change_passes`, `test_root_manifest_change_fails` (`scripts/tests/test_check_frozen_v024.py`).
- Differential (`v04/risk_core/src/feed.rs`): proptests `validate_feed_ext_matches_v024_under_legacy_policy` and `validate_feed_ext_matches_v024_at_the_boundaries`; `legacy_sanity_bounds_equal_v024`, `validate_feed_ext_saturates_the_high_bound_like_v024`, `validate_feed_ext_checks_in_v024_order_and_maps_faults`, `legacy_policy_pins_nothing`.
- Kani `validate_feed_ext_equals_validate_feed_legacy` and `legacy_sanity_bounds_equal_v024` (`v04/risk_core/src/kani_proofs.rs`): Kani harnesses written, not run (no Kani in WSL), as ADR-015.

**Status**
Accepted (Plan 9, Task 1; applies to every Tier 2 plan)

---

## ADR-070: On-Chain TWAP: an 8-Slot Ring of Validated Mids at the Collateral Actor

**Context**
R2 asks for time-weighted or confidence-adjusted prices. v04 priced every liquidation and bid from one spot reading, so one bad print could set a keeper reward or a bid's payout. The upstream twap producer's Q64.64 scale is not reconciled with the host's 1e27 (lez-programs #401).

**Options**
- (A) Keep spot only.
- (B) Read a TWAP from an external producer.
- (C) Keep a ring of the engine's own validated observations at the collateral actor and average it on chain.

**Decision**
(C) (spec §3.1.1-§3.1.3; `v04/risk_core/src/twap.rs`).
- **Data**: `CollateralExt.ring: TwapRing { samples: Vec<Sample { ts_ms, price_ray }>, last_conf_bps }`, oldest first, at most `TWAP_CAPACITY = 8` samples. Only the Observe block's `Proceed` writes it. `SetCollateral`, `ObserveFeed`, `Liquidate` and `Bid` already ran that block, and `SetPauseLevel` ends with it, so the ring adds no message or execution. The copy of the collateral state carried in `LiqCtx`, `Open` and the auction's quote scratch drops the ring (`CollateralState::for_quote`).
- **Recording** (`record`, ruling R9-6): only while `twap_window_ms > 0`, so legacy state keeps an empty ring, and only for a reading that passes `validate_feed_ext`. The sample time is `min(reading.timestamp_ms, now_ms)`. The reading is skipped if that time is not after the newest sample's (the same publish seen again) or is less than `twap_min_spacing_ms` after it; otherwise it is appended, the oldest is dropped past 8, and `last_conf_bps` becomes the reading's confidence in bps. A reverted transaction drops its sample. `SetCollateral` keeps the ring and the pause level.
- **TWAP** (`twap(ring, now, window, min_obs, max_age)`, with `max_age` the type's `max_oracle_age_ms`): `anchor = min(now, newest.ts + max_age)`, `lo = anchor − window` (saturating). Walking newest first, each sample weighs the time it was the current publication, clipped to `[lo, anchor]`. An older sample that was current for longer than `max_age` stops the walk: a stale period breaks the TWAP, so after an outage it needs `twap_min_obs` fresh samples. No TWAP (`None`) with fewer than `twap_min_obs` weighted samples or zero total weight. `T = Σ floor(p_i · w_i / Σw)`. The anchor keeps the last-good TWAP constant for the whole of an outage, which D4 uses (ADR-074).
- **Bounds**: `T` lies in `[min p_i − 7, max p_i]` of the used samples, the lower end saturating at 0. The upper bound is exact. The lower one is not `min p_i`: each of the at most 8 terms floors away less than one unit (prices 1 and 1 with weights 1 and 2 give `T = 0`; Plan 9 pre-flight ruling).
- **Multiply-divide (Plan 9 Task 11)**: the TWAP's terms, `validate_feed_ext`'s confidence limit and sanity bounds, `conf_bps`, `edge`, the TWAP anchor, the deviation test `within_deviation`, the stale cap and the floored price call `risk_core::math::{mul_div_floor, mul_div_ceil}` instead of `auction_core::math`. Two steps still call the frozen `auction_core::math::mul_div_floor`: the band clamp `band`, which is `auction_core::price::bid_price` (two calls, for `R·lo` and `R·hi`) and ends every price in `risk_core::price`, and `auction_core::price::to_ray`, which `validate_feed_ext` uses to convert a Q64x64 reading (a Ray reading needs no division). The frozen `auction_core` functions (ADR-069) always run a 128-step bit-serial division on u128, about 10,300 guest cycles a call (spike S4, ADR-022). `risk_core::math` divides natively when `x · y` fits a u128, where the 256-bit product's high half is 0 and the quotient is necessarily the same. When it does not fit, it splits one factor by the divisor, `x = q · d + r`, and returns `q · y + floor(r · y / d)` when `r · y` fits (added after the Plan 9 final review); that is exact, because `q · y` is an integer. It calls the frozen function only when neither applies. Results and errors are equal on every input, pinned by a differential test. It must not be "fixed" back to `auction_core::math`.

**Trade-offs**
- Up to 198 more bytes on the collateral actor, decoded and encoded on every observing message. A partial bid with 8 samples costs 16,312 cycles more than with 1.
- The ring fills only as often as someone observes, and a keeper must observe about every `twap_min_spacing_ms` (the K1 keeper, not built). The spacing rule caps recording at one sample per spacing interval; it does not make extra observations harmless (next point).
- **The window is at most 8 spacings (Plan 9 final review, enforced after it).** The ring holds 8 samples (`record` drops the oldest past 8), and the oldest weighs nothing before its own time (`start = max(s.ts, lo)`). With `twap_window_ms > 8 · twap_min_spacing_ms`, anyone calling the permissionless `ObserveFeed` once per spacing interval would evict older samples, and the TWAP would cover only about the last 7-8 spacing intervals, however long the window. `RiskArgs::validate` refuses such settings (field `twap_window_ms`, wire `InvalidConfig`; test `risk_args_refuse_a_window_longer_than_the_ring`). At the bound a full ring spans at least 7 spacings, so the TWAP covers at least 7/8 of its window; that last eighth is the accepted residue. The recommended preset has 6 spacings per window (1,800,000 / 300,000). The e2e `tier2` stage's spacing moved from 10,000 ms to 40,000 ms to satisfy the bound (300,000 / 40,000 = 7.5). Cost: the spacing is at most the feed max age (R9-3), so a window is at most 8 feed max ages, and a 24 h window needs samples at least 3 h apart. What still bounds a payout in the code: every sample is a validated oracle mid (`validate_feed_ext`: max age, `max_conf_bps`, the sanity window around `R`); a live bid never pays at more than `band(edge(M))`, because the anchor only lowers the price (`live_bid_price` takes the `min`), and `band` clamps to `[R·lo, R·hi]`; a D4 bid is also held at the stale floor (ADR-074).
- **Sample time is the claimed `now` (Plan 9 final review).** `record` stores `min(reading.timestamp_ms, now_ms)`, and `now_ms` is the caller's claim, asserted only within `[clock − slack_ms, clock]`. A reading published within the last `slack_ms` can therefore be stored up to `slack_ms` before its publish time, which gives a fresh print up to `slack_ms` of weight it did not earn. With `twap_min_spacing_ms <= slack_ms` the same publication can be recorded twice: first at a backdated claim, then again at its own time, because the second time is more than `spacing` after the first and so passes the dedupe. It then counts twice toward `twap_min_obs`. The e2e `tier2` stage (spacing 10,000 ms; slack 60,000 ms, the SDK session default `DEFAULT_SLACK_MS`) is in this regime. Not enforced; a bound such as `twap_min_spacing_ms >= slack_ms` is not decided.
- **Cost and price (Plan 9 final review, closed for the TWAP).** With the first native route alone, a TWAP term `p · w` went back to the frozen division once it passed 2^128, above a price of about 567,000 in the measured world. The second route removes that: a term is `p · w / Σw` with both weights below 2^64, so `(p mod Σw) · w` always fits and the term is native at any price. The same holds for every call that divides by 10,000. What still takes the frozen division does so at every price and is inside the measured rows: `auction_core`'s own band clamp and settlement arithmetic, and the stale cap, whose operands and divisor are all RAY-scale. One residue: `conf_bps = ceil(c · 10_000 / M)` takes one frozen division when the confidence `c`, as a price, is about 34,000,000 or more; not measured. Rejected: separate budgets for a slow path, which would have left the cost dependent on the price.
- The gap rule reuses the feed's own maximum age, so there is no new parameter, but a type with a long maximum age tolerates long gaps in its TWAP.
- A sample whose time equals `now` has zero weight, so it does not count toward `twap_min_obs` in the transaction that records it.

**Evidence**
- Tests (`v04/risk_core/src/twap.rs`): `twap_single_sample_is_its_price`, `twap_weights_by_time_current`, `twap_ignores_samples_before_the_window`, `twap_partly_weights_the_sample_crossing_the_window`, `twap_gap_longer_than_max_age_drops_older_samples`, `twap_below_min_obs_is_unavailable`, `twap_is_constant_during_an_outage`, `twap_with_now_before_the_newest_sample_does_not_underflow`, `record_skips_same_publish_and_close_spacing`, `record_clamps_a_future_timestamp_to_now`, `ring_drops_the_oldest_past_capacity`, `twap_floor_rounding_can_fall_below_the_smallest_price`; proptests `twap_within_sample_range` and `record_keeps_the_ring_spaced_and_bounded`. `for_quote_strips_the_ring` (`v04/engine_core/src/ext.rs`), `observe_reports_conf_bps_and_record_takes_valid_readings_only` (`v04/engine_core/src/feed.rs`). Harness (`v04/harness/tests/twap.rs`): `liquidate_refused_until_twap_has_min_obs`, `invalid_reading_is_not_recorded`, `observe_feed_fills_the_ring`, `set_collateral_keeps_the_ring_and_the_level`.
- `risk_core::math` (`v04/risk_core/src/math.rs`): `edge_cases_match_auction_core` (17 fixed cases, including `d = 0`, overflow and `u128::MAX`), the 4,096-case proptests `equals_auction_core` and `split_route_equals_auction_core` (a wide factor, the other factor and the divisor up to 2^64), all against `auction_core::math`, floor and ceiling; and `a_twap_term_never_takes_the_frozen_path`.
- Kani `twap_bounded_by_samples` (rings of up to 3 samples, prices below 2^64): Kani harnesses written, not run (no Kani in WSL), as ADR-015. Under its assumptions `twap`'s `crate::math` call always takes the native path; its `#[kani::stub]` of `auction_core::math::mul_div_floor` covers only the fallback, and needs `-Z stubbing`.
- **Cost (Plan 9 ruling R9-10)**, measured by `v04/harness/tests/cycles_tier2.rs` under `RiskArgs::recommended()` with a full ring, at the price 0.5 (`v04/CYCLES.md`, Tier 2 table), re-measured 2026-11-12 after the second native route. A full ring is the worst case for ring fill. `tier2_rows_fit_the_budget` asserts the budgets and `bid_cost_is_independent_of_ring_fill` the spread at that price; `tier2_rows_fit_the_budget_at_a_high_price` asserts `Liquidate` and a partial `Bid` at a price of 2,000,000. "Before" is the same test run during Plan 9, before the `risk_core::math` change and the removal of a second collateral-state decode at `Proceed` (the two were not measured apart); it is not reproducible from a commit.

| Row | Executions | Before | Measured | Budget |
|---|---|---|---|---|
| `Liquidate` | 29 | 1,012,946 | 884,567 | <= 1,000,000 |
| `Bid (partial)` | 15 | 561,253 | 431,804 | <= 520,000 |
| `Bid (final)` | 21 | 736,045 | 606,596 | <= 720,000 |
| `SetPauseLevel` | 12 | 407,582 | 360,206 | <= 400,000 |
| `ObserveFeed` | 7 | 229,450 | 182,074 | gas cap |
| `SetCollateral` | 11 | 406,551 | 359,182 | gas cap |
| Partial bid, 1 vs 8 samples | — | 70,499 | 16,306 | <= 40,000 |

- **High price, measured.** At a price of 2,000,000 (collateral base units per coin base unit), where `p · w` is past u128 for every TWAP term of full weight, `Liquidate` costs 888,662 and a partial `Bid` 434,981: 4,095 and 3,177 above the figures at 0.5, and inside the same budgets. The world for that row raises the mock host's minimum collateral ratio to its largest value, because at that price the host's safety rule (`collateral · price < min_cr · debt`) admits no other lot that outlasts the keeper reward. `Bid (final)` is not measured there: the mock host admits no bid that reaches the target at that price. It prices through the same `bid_pricing` call as the partial bid. The headroom under the assertions is 111,338 (`Liquidate`, high price), 85,019 (partial bid, high price) and 113,404 (final bid, at 0.5); one frozen division costs about 10,300.
- **Recorded deviation (R9-10)**: spec §4 gave `SetPauseLevel` "~330,000" and "< 3 % of cap" (300,000), which contradict. The assertion is 400,000 (4 % of the 10,000,000 cap), and the measured 360,206 is 3.6 %. The row is 12 executions, 7 of them the Observe block: `ObserveFeed` alone is 182,074, and `SetCollateral`, at 11 executions, is 359,182. So 300,000 is not reachable without restructuring the message, and it is a rare admin row. Spec §4 and §3.2.7 now state the measured figure. Execution counts are hand-counted from the message sequence (`SET_PAUSE_LEVEL_EXECUTIONS = 12`), not asserted: the simulator reports cycles only. The legacy rows, re-measured, gained no execution and moved by at most 6,300 cycles.

**Status**
Accepted (Plan 9, Tasks 4, 7 and 11)

---

## ADR-071: One Confidence Rule: Every Engine Price Values the Collateral at the High Edge

**Context**
The host decides whether a position is unsafe (ADR-060). Every price the engine itself uses decides how much collateral leaves per coin: a bid's payout, the keeper reward, the D4 floor. An oracle reading carries a confidence `c`; v04 used it only to reject a reading (`max_conf_bps`).

**Options**
- (A) Price at the mid `M`.
- (B) Price at the edge of the confidence interval that pays out less, for every operation.
- (C) A different edge per operation.

**Decision**
(B) (spec §3.1.4; `v04/risk_core/src/price.rs`, `v04/engine_core/src/gate.rs`).
- `conf_bps = ceil(c · 10_000 / M)`, saturating at 10_000 (10_000 when `M = 0`); `edge(x) = floor(x · (10_000 − conf_bps) / 10_000)`. Rounding favours the protocol: the confidence is rounded up, the edge and the TWAP anchor are floored.
- Every price takes the smaller `P` (collateral per coin): `Liquidate` (keeper reward and floor) `band(edge(min(M, T)))`; a live bid `band(min(edge(M), anchor))` (ADR-072); a stale-feed bid `band(edge(T_lg))` at the ring's `last_conf_bps` (ADR-074); with the TWAP off, `band(edge(M))` for both. `band` is v0.2.4's `bid_price` clamp to `[R·lo, R·hi]`.
- The liquidation gate, in order (`liquidation_price`): the pause gate (ADR-073); an invalid feed (its own code); with the TWAP off, `band(edge(M))`; no TWAP (`TwapUnavailable`, 6070); the breaker (ADR-072); then the price. As built in Plan 10: the grace period comes after the feed and before the TWAP-off branch and the TWAP checks (`GracePeriod`, 6072, ADR-075), and a pinned reading is one more invalid feed (`PriceFeedPinned`, 6076).
- The edge is always on, the legacy preset included. With confidence 0, which the legacy producers write, it is the identity, so legacy prices are v04's as built; with a nonzero confidence the legacy preset pays out less collateral than v0.2.4 would.
- The parameter bounds and the warm-up rule (rulings R9-3, R9-5) are in ADR-072.

**Trade-offs**
- A wide (but still valid) confidence lowers every payout; `max_conf_bps` (at most 1_000) caps how far.
- "Legacy equals v04 as built" holds only at confidence 0.
- One rule needs no per-operation reasoning about which way a price should round, at the cost of a slightly smaller keeper reward and bid payout whenever confidence is nonzero.

**Evidence**
- Tests (`v04/risk_core/src/price.rs`): `edge_lowers_p_by_the_confidence`, `liq_price_is_the_smaller_of_spot_and_twap_at_the_edge`, `prices_stay_inside_the_band`, `rounding_favours_the_protocol`, `saturation_at_the_extremes`; proptests `conf_bps_is_the_exact_ceiling`, `edge_is_the_floor_and_monotone`, `liq_and_fallback_stay_in_band_and_take_the_smaller`.
- `liq_gate_order_admin_feed_twap_deviation`, `legacy_liquidation_price_is_band_edge_m` (`v04/engine_core/src/gate.rs`).
- Harness (`v04/harness/tests/twap.rs`): `keeper_reward_uses_the_smaller_of_spot_and_twap`, `bid_price_takes_the_confidence_edge` (the oracle publishes confidence P/200).

**Status**
Accepted (Plan 9, Tasks 5 and 7)

---

## ADR-072: Bids Anchored to the TWAP From Above Only; a Spot-vs-TWAP Breaker on Liquidations

**Context**
Live pricing (ADR-067) follows the market both ways. A manipulated spot that raises `P` pays a bidder more collateral, and a spot spike can set a liquidation's keeper reward and floor. Pricing bids at `min(M, T)` would make them lag the market in a fast fall of the collateral, when the TWAP sits below spot and bids get less than the market: the Black Thursday "no bids" failure.

**Options**
- (A) Bid at `min(M, T)`.
- (B) Anchor bids to the TWAP on both sides.
- (C) Anchor bids from above only, and refuse a liquidation while spot is far from the TWAP.

**Decision**
(C) (spec §3.1.4; `risk_core::price::{live_bid_price, within_deviation}`).
- **Bid anchor**: `band(min(edge(M), floor(T · (10_000 + dev) / 10_000)))`, with `dev = max_spot_twap_dev_bps`; the anchor saturates to `u128::MAX` on overflow. A manipulated spot cannot pay out more than `dev` beyond the TWAP. No floor from below, which would pay out more.
- **Warm-up and `dev = 0` (ruling R9-5)**: while the TWAP is unavailable, or with `dev = 0`, a live bid is priced `band(edge(M))`, unanchored, and is not refused. `dev = 0` also turns the breaker off.
- **Breaker**: with `dev > 0`, a liquidation is refused (`SpotTwapDeviation`, 6071) unless `|M − T| · 10_000 <= dev · T`, exact and inclusive. The code tests `|M − T| <= floor(dev · T / 10_000)`, which is the same condition for integers; `T = 0` refuses. This replaced a floor-in-bps rule that let a deviation of up to just under `dev + 1` bps through (Plan 9 Task 5 ruling); the bid anchor uses the same exact bound.
- **Parameters** (`RiskArgs`, docs/architecture/f8-parameters.md): `twap_window_ms` 0 or 60_000..=86_400_000; with the TWAP on, `twap_min_spacing_ms` 1_000..=window and `twap_min_obs` 1..=8; `max_spot_twap_dev_bps` 0 or 100..=5_000, nonzero only with the TWAP on; `stale_bid_max_age_ms` at most 86_400_000, nonzero only with the TWAP on.
- **Reachability bounds (ruling R9-3)**, checked against the type's `max_oracle_age_ms`, because a config that breaks them can never liquidate or never use D4: `twap_min_spacing_ms <= max_oracle_age_ms`; `twap_min_obs <= twap_window_ms / twap_min_spacing_ms`; with `stale_bid_max_age_ms > 0`, `stale_bid_max_age_ms > max_oracle_age_ms` and `twap_window_ms > max_oracle_age_ms + (twap_min_obs − 2) · twap_min_spacing_ms` (saturating; the reason is in ADR-074); with the TWAP off, every other field 0.
- **Order**: `RiskArgs::validate` checks the ranges first, then the R9-3 bounds, then the TWAP-off rule, and returns the first failure; every failure is `InvalidConfig` (6005) on the wire. With the TWAP off, a nonzero `max_spot_twap_dev_bps` or `stale_bid_max_age_ms` is already refused by its own range row, so the TWAP-off rule decides only `twap_min_spacing_ms` and `twap_min_obs`. Only the internal field name differs (Task 6 review); the wire code is the same.

**Trade-offs**
- The breaker also refuses a liquidation during a genuine move larger than `dev`, until the TWAP catches up; that is liveness traded for manipulation resistance, on liquidations only. Bids keep following the market.
- With the TWAP on, no liquidation is possible until the ring holds `twap_min_obs` weighted samples, after setup and again after an outage (`TwapUnavailable`).
- Manipulation profit on a bid is capped at `dev` above the TWAP, not removed.

**Evidence**
- Tests (`v04/risk_core/src/price.rs`): `bid_price_is_anchored_from_above_only`, `deviation_is_floor_bps_inclusive` (the name predates the exact rule; it checks the exact boundary, 1_200 in and 1_201 out at `T = 1_000`, `dev = 2_000`); proptests `live_bid_is_capped_at_the_floored_anchor`, `deviation_matches_the_exact_rule`.
- `bid_pricing_anchors_once_warm_and_skips_the_breaker`, `breaker_off_neither_refuses_nor_anchors` (`v04/engine_core/src/gate.rs`).
- Harness (`v04/harness/tests/twap.rs`): `a_spot_spike_is_refused_by_the_deviation_breaker`, `bid_payout_capped_by_the_twap_anchor`, `bid_during_twap_warm_up_is_not_refused`, `set_collateral_replaces_the_risk_args`.
- Bounds: `risk_args_bounds_are_inclusive`, `risk_args_inclusive_edges`, `twap_off_requires_every_field_zero`, `risk_args_reject_unreachable_twap_and_dead_d4` (`v04/risk_core/src/args.rs`); `validate_risk_refuses_as_invalid_config` (`v04/engine_core/src/ext.rs`); `set_collateral_rejects_out_of_bound_risk_args`, `set_collateral_writes_the_risk_args` (`v04/harness/tests/risk_args.rs`).

**Status**
Accepted (Plan 9, Tasks 5, 6 and 7)

---

## ADR-073: Pause Levels 0-3 per Type, One Rule Table, and `SetPauseLevel`

**Context**
R5 asks that non-liquidation operations continue while a type is paused. v04 had one admin flag, `admin_paused`, which refuses `Liquidate` and `Bid` with `Paused` (6020), and a stale feed that refuses both. No test showed bids or settles continuing under a pause.

**Options**
- (A) Keep the single flag.
- (B) Stepped levels per type, with one rule table that both the handlers and the tests use.
- (C) A flag per operation.

**Decision**
(B) (spec §3.2.1-§3.2.2; `v04/risk_core/src/pause.rs`, `v04/engine_core/src/gate.rs`).
- **Levels**: 0 normal; 1 no new liquidations of this type; 2 level 1 and no new system auctions (`StartSurplus`, `StartDebt`); 3 level 2 and no bids on this type's auctions and no system takes. No level moves collateral or cancels an auction, and every level is reversible.
- **Data**: `CollateralExt.pause_level` and `ConfigExt.system_level`, both written by the same `SetPauseLevel`. With one type per config (R-F3) the system level equals that type's level.
- **`admin_paused`** stays and means level 3 for that type's collateral operations only, with its v0.2.4 code `Paused` (6020). It does not raise `system_level`, so system auctions continue. The effective level is `max(pause_level, 3 if admin_paused)`. Only an effective level 3 or an invalid feed stops the discount clock; levels 1 and 2 leave live auctions' discount running.
- **One rule table** (rulings R9-7, R9-8): `pause::allowed(op, level, feed) -> Result<Gate, RiskError>`, one `match` without a wildcard arm over the 17 operations of Plan 9 (`Liquidate`, `Bid`, `StartSurplus`, `StartDebt`, `TakeSurplus`, `TakeDebt`, `SettleEmpty`, `ClaimLeftover`, `SettleDebt`, `CheckSolvency`, `CloseSurplus`, `CloseDebt`, `ObserveFeed`, `SetCollateral`, `SetEngineParams`, `SetSlack`, `SetPauseLevel`; `Init` has no level yet). `Gate::FeedRefusal` (a liquidation on a stale feed) and `Gate::Fallback` (a bid on a stale feed, D4) tell `engine_core::gate` what to do, because `risk_core` cannot name `EngineError`: the gate applies the feed's own code and `Paused`. As built in Plan 10 (ruling R10-11): the feed argument is `FeedCase { Live, Stale, Grace }`, where `Grace` is a valid feed inside the grace period; `Liquidate` at level 0 in `Grace` is `GracePeriod` (6072), at levels 1-3 still `LiquidationsPaused`, and every other operation runs as with a live feed (ADR-075).
- **Where it runs**: `collateral_gate` at the collateral actor's `Proceed` for `Liquidate` and `Bid`; `system_gate` at the config root for `StartSurplus`, `StartDebt`, `SettleDebt`, `CheckSolvency` and the surplus and debt takes and closes. The other operations always run and do not call it.
- **`SetPauseLevel` (47)** (ruling R9-9): root at the admin's proxy, seeded `Probe { Config }`. The config checks the admin (`NotAdmin`), `level <= 3` (`InvalidConfig`) and that `collateral_def` is its recorded type (`WrongAccount("collateral_def")`), writes `system_level`, then sends a seeded `Probe { Collateral }`, `PauseLevelUpdate { level }` (48) and `Observe { now_ms }`, so the pause clock records the change, as `SetCollateral` does. The collateral actor accepts `PauseLevelUpdate` only from its own config. Raising and lowering are both instant until delayed loosening (E8, Plan 12).
- **Refusal order**: the pause gate comes first. At the collateral actor, `admin_paused` (`Paused`) is checked before the level table, and both before any feed code; a liquidation then checks the feed, the TWAP and the breaker (ADR-071). At the config the gate runs after the config and clock-claim checks but before `TokenNotConfigured`, so at level 3 a take on an engine with no protocol token reports `BidsPaused` (6075). A stored level above 3 is `InvalidConfig`.

**Trade-offs**
- **A level change needs a readable oracle and host.** `SetPauseLevel` ends with the Observe block, so if the oracle or host state cannot be decoded, the change reverts with `OracleMismatch` or `HostMismatch`: the emergency brake depends on their availability, as `SetCollateral` does. Known limit, recorded for E8 (Plan 12) to decide whether raising the level should skip the Observe.
- A type at level 2 holds the engine's recovery path, because system auctions are engine-wide.
- `SetPauseLevel` costs 12 executions, 360,206 cycles (3.6 % of the cap), above spec §4's estimate; the budget is a recorded deviation (R9-10, ADR-070).
- The harness matrix runs a stale feed at level 0 only; levels 1-3 with a stale feed are covered by the pure rule table. In particular, the always-run operations at level 3 with a stale feed are not simulated yet.
- **`SetPauseLevel` needs a recorded collateral type** (Plan 9 final review). The config refuses with `WrongAccount("collateral_def")` unless `collateral_def` is its recorded type (guest `pause.rs:50-52`). So neither the type level nor the system level can be raised before the first `SetCollateral`. The impact is low: without a type there are no liquidations or bids to stop.

**Evidence**
- Tests (`v04/risk_core/src/pause.rs`): `pause_table_is_exhaustive` (all 17 × 4 × 3 cells against a literal table since Plan 10's Grace column; 17 × 4 × 2 in Plan 9), `risk_reducing_ops_allowed_everywhere`, `level_round_trips_through_u8`. `admin_pause_maps_level_3_refusals_to_paused`, `system_gate_reads_the_system_level` (`v04/engine_core/src/gate.rs`); `effective_level_is_3_under_admin_pause` (`ext.rs`); `set_pause_level_round_trips_at_index_47`, `pause_level_update_round_trips_at_index_48` (`msg_tests.rs`).
- Harness (`v04/harness/tests/pause_levels.rs`): `admin_paused_keeps_the_v024_code`, `admin_paused_does_not_stop_system_auctions`, `level_2_blocks_starts_not_takes_or_closes`, `level_3_refuses_system_takes_and_bids`, `lowering_the_level_resumes_liquidation`, `set_pause_level_only_through_the_admin_proxy`, `level_change_records_the_pause_clock`, `pause_level_update_rejected_from_non_config_sender`, `set_pause_level_rejects_level_above_3`.
- Matrix (`v04/harness/tests/pause_matrix.rs`): `every_operation_at_every_pause_level` (17 operations × levels 0-3, legacy preset, 68 cases), `every_operation_with_a_stale_feed` (17 operations at level 0, D4 on and off, 34 cases). In these two tests a case that should run is simulated; a refusal is sent, and the test checks its wire code, that no actor state or holding changed (`World::snapshot_all`) and that the invariants hold. The end-to-end evidence that risk-reducing operations run at level 3 is the level-3 row of `every_operation_at_every_pause_level` (legacy preset, live feed only). `risk_reducing_operations_run_at_level_3` and `stale_expectations_match_the_spec` check only the expectation table (`levels::expected`) and simulate nothing.
- SDK: `set_pause_level_plan_declares_every_touched_actor` (`v04/sdk/tests/tier2_plans.rs`). The `tier2` stage of `v04/scripts/e2e.sh` sets levels 1 and 3 on a standalone sequencer; it has run locally and passed (last on 2026-11-13), and hosted `v04-e2e` run 43392160297 on `06fedda` (2026-11-13) ran it green.

**Status**
Accepted (Plan 9, Tasks 8 and 10)

---

## ADR-074: D4 as Built: Stale-Feed Bids at the Last-Good TWAP, Held at a Floor

**Context**
ADR-067 decided D4: while a type's feed is stale or invalid, bids continue at the last good TWAP, only while it is young enough, and never below the auction's floor. It left the floor's definition and the age parameter to the Tier 2 design.

**Options**
- Floor: (A) none, the age bound only; (B) a floor fixed per auction at `Seized` from its own opening price and schedule; (C) refuse a bid below the floor.
- Discount during the outage: (A) keep running; (B) frozen.

**Decision**
Floor (B), clamped rather than refused; discount (B) (spec §3.2.3-§3.2.4; `v04/risk_core/src/stale.rs`, `v04/engine_core/src/gate.rs`, `bid.rs`, `liquidation.rs`).
- **Conditions**: a bid whose reading fails `validate_feed_ext` proceeds only if (1) the pause gate lets it through (effective level <= 2; at level 3 it is `BidsPaused` or, under `admin_paused`, `Paused`, first); (2) D4 is on, `stale_bid_max_age_ms > 0` and `twap_window_ms > 0` (`RiskArgs::d4_on`); (3) the TWAP is available with `twap_min_obs` samples, else `TwapUnavailable` (6070); (4) `now − newest.ts <= stale_bid_max_age_ms`, else `LastGoodTwapTooOld` (6077). With D4 off it fails with the feed's own code, as before.
- **Price**: `P_fb = band(edge(T_lg))` at the ring's `last_conf_bps`, with the redemption price read in the same observation.
- **Floor**: at `Seized` the auction stores `stale_cap_ray = floor(P_liq · RAY / (RAY − d_max_eff))`, with `P_liq` the liquidation price and `d_max_eff` the last point of the auction's snapshotted schedule (since Plan 11 the E4 health cap can lower it, ADR-077: the floor then uses the capped last point). A fallback bid pays at `P_used = min(P_fb, floor(stale_cap_ray · (RAY − d) / RAY))`. So during a stale feed the auction never sells collateral for less coin per unit than `(1 − d_max_eff) / P_liq`, the worst price its own schedule reaches at its opening price. The bid is clamped, not refused; `min_collateral_out` protects the bidder. Live bids ignore the floor (ADR-067).
- **Frozen discount**: the collateral actor sends `BidCtx { fallback: true, paused_since_ms, .. }` with the open pause of the invalid feed, and `bid::quote` builds its `PauseClock` from it, so the discount stops at the outage's onset. Live bids pass `None`, so their result is unchanged.
- **Only while D4 is on**: the cap is computed only when `d4_on()`; otherwise it is 0, the legacy value, so legacy auctions are unchanged (Plan 9 pre-flight ruling). A fallback bid on an auction opened while D4 was off finds a cap of 0, and `engine_core::bid` refuses it explicitly with `PriceFeedStale` (6021), rather than relying on `auction_core`'s zero-price guard, which documents itself as unreachable (Task 9 review).
- **Reachability (ruling R9-3)**: with D4 on, `stale_bid_max_age_ms > max_oracle_age_ms` and `twap_window_ms > max_oracle_age_ms + (twap_min_obs − 2) · twap_min_spacing_ms`. On a stale feed the TWAP anchor freezes at `newest.ts + max_oracle_age_ms` and the `k`-th newest sample is at most `newest.ts − (k − 1) · spacing`, so a shorter window can never hold `twap_min_obs` samples and condition 3 would always fail. For the same reason the e2e `tier2` stage uses a 300 s window, not spec §5's first 60 s (a recorded spec deviation, R9-13).

**Trade-offs**
- Bids are priced on data up to `stale_bid_max_age_ms` old; the age bound and the floor limit that.
- Condition 4 compares against the bid's claimed time `now`, while the feed-age check uses `now + slack_ms`. A bidder can therefore stretch the window by up to `slack_ms` (1 s to 300 s, set by `SetSlack`) by understating the claim. Accepted (Task 9 review): it matches the spec's wording, and the floor bounds what it can pay out.
- In a real crash below the floor, the auction sells at the floor, above market, so it may not fill until the feed returns.
- `BidCtx` does not carry the exact feed fault, so the floorless refusal is `PriceFeedStale` whatever made the feed invalid.
- A frozen discount means an outage never hands a larger discount, and also never a more attractive one to clear a lot.

**Evidence**
- Tests (`v04/harness/tests/stale_bids.rs`): `stale_feed_bid_uses_the_last_good_twap`, `stale_feed_bid_refused_past_max_age`, `stale_feed_bid_refused_without_min_obs`, `stale_feed_bid_refused_on_an_auction_opened_without_d4`, `stale_feed_bid_held_at_the_floor`, `discount_stays_frozen_across_fallback_bids`, `fallback_final_bid_settles_and_releases`; `every_operation_with_a_stale_feed` (`pause_matrix.rs`).
- Unit: `floor_uses_the_capped_max_discount`, `fallback_price_clamped_to_the_floor`, `fallback_twap_follows_the_d4_conditions` (`v04/risk_core/src/stale.rs`); `d4_on_needs_both_windows` (`args.rs`); `stale_bid_prices_at_the_last_good_twap`, `stale_bid_refused_past_the_max_age`, `stale_bid_with_d4_off_is_the_feed_code`, `stale_bid_level_3_and_admin_refuse_first` (`v04/engine_core/src/gate.rs`); `fallback_quote_freezes_the_discount`, `fallback_quote_is_held_at_the_floor_and_live_ignores_it`, `floorless_fallback_quote_is_refused_as_stale` (`bid.rs`); `quote_seized_sets_the_stale_cap_only_with_d4` (`liquidation.rs`).
- Kani `fallback_price_never_breaches_the_floor` (the price inequality only, not the lot-binding path of `quote_bid`): Kani harnesses written, not run (no Kani in WSL), as ADR-015.
- e2e: the `tier2` stage of `v04/scripts/e2e.sh` (time-compressed recommended preset) settles an auction with a final bid on a stale feed on a standalone LEZ v0.4.0-rc1 sequencer; it passed locally with a 10,000 ms spacing and again on 2026-11-13 with the 40,000 ms spacing that the ring bound of ADR-070 needs, and hosted `v04-e2e` run 43392160297 on `06fedda` (2026-11-13) ran it green. The stage exercises the flow, not TWAP manipulation resistance.
- Cost: within the `Bid` rows of ADR-070.

**Status**
Accepted (Plan 9, Task 9 and its fix round). Builds ADR-067's stale-feed rule on v04.

---

## ADR-075: Pinned Readings Are Invalid; a Grace Period After a Feed or Chain Gap Refuses `Liquidate` Only

**Context**
Two oracle failures pass every v0.2.4 feed check. A feed that hits its own answer bound keeps reporting the bound while the market moves past it (LUNA, May 2022: Chainlink's `minAnswer`), so a fresh, confident, in-window reading can be wrong. And when a feed or the chain comes back after an outage, the first fresh price can make positions unsafe that their owners had no chance to top up, so keepers liquidate them at once (Aave's PriceOracleSentinel answers this on L2s; the Ajna lesson in spec §3.3). Spec §3.3 (E3) asks for both, per type, with legacy values that change nothing.

**Options**
- Pinned: (A) leave it to the oracle; (B) per-type raw bounds `feed_min_raw`, `feed_max_raw`, a reading at or beyond either invalid; (C) a fixed tolerance around the sanity window.
- Grace: (A) none; (B) refuse `Liquidate` for `grace_ms` after a gap of at least `grace_min_gap_ms`, bids and settles running; (C) refuse every operation during the grace.
- Where grace sits: (A) a separate check in the liquidation path; (B) a feed case in the pause table, so the matrix covers it.

**Decision**
Pinned (B), grace (B), placed (B) (spec §3.3; Plan 10 rulings R10-9 to R10-12; `v04/risk_core/src/feed.rs`, `grace.rs`, `pause.rs`; `v04/engine_core/src/feed.rs`, `gate.rs`, `ext.rs`).
- **Pinned (R10-9).** `RiskArgs.feed_min_raw` and `feed_max_raw` are in raw oracle units; 0 and `u128::MAX` mean off. A reading with `feed_min_raw > 0 && price_raw <= feed_min_raw` or `feed_max_raw < u128::MAX && price_raw >= feed_max_raw` is `FeedFault::Pinned`. `validate_feed_ext` checks, in order: age, pinned, the scale conversion (a raw price that does not convert is `OutOfRange`), zero price, confidence, sanity window, so a pinned reading that is also stale is `Stale` (v0.2.4's order kept), and under the legacy bounds nothing changes. The frozen `PauseReason` has no `Pinned` variant, so `FeedFault::pause_reason` returns `Option<PauseReason>`, `None` for `Pinned`; `Observed.feed` is `Result<u128, FeedFault>`, and `engine_core::feed::require_live` returns `Result<u128, Refusal>`: `Pinned` is `RiskError::PriceFeedPinned` (6076), every other fault keeps its `EngineError`. A pinned reading pauses the type through the same path as any invalid feed (`feed_valid: false`), is not recorded in the TWAP ring, and gives a bid `Gate::Fallback` (D4, ADR-074; with D4 off the bid is refused with 6076).
- **Grace state (R10-10).** `CollateralState.last_seen_oracle_ts` advances on invalid readings too, so `CollateralExt` gains, appended in this order, `last_good_ts_ms: Option<u64>` (the reading timestamp, clamped to `now`, of the newest valid observation), `feed_invalid_since_ms: Option<u64>` and `grace_until_ms: u64`. `grace::observed` runs on every observation (`feed::record`). An invalid one sets `feed_invalid_since_ms` once, to `min(last_good_ts_ms + max_oracle_age_ms, now)` (`now` when there is no good reading yet). A valid one measures the gap, `now − feed_invalid_since_ms` for an observed outage, else `reading_ts − (last_good_ts_ms + max_oracle_age_ms)` (saturating) for one nobody observed; if `grace_ms > 0` and the gap is at least `grace_min_gap_ms` (and nonzero), `grace_until_ms = max(grace_until_ms, now + grace_ms)`; then it clears the onset and advances `last_good_ts_ms`. The oracle publishes by transaction, so a halted sequencer is a publish gap: one rule covers feed and chain outages.
- **Grace is a feed case (R10-11).** It matters only while the feed is valid (an invalid feed already refuses `Liquidate`), so `pause::FeedCase` gains `Grace` = "valid feed, inside the grace period", and `pause::allowed` keeps its signature. `gate::feed_case` returns `Stale` for an invalid feed, else `Grace` while `now_ms < grace_until_ms`, else `Live`. The `Liquidate` gate order is level (6073; `admin_paused` is `Paused`, 6020), then the feed (its own code), then grace (`GracePeriod`, 6072), then the TWAP checks (6070, 6071). Only `Liquidate` is refused; bids, settles, claims and system operations run.
- **Timing (R10-12).** Grace reads the state after the transaction's own observation: the observation that ends an outage opens the grace, and the `Liquidate` carrying that observation is refused. Grace ends at `now_ms == grace_until_ms` (refused while `now_ms < grace_until_ms`). `SetCollateral` keeps the three grace fields, as it keeps the ring (R9-6).
- **Parameters.** `grace_ms` and `grace_min_gap_ms` in `RiskArgs`, each `<= GRACE_MAX_MS` (86_400_000), and `grace_ms > 0` needs `grace_min_gap_ms > 0` (otherwise every reading would open a grace). Legacy: grace off and pins off. Recommended: `grace_ms` 1_800_000 (30 min) after a gap of 600_000 (10 min); the pins stay off because the bounds are the oracle's, and the SDK's `recommended_risk(OracleBounds)` makes the caller state them (R10-8, ADR-082).

**Trade-offs**
- **A `Liquidate` that ends an outage persists nothing.** Its refusal reverts the transaction, so the grace it would open is not stored. A keeper that only sends `Liquidate` is refused on every attempt until a transaction that does not revert (`ObserveFeed`, or a bid) stores the observation, and the grace then runs from that observation, not from the first attempt (test `a_liquidate_that_ends_the_outage_is_refused`: the refused transaction leaves `grace_until_ms == 0` and the onset unchanged). It never gives a wrong price; the latency it costs is bounded only under the keeper rule of the next item.
- **Waiting out a grace unobserved re-opens it (final review, I1).** The observation that ends an outage, at `t0`, sets `last_good_ts_ms` to `t0` and the grace runs to `t0 + grace_ms`. If nobody observes during the grace, the first valid observation at `t0 + grace_ms` sees an unobserved gap of `grace_ms − max_oracle_age_ms`, so whenever `grace_ms >= max_oracle_age_ms + grace_min_gap_ms` it opens a new grace, and a `Liquidate` carrying it is refused with 6072 and stores nothing. A keeper whose loop is "`ObserveFeed`, wait for `grace_until_ms`, `Liquidate`" therefore never liquidates. The recommended grace (30 min after a 10 min gap) meets the condition on the harness Tier 2 max age of 600_000 ms (30 min >= 10 + 10 min). **Keeper rule:** send `ObserveFeed` when the feed returns, and keep observing, during the grace too, at intervals shorter than `max_oracle_age_ms + grace_min_gap_ms`. With the TWAP on, keepers already observe every `twap_min_spacing_ms` (otherwise `Liquidate` is `TwapUnavailable`), which satisfies the rule when that spacing is the shorter; with the TWAP off, which validation allows (`grace_and_pins_work_with_the_twap_off`), nothing else forces it. So liquidation latency after an outage is bounded by about `grace_ms` only under that observation interval; otherwise `Liquidate` stays refused until someone sends `ObserveFeed`, which is permissionless, so anyone can end it. It is not a price-safety issue. Tests: `a_second_outage_only_extends` (`v04/risk_core/src/grace.rs`: the re-opened `grace_until_ms` is exactly 4_800_000), `record_starts_grace_after_an_unobserved_gap` (`v04/engine_core/src/feed.rs`: the reading timestamp and `max_oracle_age_ms` reach the rule, with the 1 ms boundary), `waiting_out_a_grace_unobserved_reopens_it` (`v04/harness/tests/grace.rs`: refused at `grace_until_ms` after an unobserved wait, nothing stored, then observed every 300_000 ms through the re-opened grace and liquidated at its end). Open option for the owner: a deployment could refuse `grace_ms >= max_oracle_age_ms + grace_min_gap_ms` with the TWAP off in `RiskArgs::validate`; Plan 10 does not.
- **Turning grace off does not end a running grace; claimed time moves it by up to `slack_ms`.** `in_grace` reads only `grace_until_ms` (`gate::feed_case`), and `SetCollateral` keeps the grace state (R10-12), so a `SetCollateral` with `grace_ms: 0` leaves `Liquidate` refused until the old `grace_until_ms`, at most `GRACE_MAX_MS` (24 h) after the observation that opened it. The rule runs on the caller's claimed `now_ms`, which may be up to `slack_ms` earlier than the clock, so a claim can shift an observed gap or the end of a grace by up to `slack_ms` (shorten the gap, or end a grace early): the same bounded backdating ADR-058 accepts for the pause clock and discounts.
- **Spurious grace is accepted, as the spec does.** A type whose first observation is invalid, or any gap of at least `grace_min_gap_ms` that nobody observed, opens a grace on the next valid observation, including right after deployment. The engine sees only the latest publication, so a gap the oracle filled but nobody observed looks like an outage. The cost is liquidation latency, never a wrong price: the over-pause that policy (b) already accepts (ADR-032); a keeper that follows the keeper rule above avoids it. A first valid observation with no earlier reading opens no grace (`first_observation_starts_no_grace`).
- **Test fixtures run with grace off, a ruling of Task 7.** The existing Tier 2 harness fixtures jump time without observing (and their setup observes an out-of-window price at t = 0), so under the full recommended preset they open a grace and their setup `Liquidate` is refused with 6072. They now run with grace off through `harness::tier2::recommended_no_grace()` (the recommended preset with `grace_ms` and `grace_min_gap_ms` 0); their assertions are unchanged. So the TWAP, D4, ring-fill cycles and stale-feed matrix tests no longer exercise the complete recommended preset. Grace-on behaviour is covered by `v04/harness/tests/grace.rs` (11 tests) on gap-free worlds that observe every 300_000 ms, by the Grace column of the pause matrix (`every_operation_during_grace`, 17 cases) and by the cycles row below.
- Grace delays liquidations by up to `grace_ms` after each real outage, while bids on live auctions continue; a short outage below `grace_min_gap_ms` opens none (`a_short_outage_starts_no_grace`).
- The pin bounds are only as good as the oracle's declared bounds; the SDK does not validate a `Declared` pair (`SetCollateral` refuses `min_raw >= max_raw`).

**Evidence**
- Unit (`v04/risk_core`): `observed_outage_starts_grace`, `grace_needs_a_gap_of_at_least_min`, `unobserved_gap_starts_grace`, `first_observation_starts_no_grace`, `grace_off_never_starts`, `a_second_outage_only_extends` (exact re-opened value), `grace_expires_at_its_end`, `invalid_onset_is_clamped_to_now` and the proptest `grace_until_is_monotone_and_bounded` (`grace.rs`); `pinned_low_and_high_readings_are_invalid`, `pinned_is_checked_after_stale_and_before_zero`, `unset_pin_bounds_pin_nothing`, `legacy_policy_pins_nothing` (`feed.rs`); `pin_bounds_must_be_ordered`, `grace_bounds_are_inclusive`, `grace_needs_a_nonzero_min_gap`, `grace_and_pins_work_with_the_twap_off` (`args.rs`); `pause_table_is_exhaustive` with the Grace column (`pause.rs`); `risk_error_codes_are_70_and_up` (`error.rs`).
- Unit (`v04/engine_core`): `pinned_reading_pauses_refuses_with_its_own_code_and_is_not_recorded`, `record_tracks_the_grace_state`, `record_starts_grace_after_an_unobserved_gap` (`feed.rs`); `liq_gate_order_level_feed_grace_twap`, `pinned_feed_refuses_liquidation_and_gives_a_bid_the_fallback` (`gate.rs`).
- Harness (`v04/harness/tests/grace.rs`): `pinned_low_and_high_readings_pause_the_type`, `pinned_reading_is_not_recorded`, `a_bid_on_a_pinned_feed_uses_d4_or_the_pinned_code`, `grace_blocks_liquidate_not_bid`, `grace_refusal_moves_nothing`, `grace_expires_at_its_end`, `a_short_outage_starts_no_grace`, `a_liquidate_that_ends_the_outage_is_refused`, `turning_grace_on_does_not_start_one`, `set_collateral_keeps_the_grace_state`, `waiting_out_a_grace_unobserved_reopens_it`. Matrix: `every_operation_during_grace` (`pause_matrix.rs`, 17 operations at level 0 in a grace, recommended preset; every refusal moves no state and no holding).
- Cycles (`v04/CYCLES.md`, Plan 10 re-measure, 2026-11-16): `Liquidate` with grace configured but not active 909,517 cycles; Tier 2 `Liquidate` 909,608 (884,567 before Plan 10); `Liquidate` at a price of 2,000,000 913,706; all under the 1,000,000 budget.
- e2e: the `tier2` stage of `v04/scripts/e2e.sh` (grace 30 s after a 30 s gap, a third position P3) adds a step `grace_refused`: `SetPauseLevel 0`, publish, `ObserveFeed`, then a simulated `Liquidate` of P3 refused with 6072. The warm-up step now publishes, observes and waits out any grace before it simulates, so it still shows 6070. It passed on a local run (2026-11-16); it has not run on a hosted runner. The grace step has about one block (15 s) of margin, because the 30 s grace is two blocks long.
- Kani: no new harness. Plan 10 changed one line of `validate_feed_ext_equals_validate_feed_legacy` (`v04/risk_core/src/kani_proofs.rs`, the `Option` return of `pause_reason`); Kani harnesses are written, not run (ADR-015).

**Status**
Accepted (Plan 10, Tasks 4-8)

---

## ADR-076: v04-Only Refusal Codes 6070+ in `risk_core::RiskError`, Wrapped With `EngineError`

**Context**
Tier 2 needs new refusals (no TWAP, spot far from the TWAP, the pause levels, an old last-good TWAP). `EngineError` lives in a frozen crate and cannot gain variants (ADR-069).

**Options**
- (A) Reuse existing codes (`InvalidConfig`, `Paused`), losing the reason.
- (B) A v04 enum with codes above the shared enum's highest non-`Math` code (61) and below `Math` (99), printed in the same format.

**Decision**
(B) (spec §3.10).
- `risk_core::RiskError`: Plan 9 defines `TwapUnavailable` (70), `SpotTwapDeviation` (71), `LiquidationsPaused` (73), `SystemAuctionsPaused` (74), `BidsPaused` (75) and `LastGoodTwapTooOld` (77); wire code = 6000 + code. Plan 10 adds `GracePeriod` (72) and `PriceFeedPinned` (76) (ADR-075); 78-80 are kept for Plan 12 (spec §3.10) and are not in the enum yet.
- `engine_core::check::Refusal { Engine(EngineError), Risk(RiskError) }`, with `From` for both. `fail` and `fail_text` take `impl Into<Refusal>` and print `Program error [6000+code]: Program error {code}: {Name}`, so every existing call site compiles and prints as before.
- An out-of-range parameter is still `InvalidConfig` (6005); feed faults keep 6021-6023; `admin_paused` keeps `Paused` (6020).
- The catalogue `docs/architecture/refusal-codes.md` is generated by `scripts/gen-refusal-codes.py`, which also parses `v04/risk_core/src/error.rs` and marks those rows "(0.4 only)". The generator change came after every new code had a proving test (ruling R9-11), because `--check` fails on a code without one.

**Trade-offs**
- Two enums carry the refusal codes; a reader of a wire code must know that 6070 and up are v04's.
- The v0.2.4 SDK and CLI do not know these codes; only the 0.4 engine raises them.

**Evidence**
- Tests: `risk_error_codes_are_70_and_up` (`v04/risk_core/src/error.rs`); `fail_text_formats_risk_errors`, `fail_panics_with_a_risk_error` (`v04/engine_core/src/check.rs`); generator `test_risk_error_rows_are_marked_0_4_only`, `test_risk_error_proved_by_variant_path`, `test_risk_error_without_test_fails_check` (`scripts/tests/test_gen_refusal_codes.py`).
- Catalogue: `docs/architecture/refusal-codes.md` rows 6070 to 6077, each with its proving tests (6072 and 6076 since Plan 10).

**Status**
Accepted (Plan 9, Tasks 2 and 13)

---

## ADR-082: F8 for Tier 2: No Defaults On Chain; `legacy` and `recommended` Presets Off Chain

**Context**
F8 requires that parameters are set at instance initialisation, with no hardcoded production values. Plan 9 adds five per-type parameters (`RiskArgs`), and the existing tests and e2e stages must keep passing unchanged.

**Options**
- (A) Defaults in on-chain code, overridable by the admin.
- (B) Every value arrives in a message and is checked against a bound; named presets live off chain.

**Decision**
(B) (spec §3.0; Plan 9 ruling R9-1).
- The engine holds no `RiskArgs` defaults: `SetCollateral` carries them, the config validates them (`RiskArgs::validate`, bounds in ADR-072), and `Configure` relays them.
- **Presets**: `RiskArgs::legacy()` (TWAP, breaker and D4 off: v04 as built, at confidence 0, ADR-071) and `RiskArgs::recommended()` (30 min window, 5 min spacing, 3 samples, ±20 % band, 1 h stale window) are inherent methods in `risk_core::presets`, behind the cargo feature `presets`. An inherent method must live in the type's crate, and the guest must decode the type. `sdk` and `harness` enable the feature, as does `engine_core`'s dev-dependency for its unit tests; `engine_core`'s normal dependency and the guest do not. The SDK re-exports `RiskArgs`. In Plan 9 `recommended()` takes no argument.
- The harness `World` uses the legacy preset by default, so every existing test runs unchanged. Tier 2 tests use `World::new_tier2(risk)` with `tier2_collateral_args()` (the test defaults with `max_oracle_age_ms` 600_000 and `band_hi_bps` 15_000, harness only, ruling R9-14): `recommended()` validates only for a feed max age in 300_000..=1_499_999.
- **Not closed by Plan 9**: the five F8 gaps of `docs/architecture/f8-parameters.md` (reference-oracle confidence limit, reference-oracle clamp, debt relist delay, feed sanity window, reference-oracle scale) and `EngineExtArgs` arrive with E9 in Plan 10.
- **Built in Plan 10 (E9, rulings R10-1 to R10-8)**:
  - R10-1: `EngineExtArgs` in `risk_core` (`engine_ext.rs`), fields `ref_conf_bps: u16, ref_clamp_bps: u16, debt_relist_delay_ms: u64, ref_sanity_lo_bps: u32, ref_sanity_hi_bps: u32, ref_scale: u8`; `legacy()` and `recommended()` both return `1_000, 2_000, 600_000, 5_000, 20_000, 0`, the values the constants had (E9 is about who chooses).
  - R10-2: bounds `ref_conf_bps <= 1_000`, `ref_clamp_bps <= 5_000`, `debt_relist_delay_ms` in `60_000..=604_800_000`, `1_000 <= ref_sanity_lo_bps <= 10_000 <= ref_sanity_hi_bps <= 100_000`, `ref_scale` 0 or 1; out of bound is `InvalidConfig`. The 60_000 floor is below `MIN_SYSTEM_TTL_MS`: ADR-039's reason is anti-spam and the admin now owns the choice. `REF_CONF_MAX_BPS` and `RELIST_DELAY_MAX_MS` are defined in `risk_core`, and a test asserts they equal `MAX_CONF_BPS` and `MAX_SYSTEM_TTL_MS`.
  - R10-3: `SetEngineParams` has no `now_ms` (it belongs to E8, Plan 12).
  - R10-4: `ConfigExt { system_level: u8, engine: EngineExtArgs }` with `ConfigExt::new(engine)` and no `Default`, because a zeroed `EngineExtArgs` is not a valid configuration.
  - R10-5: a `SetEngineParams` that changes `ext.ref_scale` is a locked-field change (`AssertSystemIdle`, `ProtocolTokenLocked` while a system auction is live); the other five fields are not. The SDK mirrors it in `plan_set_engine_params`.
  - R10-6: `SystemCtx` gains `ext: EngineExtArgs` as its last field, copied by `from_config`; `ref_price` and `debt_precheck` read it.
  - R10-7: `RiskArgs` grows by `sanity_lo_bps, sanity_hi_bps, feed_min_raw, feed_max_raw, grace_ms, grace_min_gap_ms`, and `validate` takes `(max_oracle_age_ms, band_lo_bps, band_hi_bps)`; the per-type sanity window must contain the type's band. Legacy `5_000, 20_000, 0, u128::MAX, 0, 0`; recommended the same with grace `1_800_000` / `600_000`.
  - R10-8: `recommended()` stays argument-free with the pin bounds off; the SDK adds `OracleBounds { Undeclared, Declared { min_raw, max_raw } }` and `recommended_risk(bounds)`. `RiskArgs::recommended()` stays public, so the type makes a caller of `recommended_risk` state the bounds but does not stop a caller who uses `recommended()` directly.
  - Wire and state: `Init` (0) and `SetEngineParams` (20) gain `ext: Box<EngineExtArgs>` at their end; no new variant. Local 0.4 state does not decode after Plan 10; recreate it; tags unchanged.
  - Plan 11 (R11-5): `RiskArgs` grows by `health_slope_bps, health_floor_bps, max_liquidation_debt` (ADR-077, ADR-078); `validate` takes `(max_oracle_age_ms, band_lo_bps, band_hi_bps, debt_floor)`. Legacy `0, 0, 0`; recommended `10_000, 500, 0`, the chunk size filled by the SDK's `recommended_risk_for` (R11-7). Local 0.4 state does not decode after Plan 11; recreate it; tags unchanged.

**Trade-offs**
- Every `SetCollateral` must carry every `RiskArgs` value (five in Plan 9, fourteen since Plan 11); the SDK presets make that one call.
- The recommended values are a proposal, not tested against a production oracle's cadence.
- A host build that compiles `sdk` or `harness` unifies the feature into `engine_core`'s `risk_core`; the guest's separate build never enables it.

**Evidence**
- Tests: `legacy_and_recommended_presets_validate`, `risk_args_reject_unreachable_twap_and_dead_d4` (`v04/risk_core/src/args.rs`, under `--features presets`); `set_collateral_writes_the_risk_args`, `set_collateral_rejects_out_of_bound_risk_args` (`v04/harness/tests/risk_args.rs`); `set_collateral_with_plan_declares_every_touched_actor` (`v04/sdk/tests/tier2_plans.rs`).
- Plan 10 tests: `engine_ext_presets_validate`, `engine_ext_bounds_are_inclusive`, `engine_ext_refuses_the_first_bad_field` (`v04/risk_core/src/engine_ext.rs`, under `--features presets`); `ref_clamp_is_a_parameter`, `ref_conf_limit_is_a_parameter`, `q64_reference_oracle_reads`, `ref_sanity_window_is_a_parameter`, `debt_relist_delay_is_a_parameter`, `legacy_preset_equals_the_v024_constants` (`v04/engine_core/src/system_ref_tests.rs`); `sanity_window_is_a_parameter` (`v04/engine_core/src/feed.rs`); `init_writes_the_engine_ext`, `init_rejects_an_out_of_bound_engine_ext`, `set_engine_params_replaces_the_engine_ext`, `set_engine_params_rejects_an_out_of_bound_engine_ext`, `changing_ref_scale_needs_an_idle_system`, `set_pause_level_keeps_the_engine_ext` (`v04/harness/tests/engine_ext.rs`); `relist_delay_follows_the_engine_ext` (`v04/harness/tests/debt.rs`); `recommended_risk_takes_the_oracles_bounds`, `init_and_set_engine_params_plans_declare_every_touched_actor` (`v04/sdk/tests/tier2_plans.rs`). The script check: `scripts/check-requirements.py` fails if `f8-parameters.md` has a table row of kind "production default — Tier 2" (`test_f8_gap_rows_fail_the_check`).
- Docs: the `RiskArgs` and `EngineExtArgs` sections and the "F8 gaps" section of `docs/architecture/f8-parameters.md`.

**Status**
Built (Plan 9: `RiskArgs` and the presets; Plan 10: `EngineExtArgs`, the per-type sanity window and pin bounds, the SDK's `OracleBounds`). Plan 11: three more `RiskArgs` fields (`health_slope_bps`, `health_floor_bps`, `max_liquidation_debt`; ADR-077, ADR-078) and `recommended_risk_for`. No F8 gap is left on v04; the frozen v0.2.4 engine keeps its five fixed values (ADR-069).

---

## ADR-077: The Health-Aware Discount Cap Is Computed Once at `Seized` and Written Into the Auction's Schedule

**Context**
A schedule that starts at 2 % and rises to its maximum sells collateral at the same discount to every owner, however far under water. Spec §3.4 (E4, F2) asks that a barely unsafe owner is not sold at the deepest discount, while a deeply under-water position keeps the full schedule so it still clears (Euler's reverse Dutch auction, Kamino's solvency cap). The engine already stores the schedule in the auction when it opens, so a per-bid rule would add cost to every `Bid` for a value that never changes.

**Options**
- (A) No cap: every auction runs the type's whole schedule.
- (B) Recompute the cap on every bid from the position's current health.
- (C) Compute it once at `Seized`, from the position's health at the liquidation price, and write it into the auction's stored schedule; keep a floor so the cap cannot strand a lot.

**Decision**
(C) (spec §3.4; Plan 11 rulings R11-5, R11-6; `v04/risk_core/src/health.rs`, `v04/engine_core/src/liquidation.rs`).
- **The rule.** With `P` the liquidation price (collateral per coin, ADR-071), `min_cr` the host's minimum ratio and `C`, `D` the collateral and nominal debt the host reports: `value = floor(C · RAY / P)`, `required = ceil(D · min_cr / RAY)`, `under = floor((required − value) · 10_000 / required)` bps (0 when `value >= required`), `d_cap = min(sched_max, max(health_floor_bps, sched_first, floor(under · health_slope_bps / 10_000)))`. Every schedule point becomes `min(discount, d_cap)`. The value floors and the required value ceils, so health is never overstated; `under` floors and `under · health_slope_bps / 10_000` floors again, so the cap can sit below the exact figure by up to about one basis point times the slope factor (16.67 bps under yields 16). `health_slope_bps = 0` returns the schedule unchanged (the legacy value; `health_floor_bps` must then be 0).
- **Where.** `quote_seized` calls `cap_schedule` with the amounts the host reports in `Seized` and the observation's price and `min_cr_ray`. `min_cr_ray` travels from the Observe block (`PendingObserve`) through `LiqCtx` and `Open` to `QuoteCtx`, each field appended last. The capped schedule feeds the quote, the stale-bid floor (ADR-074: `d_max_eff` is now the capped last point), `Auction::open` and the stored snapshot. `quote_bid` is untouched and the rule adds no per-bid computation (the cap is applied once at `Seized` and stored in the schedule); Plan 11 as a whole still raised `Bid` (see Trade-offs).
- **Once, at `Seized`.** The cap is computed one time, from the position's health at the liquidation price, and written into the auction's own schedule. A later `SetCollateral` does not change a live auction. Between two chunks of one position (ADR-078) a setting change binds only the next chunk: the first auction keeps the schedule it opened with, the second is sized and capped by the new values.
- **Saturation (R11-6).** Overflow or a zero divisor never refuses: a `value` overflow, `P = 0` or `D = 0` give `under = 0`; an overflow of the required value gives `under = 10_000`. Extreme inputs saturate, and the health rule never refuses a `Liquidate`. A capped schedule that failed to validate would be `EngineError::Math`; it is unreachable, because a capped valid schedule is valid.
- **Liveness.** `d_cap >= sched_first`, so the cap never lowers the first point, and `health_floor_bps` (recommended 500) lifts the top of the schedule above the 2 % start of `rai_default`. There is no expiry (ADR-012), so a cap that left a lot unattractive would hold its reservation for ever; the floor prevents that. In the standard scenario (500_000 collateral, 600_000 debt, price 0.5, ratio 200 %) the position is 1_666 bps under, a barely unsafe one (599_000) is 16 bps under and is sold at no more than the floor, and a deeply under-water one (100_000, 8_333 bps) keeps the full schedule.
- **Parameters** (`RiskArgs`, `docs/architecture/f8-parameters.md`): `health_slope_bps` 0..=50_000 (legacy 0, recommended 10_000); `health_floor_bps` at most `MAX_DISCOUNT_BPS` (3_000), and 0 when the slope is 0 (legacy 0, recommended 500). Out of bound is `InvalidConfig` (6005); no refusal code was added.

**Trade-offs**
- The cap is fixed at `Seized`. If the market moves afterwards the auction keeps the cap computed for the price at seizure; only the bid price follows the market (ADR-067).
- Health is read at the engine's liquidation price (`min(spot, TWAP)` at the confidence edge), which can differ from the price at which the host's own oracle judged the position unsafe.
- An extreme host ratio or price saturates the cap to its healthiest or deepest case rather than refusing, so a misconfigured host cannot block liquidation through this rule, at the cost of a cap that may not match the true health.
- `Liquidate` costs more: Tier 2, ring full, 909,608 to 926,673 cycles (+17,065, about 0.17 % of the gas cap) together with the chunk limit of ADR-078; spec §3.4 estimated about 10,000 for this rule alone.
- `Bid` costs more too: Tier 2 `Bid (partial)` +5,744 and `Bid (final)` +7,107 cycles; the legacy-preset rows, where the cap is off, grew by 5,494 and 6,815, so the larger collateral state (a bid reads it), not the cap, is the main cause (`v04/CYCLES.md`, Plan 11 re-measure). The growth was not broken down further.

**Evidence**
- Tests (`v04/risk_core/src/health.rs`): `standard_scenario_under_is_1666`, `barely_unsafe_owner_capped_at_the_floor`, `deep_underwater_keeps_the_full_schedule`, `cap_never_below_the_start_discount`, `safe_at_engine_price_gets_the_floor`, `slope_scales_the_cap`, `slope_zero_is_the_identity`, `extreme_inputs_saturate_and_never_refuse`, `capped_schedule_validates`; the proptest `health_cap_within_floor_and_schedule_prop`.
- Engine (`v04/engine_core/src/liquidation_health_tests.rs`): `legacy_slope_leaves_the_schedule_untouched`, `the_opened_auction_stores_the_capped_schedule`, `the_stale_cap_uses_the_capped_schedule`. Bounds (`v04/risk_core/src/args_health_tests.rs`): `slope_above_50_000_is_refused`, `floor_above_the_max_discount_is_refused`, `floor_without_slope_is_refused`.
- Harness (`v04/harness/tests/health_cap.rs`): `health_cap_is_snapshotted_at_seize`, `capped_auction_still_clears_at_the_floor`, `a_chunk_has_the_health_of_its_position`, `a_setting_change_between_chunks_binds_only_the_next_chunk`.
- **Kani is not evidence here.** The harness `health_cap_within_floor_and_schedule` (`v04/risk_core/src/kani_proofs.rs`) states the same property as the proptest twin (the cap lies between the schedule's first point and its maximum, and is at least `min(max, max(floor, first))`), but it was written and has never been compiled or run: Kani is not installed in the build environment (R11-10). The property is checked by the proptest twin only; it is not proven.
- e2e: the `tier2` stage of `v04/scripts/e2e.sh` printed `health_cap ok: 500` on a standalone LEZ v0.4.0-rc1 sequencer, run locally on 2026-11-24. No hosted CI run exists for Plan 11 yet, and the workspace test run for Plan 11 has not been recorded yet.
- Cost: `v04/CYCLES.md`, "Plan 11 re-measure (2026-11-24)".

**Status**
Accepted (Plan 11, Tasks 3, 5, 6 and 8)

---

## ADR-078: Chunked Liquidation Through Host Interface v3, and the Mock Host's Price Convention Corrected

**Context**
Two things change in the host interface in one plan, and the first is a fix the rest depends on.
- **Price convention.** The engine reads the oracle price as collateral per coin (Notation, spec §1) and the v0.2.4 host judges `C >= D · R · ratio` with `R` in collateral per coin. The v04 mock host judged `C · price < min_cr · D`, i.e. it read the same number as coin per collateral. In the harness scenario (price 0.5, ratio 1.5) the mock host called a position unsafe whose collateral ratio in the engine's convention is 1.67. E4 (ADR-077) measures health in the engine's convention, so a host that disagreed would have made every health figure meaningless.
- **Oversized positions.** Today one auction books the whole position, and the "alone" rule (ADR-012) lets an oversized one take the whole cap. Spec §3.5 (E5, F1) is Maker's `Dog.bark` room fitting: liquidate as much as fits and leave the rest for the next nonce.

**Options**
- Convention: (A) leave the mock host and adapt the engine's health; (B) fix the mock host's predicate to collateral per coin.
- Chunking: (A) the engine splits a position by sending several seizures; (B) the host takes a limit with each seizure and seizes at most that much (host interface v3).

**Decision**
Convention (B), chunking (B) (spec §3.4-§3.5; rulings R11-1 to R11-4; `v04/programs/mock_host_core/src/lib.rs`, `v04/risk_core/src/chunk.rs`, the engine guest's `liquidate.rs`). Both halves are one decision because a host that seizes part of a position has to judge safety the way the engine prices it.
- **Half 1, the price-convention fix.** The host judges a position unsafe iff `C · RAY² < D · min_cr_ray · P`, with `P` collateral per coin and the accumulator one. Both sides are three-factor products of up to 384 bits, so `is_unsafe` keeps its signature and compares them exactly as three 128-bit limbs (R11-1; spec §3.4 says 256-bit). The harness keeps its prices and raises the host's ratio: `harness::world::MIN_CR_RAY` and `sdk::session::MIN_CR_RAY` become `2 · RAY` (R11-2), so the standard scenario `(500_000, 600_000)` stays unsafe at both prices the tests use and no quoted amount or `CYCLES.md` row moves.
- **Half 2, host interface v3.** `LiquidatePosition { position, custody, reply_to, max_debt, min_remainder }`, the last two appended; no variant index moves. The host seizes everything when `debt <= max_debt` or `debt − max_debt < min_remainder`; otherwise `debt_part = max_debt` and `coll_part = floor(C · max_debt / D)` (rounding stays with the owner), the position keeps the rest, and `Seized` reports `(coll_part, debt_part)`. The engine already books the reported amounts (ruling R-5e), so the quote is unchanged. A partial seizure whose collateral part floors to 0 seizes the whole position instead, because a chunk with debt and no collateral is a pure shortfall auction (execution-time ruling, Task 2). `max_debt = 0` is refused by the host (`host: BadMaxDebt`); the engine never sends it. **`max_debt = u128::MAX` reproduces v2** (full seizure, as ADR-060).
- **Room fitting at the config.** `on_liq_ctx` computes the free room (the smaller headroom of the type and global caps), the largest debt whose target `debt · (10_000 + penalty_bps) / 10_000` fits it, and `max_debt = min(max_liquidation_debt, that)`, with `min_remainder = debt_floor` (`risk_core::chunk::chunk_limit`). The rest of the position stays unsafe and is liquidated again under the next nonce (ADR-004). Chunking is on only when `max_liquidation_debt > 0`; with 0 the config sends `u128::MAX` and does no room check, so legacy behaviour is today's (R11-3). When nothing is reserved and the room is below `debt_floor` it also sends `u128::MAX` and the "alone" rule decides (R11-4); a limit below `debt_floor` with something reserved is `CapacityExhausted` (6033) at the config, before the host is asked. `max_liquidation_debt` is 0 or at least `debt_floor`.
- **SDK.** `recommended_risk_for(bounds, type_cap, penalty_bps, debt_floor)` sets it to `floor(type_cap · 10_000 / (10_000 + penalty_bps) / 2)`, or 0 when that is below `debt_floor` (R11-7).

**Trade-offs**
- A remainder below `debt_floor` is seized with the chunk, so a dust remainder can push the last chunk over the room; the quote's cap check then refuses it (6033) unless the auction is alone, and nothing moves.
- The chunk is sized in normalized debt but the cap is checked on the nominal target, which agree only while the accumulator is one (the mock host's assumption). (Update 2026-12-23: the limits are now defined as debt with the fees included, and a host with a fee converts them itself; ADR-092, D3.)
- Local 0.4 state does not decode after this plan. `LiqCtx`, `Open`, `QuoteCtx`, `PendingObserve`, the host's `PendingLiquidation` and `SeizeOrder`, and `RiskArgs` (+20 bytes inside `SetCollateral`, `Configure` and the stored collateral state) gained fields, so an encoding written before it does not decode into the new layout. In particular an observation in flight (`PendingObserve`) from before the change does not decode. Recreate local state; tags are unchanged.
- The upstream host is not changed by this plan. Its port must implement the same two arguments and the corrected convention (`docs/architecture/hooks.md`).
- Spec §3.4 said to adjust the harness's price; raising the ratio instead (R11-2) is a recorded deviation, as are R11-1, R11-3 and R11-4 (spec as-built notes, §3.4 and §3.5).

**Evidence**
- Host (`v04/programs/mock_host_core/src/lib.rs`): `unsafe_reads_the_price_as_collateral_per_coin`, `mul3_wide_is_exact`, `mul3_wide_matches_a_schoolbook_reference_including_the_middle_carry`, `partial_seize_is_proportional`, `dust_remainder_seizes_fully`, `the_remainder_at_min_remainder_exactly_stays_partial`, `a_part_with_no_collateral_seizes_fully`, `max_debt_max_reproduces_full_seizure`. Harness (`v04/harness/tests/mock_host.rs`): `a_position_safe_at_collateral_per_coin_is_not_seized`, `a_partial_seizure_leaves_the_rest_of_the_position`, `a_zero_max_debt_is_refused`.
- Room fitting (`v04/risk_core/src/chunk.rs`): `legacy_is_unlimited`, `the_configured_size_binds`, `the_room_binds`, `the_global_cap_can_bind`, `no_room_for_a_floor_chunk_while_something_is_reserved`, `alone_with_no_room_the_whole_position_goes`, and the proptest `any_unsafe_position_partly_liquidatable_when_room_at_least_chost`. Harness (`v04/harness/tests/chunks.rs`): `oversized_position_is_liquidated_in_chunks`, `chunk_fits_the_free_room`, `chunks_use_increasing_nonces`, `split_liquidation_neutrality`, `capacity_refusal_moves_nothing`, `a_dust_remainder_over_the_room_is_refused_when_not_alone`. Bounds (`v04/risk_core/src/args_health_tests.rs`): `chunk_below_the_debt_floor_is_refused`, `chunk_zero_or_at_the_floor_is_accepted`; `recommended_risk_for_halves_the_room_or_turns_chunking_off` (`v04/sdk/tests/presets.rs`).
- The existing `liquidate_opens_an_auction_and_pays_the_keeper` keeps passing (the Task 1 and Task 6 task gates' `-p harness --test liquidate` runs, 11 passed). `liquidate_safe_position_reverts` keeps its assertions and changed its setup only (Task 1): the position is now its own `(2_000_000, 600_000)` at price `RAY`, because the standard position is unsafe at every price the feed's sanity window allows.
- e2e: the `tier2` stage printed `chunks ok: nonces 0,1` (two chunks of one position under nonces 0 and 1) on a standalone sequencer, run locally on 2026-11-24. No hosted CI run exists for Plan 11 yet, and the workspace test run for Plan 11 has not been recorded yet.
- Cost: `Liquidate`, Tier 2 ring full, 926,673 cycles (before 909,608); the chunked row 927,413 (`v04/CYCLES.md`); every budget holds (`v04/CYCLES.md`). The live chunk Liquidates of 928,134 and 928,826 come from the local tier2 e2e run of 2026-11-24 (not in `v04/CYCLES.md`).

**Status**
Accepted (Plan 11, Tasks 1, 2, 3, 4 and 8)

---

## ADR-079: The Stairstep Schedule Is a Preset Built From 1 ms Risers

**Context**
A bidder on the private path (ADR-034) proves its bid off chain before sending it, and the quote the proof commits to depends on the claimed time. On the shared piecewise-linear schedule the discount moves with every millisecond, so a proof that takes longer than a ramp can be priced differently from what the bidder proved. Spec §3.6 (E6, U6) wants the quote to stay constant while a proof runs. The shared schedule (`auction_core::schedule`) cannot change (ADR-069). Amended 2026-12-07: a private bid is now three steps around a one-time account (deshields, an ordinary public bid, reshields) and the bid itself is an ordinary public transaction, so no proof waits on the quote (ADR-087); the context and options here describe why the preset was first built.

**Options**
- (A) Leave the schedule linear and tell private bidders to retry.
- (B) A new on-chain schedule kind with real steps.
- (C) A stair built inside the existing schedule, with 1 ms risers, as an off-chain preset.

**Decision**
(C) (spec §3.6; `risk_core::presets::{stairstep, stairstep_private}`, re-exported by the SDK). Nothing on chain changes.
- `stairstep(start_bps, rise_bps, levels, step_ms)` gives `levels` flat steps, `s_k = start_bps + k · rise_bps`, joined by risers: points `(k · step, s_k)` and `((k + 1) · step − 1, s_k)`, so a step is flat to its last millisecond and the discount rises over 1 ms. At most 4 levels (7 points of the schedule's 8). `levels = 0` is `EmptySchedule`, more than 4 is `TooManyPoints`, a discount past `u16` is `DiscountAboveMax`, a step too short for its riser (or a time past `u64`) is `TimeNotIncreasing`; anything else is `Schedule::new`'s verdict.
- **The preset** `stairstep_private()` is `stairstep(200, 250, 4, 1_800_000)`: a 200 bps start, a 250 bps rise, 4 levels, 1_800_000 ms (30 min) steps and 1 ms risers: points `(0, 200)`, `(1_799_999, 200)`, `(1_800_000, 450)`, `(3_599_999, 450)`, `(3_600_000, 700)`, `(5_399_999, 700)`, `(5_400_000, 950)`. Within a step a quote at a fixed market price is constant.
- **The step length is not tied to a proving time (amended 2026-12-07, ADR-087).** As first written, `PRIVATE_BID_PROVE_MS = 938_200` (a non-final bid's three executions, po2 19, `docs/design-log.md:811`, measured on the v0.2.4 engine as a stand-in) fixed the step: it had to exceed that time with half again as much, plus the clock slack (`1_800_000 > 938_200 · 3/2 + 300_000 = 1_707_300`). A private bid is now three steps around a one-time account (deshields, an ordinary public bid, reshields) and no proof reads the clock (ADR-087), so the constant, its re-export and the inequality test are removed. The preset keeps its values; what it is for now is a price that holds still between a deshield and the bid.
- **Recommendation.** `docs/architecture/pricing-model.md` offers it for deployments whose bidders bid privately. The health cap (ADR-077) can flatten its upper steps for a barely unsafe owner (a cap of 500 bps leaves 200, 450, 500, 500).

**Trade-offs**
- The discount rises in lumps of 250 bps at each riser rather than smoothly, so sales cluster at step boundaries.
- A bid whose claimed time falls in a riser's millisecond is priced at the new step; the preset keeps the price flat inside a step, it does not guarantee that no bid lands on a riser.
- The preset's last point is 9.5 %, below the 30 % maximum; a deployment that wants a deeper tail passes its own arguments to `stairstep`, within the rules above.

**Evidence**
- Tests (`v04/risk_core/src/presets.rs`): `stairstep_is_a_valid_schedule`, `stairstep_quote_constant_within_a_step`, `the_riser_has_no_interior_millisecond`, `stairstep_refuses_bad_shapes`. Harness (`v04/harness/tests/stairstep.rs`): `stairstep_quote_holds_within_a_step` (reads the schedule from a really liquidated auction; the quote half a step later equals the first quote, and the next step's is larger). The earlier inequality test `stairstep_step_exceeds_measured_private_proving_time` is removed with the constant.
- No cycle cost: nothing on chain changes.

**Status**
Accepted (Plan 11, Task 7). Amended by ADR-083 (Plan 13), which noted that on LEZ v0.4.1 a private bid's proof would need `clock_granularity_ms` at least the proving time. Amended again 2026-12-07 by ADR-087: D13-1 is decided, a private bid is three steps around a one-time account (deshields, an ordinary public bid, reshields) and no proof reads the clock, so the preset is no longer tied to a proving time. The 938,200 ms figure was a proving time measured on the v0.2.4 engine as a stand-in; nothing now depends on it.

---

## ADR-083: Time Claims Checked Against the Clock's Rounded Reading (Supersedes the Assert Half of ADR-058)

**Context**
LEZ v0.4.1 removed the clock's `AssertTimestamp` (PR #988). Its clock now answers `ReadBlockId { granularity }` and `ReadTimestamp { granularity }` with a reply to the sender, carrying the previous block's value rounded down to `granularity` (spike S10, answers 1 and 2). The engine still needs a time it can trust for discounts, the pause clock and feed age, and ADR-058's invariant `clock - slack_ms <= now_ms <= clock` still holds the design together. Upstream also states that a private transaction that reads the clock is valid only while the rounded value it read is unchanged (S10, step 4).

**Options**
- (A) Drop the claim and use the clock's reply as the time.
- (B) Keep the claim `now_ms` and check it against the rounded reply inside the engine.

**Decision**
(B), as Plan 13 rulings R13-1 to R13-5 and R13-12.
- **R13-1, the rule.** With reading `r` (the clock rounded down to `g = clock_granularity_ms`), the true clock lies in `[r, r + g - 1]`. A claim `now_ms` is accepted iff `now_ms <= r` and `r + (g - 1) <= now_ms + slack_ms` (`risk_core::clock::check_claim`). Every accepted claim therefore satisfies ADR-058's invariant for every clock the reading allows. With `g = 1` it is exactly rc1's `AssertTimestamp { at_least: now, at_most: now + slack }`.
- **R13-2, the granularity.** `clock_granularity_ms` is an F8 init parameter, bounded `1 <= g <= slack_ms + 1`. It travels wherever `slack_ms` travels: `Init`, `SetSlack` and `SlackUpdate` carry it last, and `ConfigState`, `ObserveCtx` and `SystemCtx` store it, appended. The harness uses 1, so every existing time test keeps its numbers. It is not hardcoded to 1 because of the private-transaction rule above: at 1 ms a private transaction that reads the clock would be invalid by the next block. (D13-1, below: no private transaction reads the clock, so 1 is recommended.)
- **R13-3, the mirrors.** `engine_core::msg::ClockMsg` is `{ Tick { timestamp, block_id }, ReadBlockId { granularity }, ReadTimestamp { granularity } }` and `ClockReply` is `{ BlockId(u64), Timestamp(u64) }`, pinned byte for byte against `clock_core` (`clock_msg_matches_clock_core`, `clock_reply_matches_clock_core`). Only `ReadTimestamp` is sent.
- **R13-4, where the reply lands.** At the collateral actor the reply is one more awaited reply of the Observe block, accepted only from exactly `ctx.clock`, once; it sets `PendingObserve.clock_ok`, and `Proceed` refuses without it. At the config (every system root except `SettleDebt`, which claims no time) `system::config_root` writes `pending_clock = Some(now_ms)` and sends `ReadTimestamp`; the root ends with `Proceed` to the config itself; the reply checks the stored claim and clears it, and `Proceed` refuses while it is set. A clock that never answers therefore fails the transaction. S10 confirmed that the reply runs before the sender's next sibling send.
- **R13-5, the refusal.** A reply that is not `ClockReply::Timestamp`, or a claim that fails R13-1, is refused with 6078 (`RiskError::ClockClaim`). Arithmetic overflow in the check is the same refusal.
- **R13-12, the SDK's recommendation.** As first written: `recommended_clock_granularity(slack_ms) = max(1, slack_ms / 2)`, with its documentation stating the real bound. A claim `c` built from a clock reading at or before the including block satisfies `c <= r`, and is accepted iff `r - c <= slack_ms - g + 1`. At `g = 1` that is the whole slack. At `g = slack_ms / 2` at most one rounding boundary may be crossed, so in the worst case an inclusion lag of `g + 1` ms is already refused. The examples send public transactions only, so they do not use the recommendation: they read `CLOCK_GRANULARITY_MS` from the environment, default 1,000 ms (`session::clock_granularity_ms_from_env`). **Amended 2026-12-07 (D13-1 decided, below): `recommended_clock_granularity` returns 1 for every slack.**
- **ADR-058.** Its assert half (the message to the clock, and the trade-off "One Assert execution instead of a Read and a reply.") is superseded. Its claim, its invariant, `slack_ms` and the use of `now_ms + slack_ms` for feed age stand.
- **ADR-079.** This ADR first said the stairstep's "the step outlasts private proving" also needs `clock_granularity_ms` at least the proving time. D13-1 (below) removes that: ADR-079 is amended and no longer depends on a proving time.

**Trade-offs**
- A clock read is two executions (the read and the reply) where rc1's assert was one, and a system root that claims time also ends with `Proceed` at the config. Observing rows gain one execution and system roots that claim time two (`v04/CYCLES.md`, "Plan 13 re-measure").
- A coarse granularity narrows the window by `g - 1`: the widest, `g = slack_ms + 1`, admits only the claim equal to the reading.
- `Init` and `SetSlack` refuse a granularity outside `1..=slack_ms + 1` (`InvalidConfig`), so a too-large `CLOCK_GRANULARITY_MS` for a small `SLACK_MS` fails on chain.
- The clock actor is trusted. The instance admin chooses it at `Init`, which checks only that it is non-zero, not that it is the system clock; it is trusted like the price feed and the host. The engine refuses a clock that stays silent and a reply from any other actor, but a configured program that answers with a false timestamp would be believed. A deployer must set it to the system clock, and a reviewer of an instance should check that it is.

**Decided (D13-1), 2026-12-07**
The question was whether `slack_ms / 2` is the right recommended granularity for deployments whose bidders prove privately, or whether such deployments should keep a fine granularity and raise `slack_ms`. With `slack_ms <= MAX_SLACK_MS` (300,000) the largest admissible granularity is 300,001 ms, below the proving time used as a stand-in (938,200 ms, measured on the v0.2.4 engine), so no admissible setting kept a private bid's clock reading unchanged while it proved. Decided: a private bid is three steps (deshields to a one-time public account, an ordinary public bid, reshields), so no proof reads the clock. Deployments keep a fine granularity, `recommended_clock_granularity` returns 1 for every slack, `MAX_SLACK_MS` and the engine are unchanged, and the stairstep preset is no longer tied to a proving time (ADR-079). The flow, its options and its evidence are in ADR-087.

**Evidence**
- Spike S10 (`docs/spikes/S10.md`), answers 1 and 2 and step 4.
- Tests: `v04/risk_core/src/clock.rs` (`granularity_one_is_the_old_window`, `a_coarse_reading_narrows_the_window_by_its_step`, `the_widest_step_admits_only_the_reading_itself`, `overflow_is_a_refusal`, `granularity_bounds`, and the proptest `an_accepted_claim_is_within_slack_of_every_possible_clock`); `v04/harness/tests/clock_claim.rs` (`a_claim_outside_the_window_is_refused_and_leaves_no_scratch`, `a_system_root_claim_outside_the_window_is_refused_and_leaves_no_claim`, `a_coarse_granularity_accepts_the_rounded_claim`, `a_silent_clock_fails_the_observation`, `a_silent_clock_fails_a_system_root`, `a_clock_reply_outside_an_observation_is_not_a_message`, `a_take_surplus_claim_outside_the_window_is_refused`, `a_close_debt_claim_outside_the_window_is_refused`); `v04/harness/tests/slack.rs` (`set_slack_rejects_a_granularity_out_of_range`); `v04/engine_core/src/msg_tests.rs` (the two pins); `v04/sdk/tests/authority.rs` (`recommended_clock_granularity_is_one` (formerly `..._is_half_the_slack_floored_at_one`), `a_claim_is_the_clock_reading_rounded_down_to_the_granularity`).
- Live: the e2e on a standalone LEZ v0.4.1 sequencer (run locally 2026-12-01, `SLACK_MS` 60,000, `CLOCK_GRANULARITY_MS` 1,000) included every time-claiming transaction with no 6078 refusal across 15 s blocks.

**Status**
Accepted (Plan 13, Tasks 3 and 5); D13-1 decided 2026-12-07 (ADR-087).

---

## ADR-084: Signer Authority Travels by Explicit Grants, Only to the Payer's Token Actor

**Context**
On LEZ v0.4.0-rc1 a signer's authority was inherited down the call tree. LEZ v0.4.1 (PR #1144) hands nothing down: a root handler holds one grant per declared actor marked `Authority::Signer`, a sync message carries exactly the grants its sender attaches with `with_grants`, and attaching a grant the sender does not hold fails the transaction (`UnheldGrant`). A `Signer` mark on an actor whose account does not sign is refused before execution (spike S10, answer 3). The engine's debits of a payer's tokens (a bid, a surplus take, a debt take) happen two or three hops below the root, so authority must now be passed on purpose.

**Options**
- (A) Forward every held grant on every send.
- (B) Attach a grant only on the sends that lead to a debit of the payer's token actor, and only that actor.

**Decision**
(B), as Plan 13 rulings R13-6, R13-6a and R13-7 to R13-9.
- **R13-6, where grants go.** A handler attaches a grant only when the next hop needs a signer's authority over that signer's token actor. The paths: `Bid` (the collateral root's `Proceed`, then `BidCtx`, then the auction's `Burn` and `Transfer` at `(bidder, T)`); `TakeSurplus` and `TakeDebt` (the config's `SurplusTake` / `DebtTake`, then the auction's `Burn` at `(taker, T)`); and the mock host's deposit (`Transfer` at `(owner, T)`). No other send carries a grant. Seeded sends are unchanged.
- **R13-6a, what is lent.** Exactly the payer's token actor `(payer, T)`. A hop that does not know `T` (the collateral actor on a bid) passes on the grants it holds over the payer's account (`grants::lend`); the first hop that knows `T` narrows to `(payer, T)` (`grants::lend_actor`). An unheld grant is never attached, so a payer that did not mark its token actor meets the token's own `Unauthorized`.
- **What a grant can and cannot reach.** It can reach only the payer's token actor on those debit paths. The host, the oracle, the clock and every seeded probe receive an empty grant set, whatever the root held. The payer's engine proxy `(payer, E)` is not forwarded past the hop that knows `T`. Known residue (Task 4 review, deferred): the mock host's proxy forwards every grant it holds over the owner's account, including `(owner, H)`; the host is a test stand-in.
- **R13-7, the seeded probes stay.** ADR-057 (ruling R-8b) put a seed only on a message whose subtree is empty, because grants were inherited. That reason is gone on v0.4.1: a seed authorises exactly the destination actor (S10, answer 4). The probes stay anyway, because removing them would change every conversation and every refusal text the tests and the SDK rely on. Comments now give the v0.4.1 reason; the structure is unchanged.
- **R13-8, harness marks.** `Chain::send` marks `Authority::Signer` on every declared actor whose account signs, and `Authority::None` on the rest. That reproduces rc1's root authority, so the existing tests exercise the engine's grant passing, not the harness's marks. `Chain::send_marked` takes explicit marks for the scope tests.
- **R13-9, SDK marks.** A plan marks `Signer` only on the signer's engine proxy `(signer, E)` (admin and keeper plans) or, for a payer, on `(payer, T)` (a bid and the takes); permissionless plans mark nothing. Fee payment is separate from these marks.

**Trade-offs**
- Every debit path names its grant explicitly, so a new debit path that forgets one fails with the token's `Unauthorized` rather than spending silently.
- The probes keep costing their executions although their original reason is gone.
- The SDK's marks are narrower than the harness's: a plan that needs a mark it does not make fails in simulation, before it is sent.

**Evidence**
- Spike S10, answers 3 and 4.
- Tests: `v04/harness/tests/grants.rs` (`a_bid_without_the_bidders_token_grant_moves_nothing`, `a_bid_with_only_the_token_grant_settles`, `the_token_debit_carries_only_the_payers_token_grant`, `a_bid_cannot_spend_another_signers_holding`, `a_signer_mark_on_an_account_that_does_not_sign_is_refused`, `a_taker_pays_only_with_its_own_grant`, `no_grant_reaches_the_host_or_the_oracle`, and the three debit pins `a_bids_debits_carry_only_the_bidders_token_grant`, `a_surplus_takes_burn_carries_only_the_takers_token_grant`, `a_debt_takes_burn_carries_only_the_takers_token_grant`, which use the `token_probe` guest); `v04/sdk/tests/authority.rs` (`slice_plans_mark_least_authority`, `permissionless_system_plans_mark_nothing`, `takes_mark_the_payers_token_actor`, `a_mark_on_an_account_that_does_not_sign_is_refused`, `opening_a_position_marks_the_owners_proxy_and_token_actor`, `binding_the_host_marks_its_params_actor`).
- Live: the e2e on LEZ v0.4.1 (run locally 2026-12-01) included 100 transactions, none reverted, among them bids and both takes; the engine, host and token transactions are signed with session-derived keys the wallet does not store.

**Status**
Accepted (Plan 13, Tasks 4 and 5)

---

## ADR-085: The v04 Workspace on LEZ v0.4.1

**Context**
Plan 5 built `v04/` on LEZ `v0.4.0-rc1` (`1806e873`). LEZ `v0.4.1` (`34782113`) changed the clock (ADR-083), the grants (ADR-084), signing, genesis and deployment, and moved to risc0-zkvm 3.1.0. Plan 13 moves the workspace; this ADR records what the re-pin itself decided.

**Decision**
- **Versions.** `lee`, `lee_core`, `clock_core`, `programs` (the system artifacts), `common`, `sequencer_service_rpc` and `wallet` at tag `v0.4.1` (`v04/Cargo.toml`); risc0-zkvm 3.1.0 (r0vm 3.1.0), risc0-build 3.0.7, Rust 1.98.1. The lockfiles were re-resolved against the tag; each holds one `risc0-zkvm`, 3.1.0. The v0.2.4 workspace stays on risc0 3.0.5, and the two setups differ. In CI each job gets its own runner: the v04 jobs (`v04.yml`, `v04-e2e.yml`) call `install-risc0` with `r0vm: "3.1.0"`, which installs r0vm 3.1.0 and runs `rzup default r0vm 3.1.0` and `rzup default cargo-risczero 3.0.5`, and set no `RISC0_SERVER_PATH`; the v0.2.4 workflows call the action without the input and stay on r0vm 3.0.5. On a machine that holds both workspaces the rzup default stays 3.0.5, and v04 commands point `RISC0_SERVER_PATH` at the 3.1.0 `r0vm`.
- **R13-11, the parameters twin.** The frozen `crates/auction_engine_params` pins `risc0-zkvm = "=3.0.5"` (the v0.2.4 guest's image id depends on it), and one build cannot hold two 3.x versions. `v04/params/` is a crate with the same package name and its own manifest (`risc0-zkvm` 3.1.0), whose `src/lib.rs` compiles the frozen crate's sources unchanged through one `#[path]` include and re-exports them. Every v04 and guest manifest points at it; the frozen paths are untouched (ADR-069). Rejected: editing the frozen crate (ADR-069 forbids it) and a copied crate (it would drift). Guard: `v04/params/tests/seeds_match_frozen.rs` checks the twin's seed helpers against bytes recorded from the frozen crate. The frozen manifest's comment "shared by the v0.2.4 engine core and the v0.4 workspace" now describes its source files only.
- **Zone binding.** A v0.4.1 signature covers the state's zone; a transaction signed for another zone is refused before execution (S10, answer 6; PRs #1135, #1168). The harness signs for `Chain::zone()`; the SDK reads the zone once per wallet (from its config or one `getZoneId`).
- **Signing and genesis.** Keys are `PublicAccountSecret`s signed through `Signer` and `WitnessSet::sign` (rc1's `WitnessSet::for_message(&message, &[&PrivateKey])` is gone); the harness's genesis uses `with_programs` and the one clock account (rc1 had three).
- **R13-10, deploy limits checked, not assumed.** LEZ v0.4.1 refuses a program with more than 8 `PT_LOAD` segments or more than 4 MiB (4,194,304 B) of summed `p_memsz` (PR #1165). `v04/scripts/check-elf-limits.sh` checks every guest ELF in CI (`v04.yml`) and before each e2e deploy. On v0.4.1 the engine is 4 `PT_LOAD` and 816,284 B (784,020 B before the port); its deploy `.bin` needs 9 of the chain's 20 upload segments of 96 KiB. v0.4.1 has no deploy dry run, so `e2e.sh` computes the segment count from the ELF size.
- **Still blocked upstream** (as Plan 13 stated on 2026-11-30, not re-checked since): no public 0.4 testnet is published, and SPEL and the upstream stablecoin (lez-programs) are not on 0.4.1, so the IDL and SPEL entrypoint and the real host hooks still wait (README §Dependencies). The private-mode SDK and the removal of the seeded probes are outside Plan 13.

**Trade-offs**
- Cycles changed everywhere: even the rows that send no new message (no clock read) grew, by 5,344 to 16,362 cycles, and `SetPauseLevel`'s budget rose from 400,000 to 470,000 (`v04/CYCLES.md`, "Plan 13 re-measure").
- Local 0.4 state from rc1 does not decode (appended state fields, ADR-083); recreate it.
- Two risc0 versions on one machine: a v04 command run without `RISC0_SERVER_PATH` uses r0vm 3.0.5.

**Evidence**
- Spike S10 (`docs/spikes/S10.md`); `v04/harness/tests/zone.rs` (`a_transaction_signed_for_another_zone_is_refused`, `a_transaction_signed_for_the_chains_zone_applies`); `v04/params/tests/seeds_match_frozen.rs` (three tests).
- e2e on a standalone LEZ v0.4.1 sequencer, run locally 2026-12-01: `slice complete`, `system complete`, `tier2 complete`, 100 transactions, fees 162,191,192 (the deploys 34,825,016 more). No hosted CI run on v0.4.1 exists yet.

**Status**
Accepted (Plan 13, Tasks 1, 2 and 6)

---

## ADR-080: A Per-Type Deficit Ledger and a Token-Bucket Cap on Debt-Auction Minting

**Context**
`record_chain_end` already books every shortfall into `unbacked_debt` and `total_shortfall_booked`, and the accounting identity `booked = settled + auctioned + unbacked` holds (spec §3.7). Two things were missing: a record of which collateral type produced the shortfall, and a bound on how much protocol token the debt auctions may mint in a period. `max_mint_per_auction` bounds one auction only; a restart can mint it again at once.

**Options**
- (A) Per-type `deficit_booked` plus a rolling cap on minting (a token bucket), with no separate minimum write-off.
- (B) Also add a minimum shortfall below which nothing is booked.
- (C) Keep a history of mints and cap the sum over a sliding window.

**Decision**
(A), spec §3.7.
- **The ledger.** `Release` carries the shortfall its chain end booked (`Release.shortfall`, appended last). The collateral actor adds it to `CollateralExt.ledger: Option<TypeLedger>`; the ledger is `None` until the first shortfall or queued change and is normalised back to `None` when empty, so an untouched type carries one extra byte (the cycle cost is in `v04/CYCLES.md`). `for_quote` sets it to `None`. `harness::invariants::check` asserts `Σ per-type deficit == total_shortfall_booked` and `booked == settled + auctioned + unbacked` after every harness step. One type per config (R-F3) makes the sum a single term.
- **No separate minimum write-off.** Dust shortfalls cannot start recovery already (`InsufficientBadDebt` needs `unbacked - buffer >= debt_lot`; the freeze threshold must be `>= debt_lot`). A third knob would change nothing observable, so the ledger shows dust as it is.
- **The bucket.** `AccountingExt { bucket, bucket_ts_ms }` on the accounting; `EngineExtArgs { mint_bucket_cap, mint_bucket_period_ms }`. At every debt take the level is refilled to `min(cap, bucket + cap * elapsed / period)` and the take spends what it mints; a take that would mint more than the level refuses `EpochMintCapReached` (wire 6079) and reverts rather than shrinks. `mint_bucket_cap` 0 is off (legacy). Recommended: `recommended_for(max_mint_per_auction)` sets the cap to `4 * max_mint_per_auction`, period 86_400_000. Bounds: cap `<= MAX_MINT_HARD_CAP`; with a cap, period `3_600_000..=604_800_000`. A bucket bounds minting in any window of one period by twice the cap.
- **`bucket_ts = max(bucket_ts, now)`**, not `= now`. Two takes within one slack window can claim times out of order; resetting the timestamp backwards would credit the same refill twice.
- **The refill is native.** When `elapsed >= period` the refill is `cap`; otherwise `elapsed < period <= 604_800_000 < 2^30` and `cap < 2^90`, so `cap * elapsed` fits a `u128` and is divided natively. No `mul_div`. The two measured `TakeDebt` rows differ by 84 cycles (bucket on 377,827, off 377,743) but come from different scenarios, so the bucket's own cost is not isolated.
- **The parameters travel on `DebtTaken`.** The accounting does not store its config, so `book_debt_take` receives `mint_bucket_cap` and `mint_bucket_period_ms` from the debt auction's `SystemCtx` through `DebtTaken`.
- **A fresh bucket is full once the chain time reaches one period.** A new accounting starts at level 0 and timestamp 0, so the first take credits `now - 0`: full at real epoch-millisecond times, partly empty only at small test timestamps (the harness starts at 2_000_000_000 for this reason).
- **No events.** v04 emits no `ProgramEvent`; `DeficitBooked`, `DebtCovered` and `ParamChangeQueued` are not emitted. State is the record (spec §7 permits this).
- **Code number.** The refusal is 79 (wire 6079); the spec's 78 is `ClockClaim` (ADR-083). `ChangeNotDue` is 80 and `NoPendingChange` is 81 (ADR-081).

**Trade-offs**
- The bucket sits on top of `max_mint_per_auction`: restarts cannot mint faster than the bucket, and a legitimate large recovery is slowed to the bucket's rate. The admin may raise the cap, and that is a loosening (ADR-081), so it waits.
- The ledger and the bucket add a few hundred cycles and 1 to 33 bytes of state to the paths they sit on; the `Liquidate` budget consequence is recorded in `v04/CYCLES.md` and was decided on 2026-12-04 (see Status).
- Local 0.4 state from before Plan 12 does not decode (appended fields): recreate it, tags unchanged.

**Evidence**
- `v04/risk_core/src/bucket.rs`: `mint_bucket_refills_linearly`, `mint_bucket_caps_at_cap`, `bucket_take_refuses_beyond_the_level`, `bucket_off_changes_nothing`, the proptest `bucket_minting_within_any_period_at_most_twice_cap_prop`; the Kani harness `bucket_minting_within_any_period_at_most_twice_cap` is written and has not been run (ADR-015).
- `v04/engine_core/src/system.rs`: `book_debt_take_refuses_beyond_the_bucket`.
- `v04/harness/tests/mint_bucket.rs`: `take_debt_refused_beyond_the_bucket`, `bucket_refill_allows_a_later_take`, `restarted_debt_auctions_share_the_bucket`, `legacy_bucket_off_is_unchanged`.
- `v04/harness/tests/deficit_ledger.rs`: `per_type_deficit_sums_to_booked`; `v04/engine_core/src/ext.rs`: `with_shortfall_adds_and_stays_compact`, `for_quote_strips_the_ledger`.
- Cycles: `v04/CYCLES.md` "Plan 12 re-measure (2026-12-03)", `v04/harness/tests/cycles_plan12.rs` (`TakeDebt` with the bucket on 377,827 cycles, budget 420,000).

**Status**
Built (Plan 12). After Plan 12, `Liquidate` at a price of 2,000,000 measures 1,004,761 cycles, 4,761 over the 1,000,000 budget it had, and 1,009,255, 1,019,576 and 1,047,670 with a booked shortfall, a queued engine change and a queued collateral change. Owner decision, 2026-12-04: the `Liquidate` budget is 1,100,000, and those three states are asserted against it as well (`tier2_rows_fit_the_budget_at_a_high_price`, `liquidate_fits_the_budget_with_a_booked_shortfall_or_a_queued_change`; least headroom 52,330). The budget is a regression gate at 11 % of the 10,000,000 chain cap, not a limit. The alternative that was considered and rejected is recorded in `v04/CYCLES.md` ("Plan 12: the `Liquidate` budget and the states it gates"). The full workspace test and the live end-to-end run passed for Plan 12 on 2026-12-06.

---

## ADR-081: Tighten Now, Loosen After `loosen_delay_ms`

**Context**
One admin key can change every parameter at once. A stolen key could loosen a safety limit (a cap, an oracle bound, a pause) and act on it in the same block. The aim is that a compromised or rushed admin can tighten at once, which includes pausing, while anything that loosens waits long enough for a watcher to notice and for the admin to cancel (spec §3.8).

**Options**
- (A) Compare each change with the current values; apply a pure tightening at once, queue any loosening for `loosen_delay_ms`, and let anyone apply it once due.
- (B) A timelock on every change.
- (C) A second key for loosening.

**Decision**
(A), spec §3.8, as Plan 12.
- **One delay.** `EngineExtArgs.loosen_delay_ms` (legacy 0, so everything applies at once; recommended 86_400_000; at most 604_800_000). A change that loosens anything, or any change with a delay of 0, is decided by `engine_core::pending::decide`: apply at once, or queue due at `now_ms + slack_ms + loosen_delay_ms` (saturating), where `slack_ms` is the slack the queueing claim was checked against.
- **The classification** is `engine_core::classify` (`engine_change_loosens`, `collateral_change_loosens`, `slack_change_loosens`, `level_change_loosens`). Every args struct is destructured without `..`, so a field added later does not compile until it is classified (`classification_covers_every_field`). The per-field direction is in `docs/architecture/f8-parameters.md`. `protocol_token_ref_price` is exempt both ways, because a delay would stop it tracking the market; the ADR-031 step bounds one change, not the drift over time (see the accepted risk below). A change that loosens in any field waits whole; the exempt reference price is written at once, and at apply the config's then-current price is kept. `SetSlack` is classified (a wider slack loosens) and `clock_granularity_ms`, a field the spec does not classify, loosens when lowered.
- **One slot per actor, any kind.** The config holds one `Option<PendingConfigChange>` (`ConfigExt.pending_change`) for any config-routed change: `ConfigChange::{Engine, Slack, PauseLevel}`. The collateral actor holds one `PendingCollateralChange` inside its `TypeLedger` (`TypeLedger.pending_change`). A newly queued change replaces whatever its slot held, whatever its kind. Raising the pause level drops a queued config-slot change (an engine loosening, say), which is the safe direction; it does not touch the collateral actor's slot, so a queued `SetCollateral` survives and anyone may apply it when due. An admin responding to an incident also sends `CancelPending` for the collateral target.
- **Three messages.** `ApplyPending { config, target, now_ms }` (49) is a root at the config, permissionless and unsigned; `CancelPending { salt, target }` (50) goes through the admin's proxy; `CollateralPending { op }` (51) is internal, from the config to its collateral actor. `target` is `PendingTarget::{Config, Collateral}`, since two slots exist and the spec's `ApplyPending` cannot name one. `SetEngineParams` and `SetSlack` gain `now_ms` (appended), as `Configure` gains `now_ms` and `loosen_delay_ms`. `ApplyPending` before the due time refuses `ChangeNotDue` (6080); with an empty slot it, `CancelPending` and `CollateralPending` refuse `NoPendingChange` (6081). Apply re-validates against the current state (the collateral target against the config's current `global_cap`) and re-checks the system-auction lock, then writes through the same mapping as the original message.
- **A queued change has no effect.** It skips the cap and system-idle assertions that apply at the end; `ApplyPending` runs them.
- **The clock** (as ADR-083). A queue, and an apply of an engine or slack change, claim the time with `claim_clock` and end at the config's `Proceed`, so the clock's reply checks the claim (6078). An apply of a pause-level change, and of the collateral slot, ends with the `Observe { now_ms }` that `SetPauseLevel` and `SetCollateral` send, and that block checks the claim. A change that applies at once reads no clock, so the message sequences of a legacy `SetEngineParams` and `SetSlack` are unchanged.
- **The wait is at least the delay (owner decision, 2026-12-04).** A queued change is due at its queueing claim plus `slack_ms` plus `loosen_delay_ms`. A claim may lag the clock by up to `slack_ms` and never lead it (ADR-083, for any granularity), so claim plus slack is never before the clock of the block that queued the change, and an apply's claim is never ahead of its own block's clock: at least `loosen_delay_ms` of chain time passes between the two blocks. The slack is the one in force when the change is queued: the config's `slack_ms` for `SetEngineParams`, `SetSlack` (the old slack, when the change widens it) and `SetPauseLevel`, and for `SetCollateral` the `slack_ms` of the observe context the config sends with `Configure`, which is the config's own and is what the `Observe` that follows checks the claim against. The first build made a change due at claim plus delay, so the wait was only at least the delay less the slack, and with `loosen_delay_ms <= slack_ms` a change could be queued and applied in one block; that is no longer possible (`a_delay_within_the_slack_still_waits_the_whole_delay`, `a_collateral_delay_within_the_slack_still_waits_the_whole_delay`). A change queued with a claim at the clock waits up to `slack_ms` longer than the delay. Raising `loosen_delay_ms` afterwards applies at once and clears a change queued at the config; a queued collateral change keeps its due time.
- **Slot clearing (owner decision, 2026-12-04: accepted as built).** A change that applies at once clears the slot of its actor, with two exceptions: a message that changes nothing but the reference price keeps a queued change, and so does a no-op (a resend of the current values). Any real tightening clears it (spec §3.8: "a tightening-only change also clears it"). For the pause level the slot is cleared only when the level actually changes: raising it clears a queued change; resending the current level keeps it. Reason: a no-op or a price-only message changes nothing the slot guards, so keeping the slot gives the admin nothing, and clearing on every message would make each price update cancel a queued change (`apply_keeps_the_current_ref_price`, `changes_nothing_but_the_ref_price`).
- **A shortfall booked while a collateral change is queued carries the queued change forward** (`CollateralExt::with_shortfall` keeps `pending_change`).
- **Three fields are delayed both ways where the spec gives a direction; five reference-feed limits follow the spec (owner decision, 2026-12-04).** The first build delayed eight such fields in both directions. Kept: `max_oracle_age_ms`, `twap_min_obs` and `band_lo_bps` wait the delay on any change. A shorter `max_oracle_age_ms` or a larger `twap_min_obs` can make the TWAP unavailable while the feed is valid and drop the bid's anchor, and no other instant route to that was found, so the rule closes a real gap at the cost of two instant tightening levers. For `band_lo_bps` the spec says raising tightens, but a higher lower edge raises the payout floor; delayed both ways is the one choice that is safe under either reading. Reverted to the spec's directions: `ref_oracle_max_age_ms`, `ref_conf_bps`, `ref_clamp_bps` and `ref_sanity_hi_bps` tighten when lowered, `ref_sanity_lo_bps` when raised; a tightening of them is instant again and a loosening waits. They had been delayed because each can pin the reference price to the admin price at once. The exempt reference price already gives a key holder that lever (next point), so delaying the five bought nothing and cost five instant tightening levers.
- **The reference price is an instant lever: accepted risk (owner decision, 2026-12-04).** `protocol_token_ref_price` is exempt both ways. Each `SetEngineParams` may move it by at most the ADR-031 step ([old / 2, 2 · old]). That bound is per transaction and gives no bound in time: a price-only message reads no clock, so N consecutive transactions move the price by up to 2^N with no wait. After a few steps the oracle reading is outside the sanity window and the system auctions price from the admin's number. What limits the damage is the size of each auction: `max_mint_per_auction` per debt auction, the mint bucket when it is on (the recommended preset leaves it off) and `surplus_lot` per surplus auction. The exemption stays and no engine change bounds the drift. Considered and not taken: an anchor price that only a queued change may move, with instant steps kept inside a band around it (16 more bytes of `ConfigState` on the `Liquidate` path).
- **Presets.** `EngineExtArgs::recommended()` keeps the E9 values and sets `loosen_delay_ms` 86_400_000, `mint_bucket_period_ms` 86_400_000 and `mint_bucket_cap` 0; `recommended_for(max_mint_per_auction)` sets the cap to `4 * max_mint_per_auction`.
- **No grants and no events.** None of the new messages debits a token, so none carries a grant (ADR-084); `ParamChangeQueued` is not emitted (see ADR-080).
- **Frozen paths.** `EngineParamsArgs` and `CollateralArgs` are in the frozen `programs/auction_engine/core/src/args.rs`; the classification only reads them.

**Trade-offs**
- A legitimate loosening takes `loosen_delay_ms` (recommended one day), up to `slack_ms` more when its claim is at the clock, and one more transaction by anyone. `max_oracle_age_ms`, `twap_min_obs` and `band_lo_bps` have no instant tightening; the pause level is the instant brake.
- Not covered: a key holder can raise `loosen_delay_ms` at once (up to 604_800_000 ms; a raise is a tightening), which slows every honest loosening, and can move the reference price at once within the per-transaction step (above).
- The admin can cancel but not shorten a queued change; the watch is by reading the slot (`docs/architecture/security-checklist.md`, "Admin key (ADR-081)").
- Cycles: queueing and cancelling are small rows; `ApplyPending` costs 210,792 (engine), 347,076 (pause level) and 377,058 (collateral), the last two because they run the Observe block (`v04/CYCLES.md`). The spec's "< 3 % of cap" for `ApplyPending` does not hold for those two; budgets were set by the Plan 13 margin rule.
- Local 0.4 state from before Plan 12 does not decode (appended fields); recreate it, tags unchanged.

**Evidence**
- `v04/engine_core/src/classify_tests.rs`: `classification_covers_every_field`; `v04/engine_core/src/pending.rs`: `decide_applies_tightening_and_zero_delay`, `a_lagging_claim_still_waits_the_whole_delay`, `due_refuses_before_eta`, `only_a_ref_price_step_is_no_change`.
- `v04/harness/tests/delayed_loosening.rs`: `tightening_applies_at_once`, `loosening_waits_the_delay`, `apply_before_eta_is_refused`, `apply_is_permissionless_after_eta`, `cancel_is_admin_only`, `a_new_change_replaces_the_pending_one`, `ref_price_step_is_exempt`, `apply_respects_the_system_auction_lock`, `legacy_delay_zero_is_instant`, `lowering_the_pause_level_is_delayed`, `raising_the_pause_level_clears_a_pending_lower`, `resending_the_current_pause_level_keeps_a_queued_change`, `apply_pending_claim_ahead_of_the_clock_is_refused`, `a_delay_within_the_slack_still_waits_the_whole_delay`.
- `v04/harness/tests/delayed_collateral.rs`: `collateral_loosening_waits_the_delay`, `collateral_tightening_applies_at_once`, `unpausing_the_type_is_delayed`, `apply_revalidates_against_the_current_global_cap`, `cancel_collateral_pending`, `collateral_pending_only_from_its_config`, `a_collateral_delay_within_the_slack_still_waits_the_whole_delay`.
- `v04/sdk/tests/pending_plans.rs` (the plans), `v04/harness/tests/cycles_plan12.rs` (the cycle rows).
- Live: the tier2 e2e has a delay step (`v04/sdk/examples/tier2/delay.rs`, expected output `delay ok:`). It passed on a standalone sequencer on 2026-12-06: the queued lowering of the pause level was refused before it was due (6080) and applied 16 blocks after it was queued.

**Status**
Built (Plan 12). The owner decided the open points on 2026-12-04: the wait is at least the delay, three fields stay delayed both ways and five return to the spec's directions, the slot-clearing rule stands as built, the reference-price exemption is an accepted risk, and the `Liquidate` budget is raised (ADR-080, Status). Not yet run for Plan 12: the full workspace test and the live end-to-end run. Not merged: the work is on a branch.

---

## ADR-086: Private Holdings Widen Two Token Checks: a Debit From the Recorded Owner, a Credit at a Seed-Authorised Receiver

**Context**
The private bid (`docs/specs/2026-12-07-private-bid-design.md`, §5.2) keeps a bidder's balance in a private holding: the token program's private PDA bound to the existing holding seed, `H = for_private_pda(T, holding_seed(owner, definition), npk, vpk)`, with the existing `Holding { owner, definition, balance }` state (`docs/spikes/S11.md`). The guest cannot derive `H` (the address takes the holder's keys), so `TokenMsg::TransferHeld` (index 9) and `DebitAction::TransferTo` (action 3) name both holdings by address, and the two checks that used to re-derive a holding are wider:
- **Debit.** A holding accepts `Debit` from the re-derived owner `(o, T)` (ADR-057, ADR-062), or from the owner its own state records (`is_recorded_owner` in `v04/programs/methods/guest/src/bin/token.rs`).
- **Credit.** A holding accepts `Credit` at the re-derived holding, or at any receiver the delivery authorises (`receive_credit`).
A theft or an inflation would come through one of these two. This ADR states what an attacker controls at each, why each is safe, and what the tests attack. Amounts are public in this design: at the shield, the deshield, the bid and the reshield.

**Options**
- (A) **The holding on the owner's own account**: the token state at the private owner's actor `(P, T)`. A credit there needs authorisation over a regular private account, which no seed grants and which `P`'s key gives only to the root of `P`'s own transaction (LEZ v0.4.1 `lee/state_machine/core/src/execution_state.rs`, `root_grants`, lines 1125-1157). A shield paid by a public account, and the reshield paid by the one-time account, could never credit it; and `(P, T)` would stop being the stateless proxy ADR-062 relies on.
- (B) **Asynchronous credits**: the token sends `Credit` async and the holder claims it in a later proof of its own (`ProvingInput.claims`; S11, R14-4). A third party could then pay a private holding, but a transfer would no longer settle in one transaction, every credit path and the engine's payouts would change, and the SDK would track unclaimed credits. The flow does not need it.
- (C) **The token's private PDA on the holding seed, named by address** (chosen): the existing state and seed, two widened checks, and `TransferHeld`.

**Decision**
(C).
- **The debit check, what an attacker controls.** Which holding a `TransferHeld` debits (`from_holding`, any address), the definition, the amount and the recipient; in a proof, which private witnesses it includes (including one handed to it, with that holding's nullifier key) and how each of its own private senders is presented: as itself or as `X.blinded(k)` for a factor `k` it picks (`execution_state.rs`, `presented`, lines 1372-1385). It does not control the program of a sender (`from_own_program` is the state machine's), a holding's state, or the authorisation of `(X, T)` at the proxy.
- **Why the debit check holds.** To pass `is_recorded_owner`, `from` must be an actor of the token program at the account the holding records, and the holding must record the message's definition. The token sends `Debit` only from `forward_debit_at`, which first asserts `is_authorized()` at `(X, T)`: `X`'s signature, `X`'s authorisation key in the proof, or a seed grant of the program that owns `X`. A prover presents its own sender only as itself or as an alias of itself, so matching a recorded owner `o` takes being `o` with its authorisation, or holding the authorisation of a `P` and a `k` with `P.blinded(k) == o`. A private holding also needs its witness in the proof, which carries its nullifier key: spending one takes both the owner's authorisation and the holding's key.
- **Why the stored owner can be trusted where the address cannot be re-derived.** Only the token program writes the state of a token actor, and in it only `receive_credit` creates a holding: at the re-derived holding, or at a receiver the credit's seed authorises, recording the credit's `owner`. That seed is `holding_seed(owner, definition)` of the same message (next point), so a holding's recorded owner and definition are always those of the seed its address is bound to. `load_holding` refuses any later credit or debit naming another owner or definition (`token: WrongHolding`), and `debit` and `receive_credit` change only the balance. An empty receiver records nobody: a holding never credited cannot be debited (`token: NotHoldingOwner`).
- **The credit check, what an attacker controls.** The receiver (`to_holding`, any address), `to`, the definition, an amount up to what its own debit allows, which witnesses a proof includes (a PDA witness carries the binding it claims), and root messages signed by keys it holds.
- **Why authorisation of a credit's receiver can only come from the holding seed.** On LEZ v0.4.1 a delivery carries exactly the grants its sender attaches, plus a seed grant (`execution_state.rs`, `authorize`, lines 1553-1599): a public receiver is granted when it is the sender program's PDA for one of the message's seeds; a private receiver when its witness is bound to the sender program and one of those seeds (`private_seed_grant`, lines 1645-1653). A signature authorises the root call only. After `token: ForeignCredit` the sender is the token program, which sends `Credit` only from `credit_at`: no attached grant, and exactly the seed `holding_seed(to, definition)` of the message's own owner and definition. That seed authorises the public PDA it derives (the re-derived holding) or a private PDA bound to it, which is `to`'s private holding of that definition under some key set; that private holding can be credited only by a proof that carries its witness (S11, R14-4). `credit_at` must never attach a grant: the widened check admits any authorised receiver, and is safe only because a credit's sole authorisation is that seed. A credit at any other receiver is refused `token: WrongHolding`; a root `Credit` whose receiver its signer authorises gets past that and is refused `token: ForeignCredit`.
- **A payment to itself is refused at the holding too.** The proxy refuses `to` equal to its own account (`token: SelfTransfer`), but a holding may record an alias of that account, the reshield's target `P.blinded(k)`, which the proxy cannot recognise. A `TransferHeld` from such a holding to `to = P.blinded(k)`, naming the same holding, passed both checks and settled as a debit and a credit of the same balance (no inflation: the credit runs on the debit's staged state, `execution_state.rs` lines 1410-1436). `debit` now also refuses `TransferTo` whose `to` is the owner the sender presented, with the same refusal.
- **A named holding of another owner is refused, never credited to its owner.** The public `Transfer` credits exactly `to`'s holding: it cannot name another, and a credit that reaches a holding recording another owner is refused (`load_holding`, `token: WrongHolding`; `credit_to_a_mismatched_holding_reverts`). `TransferHeld` keeps that: a credit naming `to` at a holding of `c` is refused, first because `to`'s seed does not authorise `c`'s holding, then by the recorded owner if it has state. It never credits `c`.
- **What a shield shows publicly.** The payer and its public holding, the definition, the amount, and the `to` owner and named holding as written in the message: `P` and `H` themselves unless the shield names an owner alias and a holding alias (S11, Q-A, ruling R14-1). The holding's balance after the shield is in its encrypted note.
- **What a deshield shows publicly.** The recipient's public holding and its new balance, the definition, the amount, and a credit whose sender is the holding presented as `H.blinded(factor)`; no public signer. Not shown: `P`, `H`, the owner alias, and the holding's remaining balance (S11, Q-A and finding 4).

**Trade-offs**
- A payer can shield to `owner = victim` under the payer's own keys. The victim holds the authorisation and the payer the holding's key, so neither can spend it alone: the payer's own money is stuck.
- A third party cannot pay a private holding (S11, R14-4); the engine's payouts to private recipients would need option (B).
- A top-up to the same owner alias repeats the alias and links the two shields (S11, Q-A); the SDK shields each time to a fresh alias.
- The holding-side `SelfTransfer` refuses any `TransferTo` whose `to` is the owner the holding records, so it also refuses a transfer between two holdings recorded to the same owner id, as the public proxy refuses a transfer to its own account. The flow never needs one: each reshield records a fresh owner alias.
- Refusal texts: a root `Credit` whose signer authorises its receiver now reports `token: ForeignCredit` where it reported `token: WrongHolding`; a `TransferHeld` from a holding to its own recorded owner reports `token: SelfTransfer` from the holding.
- The debit check adds a decode of the holding on the recorded-owner path and the holding-side `SelfTransfer` comparison on `TransferTo`; their cycles are measured with the rest of the token change.

**Evidence**
All proofs are dev-mode receipts (`RISC0_DEV_MODE=1`): the circuit and the guests execute and settlement runs, no real proof is made or verified.
- `v04/harness/tests/private_holdings_guards.rs`: `a_credit_to_an_address_that_is_not_a_holding_is_refused`, `a_credit_authorised_by_another_owners_holding_seed_is_refused`, `transfer_held_into_another_owners_holding_is_refused`, `only_the_recorded_owner_debits_a_private_holding`, `a_holding_of_another_definition_cannot_be_debited_as_this_one`, `a_debit_from_outside_the_token_program_is_refused`, `transfer_held_to_its_own_holding_is_refused`, `an_uninitialised_private_pda_cannot_be_debited`, `a_credit_with_an_authorisation_the_token_did_not_grant_is_refused`, `a_credit_carries_only_its_holding_seed`, and the property `supply_is_conserved_across_the_boundary` (public transfers, shields, deshields and reshields over two owners; after every step the public balances plus the decrypted private balances equal the supply; 8 random sequences of up to 6 steps, kept small because every private step is a proof). With the receiver check, the recorded-owner check, `ForeignCredit` and both `SelfTransfer` checks removed from the guest, every refusal test but one fails; `transfer_held_into_another_owners_holding_is_refused` still passes, refused by `load_holding`'s recorded owner, the second check on that path. Against the token before the holding-side `SelfTransfer`, `transfer_held_to_its_own_holding_is_refused` failed on the alias case.
- `v04/harness/tests/private_holdings.rs`: shield, top-up, deshield, reshield, `a_reshielded_alias_holding_can_be_spent`, replay and spent-state refusals, sequencing, an old proof settling, overdraft refusals.
- `docs/spikes/S11.md` (shape, blinded targets, R14-4); LEZ v0.4.1 source as cited above.

**Status**
Accepted (Plan 14)

---

## ADR-087: A Private Bid Is Three Steps Around a One-Time Public Account (Closes D13-1)

**Context**
D13-1 (ADR-083) asked how a private bidder can bid at all on LEZ v0.4.1. A private transaction that reads the clock is valid only while the rounded value it read is unchanged (S10, step 4), and the engine's time claim needs that read. Proving takes far longer than the engine's bounds let the reading stand still: `slack_ms <= MAX_SLACK_MS` (300,000) allows a granularity of at most 300,001 ms, and the proving time used as a stand-in was 938,200 ms (measured on the v0.2.4 engine). So one private transaction cannot reach the engine's `Bid`. The owner approved the design on 2026-12-07 (`docs/specs/2026-12-07-private-bid-design.md`).

**Options** (spec §4)
- (A) Record that private bidding is not supported at today's proving time. Rejected by the owner.
- (B) Raise the slack cap so the clock reading can stand still for a proof. One engine change, but it loosens feed age, the loosening delay and every time claim of such a deployment, and a proof that starts near a rounding boundary still fails. Rejected.
- (C1) One private transaction with a new two-phase bid (a private commitment, then a public settlement). It needs a new engine message, new auction state and a rule for a commitment that is never settled. Not needed: C2 hides the same things (which private owner funded the bid, and who holds the collateral afterwards) with no engine logic.
- (C2) Three steps around a one-time public account. Chosen.

**Decision**
(C2). The engine's logic does not change; the work is in the token (ADR-086) and the SDK.
- **The flow.** (1) Deshield from the bidder's private holding to the public holding of a one-time account `F`: the stablecoin for the bid, and native token for fees. (2) An ordinary public `Bid`, signed and paid by `F`, with a fresh time claim. (3) Reshield everything `F` holds (collateral won, stablecoin not spent, native balance left) to private holdings. No proof reads the clock, so the slack and the clock granularity need no special setting: `recommended_clock_granularity` returns 1 for every slack, `MAX_SLACK_MS` is unchanged, and the stairstep preset is no longer tied to a proving time (ADR-079 amended). If the bid is refused, the reshield still runs and returns the funds.
- **The reshield target (S11, R14-1).** Each reshield goes to the bidder's own key set under a fresh owner alias and a fresh holding alias; a shield can name its target by blinded aliases (confirmed by a dev-mode test). The flow returns a receipt per reshielded holding. The receipt is what spending that holding later needs. The saved flow state, the plans and the receipts all link the one-time account to the bidder, so they are secrets.
- **Fees (S11, R14-2).** Deshield is two transactions (fee money in the native token, and the stablecoin), in either order, sequenced because both spend the bidder's private account, each paying its fee inside the proof. One transaction carrying both settles in the in-process state machine only by spending its fee transfer on the one-time account, which, from the LEZ source, a sequencer's classifier would refuse; not run. A second one-transaction route, an over-reserved in-proof fee refunded to the one-time account, is known from the source only and has not been tried.
- **Limits of the token (S11, R14-3, R14-4).** A one-account deshield is refused by the token. A third party cannot pay a private holding with the current token (from source).

**Trade-offs**
- Amounts and timing are public: an observer can match a deshield to a bid by amount and time. Not visible: which private owner funded the one-time account, and who holds the collateral afterwards.
- Three steps and five to six transactions instead of one.
- The saved flow state must survive a crash and be kept secret.
- A known limit: if a reshield is reported as not landed but lands later, its receipt is recorded only if the one-time account's balance of that asset then reads zero, so dust sent to the account at that moment can lose the receipt. Without the receipt, or a saved state holding the aliases, the holding cannot be spent: the funds are stuck.

**Evidence**
All with dev-mode proofs, in-process (`RISC0_DEV_MODE=1`): the circuit and the guests execute and settlement runs, no real proof is made or verified.
- Harness suites `private_probe`, `private_holdings`, `private_holdings_guards` (ADR-086).
- SDK suites `private_plans` and `private_bid`: the whole flow against a liquidated position (filled; refused with the funds returned; resumed from saved bytes; a fresh time claim after the clock moved past the slack; the one-time account paying its own fees).
- `docs/spikes/S11.md`; LEZ v0.4.1 source as cited there.
- Built, not yet run: the driver that proves and sends from the SDK (`sdk::session::private`), the `private` example and the `private` stage of `v04/scripts/e2e.sh`, which runs in risc0 dev mode by default (`E2E_PROOFS=dev`; `E2E_PROOFS=real` makes real proofs).
- Not yet shown: a real proof and its proving time; a live sequencer (fee pricing, tips, refunds, the classifier, whether the one-time account ends empty once refunds exist, and the wallet rescan finding the reshielded notes).

**Status**
Accepted 2026-12-07 (Plan 14). Closes D13-1. Amends ADR-079 and ADR-083. Its steps, fees and receipts are amended by ADR-093 (upstream's token).

---

## ADR-088: On a Public Chain a Transaction Lands at Depth, and a Timed Instruction Is Resent Only When Its Claim Explains the Revert

**Context**
The 0.4 SDK session was written against a standalone sequencer: one block producer, 15 s blocks, keys derived from a run tag, and the first block that lists a transaction taken as its block. Plan 15 runs the same examples on the public LEZ v0.4.1 testnet, where none of that holds. Blocks are about 60 s apart with gaps of several minutes (S12), anyone can read the chain, and on 2026-12-15 the endpoint served block 18432 with our final `Bid` applied, later replaced that block by an empty one, and included the bid again in block 18441, where it reverted: its time claim, read about 14:13Z, was by then older than the 300,000 ms slack. The `ClaimLeftover` sent on the strength of the first sighting reverted in the same block. Both were charged their whole gas limit (refund 0). The example had reported the bid as applied and a total fee that was not what the payer was charged. A receipt holds only success and the fee, so the reason for a revert is not on chain.

**Options**
- (A) Keep the first sighting and repair by hand after each run. Rejected: the example acts on what it believes (it sent `ClaimLeftover`), so a wrong sighting costs a second fee and leaves a wrong record.
- (B) Wait for the node's own finality (`bedrock_status`). Rejected for a run in progress: on 2026-12-18 every block from the head to 300 behind was `Pending` and only blocks about 1,000 behind were `Finalized`, hours behind the head. It is usable afterwards to check a finished run.
- (C) Wait until the transaction's block is a set number of blocks behind the head and still the same. Chosen.
- For a timed instruction that reverts: (R1) never resend, the owner decides; (R2) resend whenever a fresh simulation passes; (R3) resend only when the chain shows the claim was refused. R3 chosen. R2 would repeat a revert whose cause the simulation does not see, and each repeat is charged.

**Decision**
- **Session settings for a public chain (R15-2, R15-3).** On a non-loopback sequencer signer keys are `sha256(secret || "{tag}/{label}")` with a 32-byte secret from the file `SESSION_SECRET_FILE` names; the tag alone is refused there, and loopback keeps the earlier derivation. `INCLUSION_TIMEOUT_S` sets the wait for inclusion (default 180; the testnet script sets 900).
- **Slack and timing (R15-4, R4-1).** The script takes `SLACK_MS` from the largest block gap its probe sampled plus 60,000, capped at the engine's 300,000, and refuses to send above a 240,000 gap unless `--allow-slow-blocks` is given (the owner's decision of 2026-12-12 for the public run). Tier 2 timing scales with the median gap.
- **Resume (R15-5).** A deploy is recorded as soon as it lands and is never repeated; a stage that failed is run again under a new tag, as a fresh engine instance on the same programs.
- **Confirmation at depth.** A sent transaction counts as landed when its block is `CONFIRM_DEPTH` blocks behind the head and the read that finds it so deep shows the same block, block hash and outcome as the read before (`sdk::depth`, `sdk::landing`). A changed sighting starts the wait again, at most 8 times. During the wait a failed read, or an index naming a block the node does not return, is a look that showed nothing. `INCLUSION_TIMEOUT_S` then bounds each stretch without progress, where progress is the sighting changing or the head rising above every head read since. The session default is 0 (a standalone sequencer; local e2e unchanged), the script sets 16, the most allowed is 64.
- **Resending a timed instruction.** When a `Liquidate` or `Bid` settles as reverted, the session reads the time of the block before the one that reverted it, which is what the engine read as the clock, and applies the engine's own `check_claim` to the claim it sent. Only if that refuses the claim is the instruction built again with a fresh claim and sent, at most `TIMED_RESENDS` times (default 0, script 2, most 4). The resend is simulated first like every send. Every transaction sent is recorded with the fee charged, reverted ones included (`sdk::resend`, `Live::run_timed`).

**Trade-offs**
- Every transaction of a public run waits 16 more blocks, about 16 minutes each at 60 s blocks. A slice of 20 transactions takes hours.
- 16 is a margin, not a bound. It is above the longest stretch of empty blocks seen on 2026-12-15 (13), on the reading that a replacement happens when one producer's stretch gives way to the next. That reading is not established, and how deep a replacement can reach was not measured: a read-only watch of the newest 40 blocks on 2026-12-19 saw four blocks replaced in its first 40 minutes, at depths 0 and 1. A replacement deeper than the setting would still be taken as landed.
- A resend costs a second fee on top of the reverted transaction's whole gas limit. A revert that the claim does not explain still stops the stage.
- The block before the reverting one is taken as the engine's reading from the LEZ source (the sequencer ends each block with a clock transaction carrying the block's time); it was not checked against a recorded revert on chain.
- Resending covers the slice stage only. The timed instructions of the system and tier2 stages and the private bid stop on a revert as before.

**Evidence**
- The 2026-12-15 run read back from the chain on 2026-12-18 and again on 2026-12-19 (`getTransactionReceipt`): `Bid` (final) `4ddd547a...` and `ClaimLeftover` `a374ac8f...` both `success=false` in block 18441; `Bid` (partial) `d1928132...` applied in block 18430.
- Unit tests of the decisions, without a sequencer: `sdk::depth`, `sdk::landing` (a scripted chain and paused time), `sdk::resend`, and the settings in `sdk::session::settings`.
- The script's own tests (`v04/scripts/tests/testnet_test.sh`, stub wallet and cargo): the depth default, its check, its change on a resume, and the resend setting passed to the stage.
- Not run: any wait at depth or any resend against a sequencer, local or public. Nothing was sent to the public testnet after 2026-12-15 14:26Z.

Added 2026-12-19, after the decision: (1) the assumption that a transaction in block B reads the clock block B-1 wrote was checked on the public testnet, read-only (`v04/scripts/clock-check.py`): the clock account holds the head block's id and header timestamp, and in blocks 18430 and 18441 the clock write is the last transaction, after ours. (2) The resend loop runs against a scripted chain in unit tests (`sdk/src/session/timed.rs`, 8 tests). (3) Three transactions were sent to the public testnet with `CONFIRM_DEPTH=16` to finish the auction of 2026-12-15 (blocks 22813, 22831, 22848); each waited its 16 blocks and none was replaced or reverted, so the wait at depth ran live on its ordinary path and the resend has still not been exercised on a chain.

**Status**
Proposed 2026-12-19 (Plan 15, after the 2026-12-15 run). The session settings, slack and resume rules are as ruled in Plan 15 (R15-2 to R15-5); confirmation at depth and the resend rule await the owner's review.

---

## ADR-089: On the Upstream 0.4 Stablecoin the Auction Engine Uses Upstream's Token and Prices From Upstream's Oracle (Amends ADR-028, ADR-070 to ADR-072 and ADR-074 on That Host)

**Context**
Plan 16 runs the 0.4 auction engine against a patched instance of the upstream LEZ 0.4 stablecoin (`logos-blockchain/lez-programs`, pinned in `patches/stablecoin-v04/UPSTREAM`) in place of the mock host. Spike S13 found that the hooks are the small part: the auction engine is built on our token and our oracle, and upstream's stablecoin on upstream's token and a time-weighted (TWAP) oracle. Spike S14 measured the token moves on upstream's token and read what upstream's oracle can supply. Two decisions were left to the owner: which token the auction engine uses (D16-7) and which oracle and health rule decide a liquidation (D16-8).

**Options**
- Token: (a) the auction engine speaks upstream's token; (b) keep our token and bridge through a wrapped-asset program, one more hop per transfer and a new trust point; (c) patch the stablecoin onto our token, which changes every token call upstream makes.
- Auction price: (P1) read the oracle the stablecoin is configured with; (P2) keep our own oracle for the auction price next to upstream's, which keeps the Tier 2 defences and gives the host and the engine two different prices for one asset.
- Health (may a position be seized): (H1) upstream's own rule; (H2) the mock host's rule on a market price.

**Decision**
The owner decided on 2026-12-19: (a), P1 and H1.
- **Token.** Custody, bids, payouts and burns use upstream's token messages. A holding is one account's whole token state, is paid at its own address, and must be initialised before it is credited.
- **Auction price.** The engine reads `ReadPrice` at the oracle actor named in the stablecoin's parameters (`market_price_oracle_id`, `market_price_oracle_program_id`) and converts the Q64.64 reply to RAY. This keeps ADR-028's rule, one oracle for the host and the engine, with upstream's oracle in place of ours.
- **Health.** The stablecoin decides whether a position may be seized, by its own invariant inverted: a seizure is refused while `collateral x ONE^3 >= normalized_debt x accumulator x redemption_price x minimum_ratio`, with the accumulator and the redemption price projected to the clock's time.

**What is lost on this host, stated plainly**
- **The confidence check (ADR-071).** Upstream's `confidence_interval` is set to 0 when the price account is created and is never written. The engine's confidence bound and its high-edge valuation still run and can never refuse or change anything. A wide or uncertain market is not detected.
- **The spot-against-average breaker and `min(spot, TWAP)` (ADR-072).** `ReadPrice` returns a price that is already a time-weighted average; the spot tick cannot be read by another program. The breaker has nothing to compare, and a bid is anchored to one number only. A sudden move is seen only as fast as upstream's averaging window lets it through.
- **The engine's own price window (ADR-070, ADR-074).** The 8-slot ring would average values that are already averages, and its window, spacing and minimum-observation rules would repeat upstream's. On this host the ring is not a second, independent defence. What protects the price is upstream's averaging and its tick clamp, which we do not control and have not tested.
- **What "stale" means.** The timestamp is the clock time of the last `PublishPrice`, not of a trade. A fresh timestamp can carry an old price if the source has not moved, and a stale one means nobody published. Publishing is a root-only message, so the engine cannot refresh the price inside its own transaction; a keeper must publish in an earlier one. Max age, the pause clock and the grace period (ADR-075) keep working on that timestamp.
- **The redemption price does not follow the market.** Upstream's health rule does not use the market price at all. It uses the redemption price, which moves only through the controller's rate (`run_controller_tick`), and against the gap: while the coin's market price in collateral is above the redemption price, the redemption price drifts down. (Corrected 2026-12-23: this entry first said it moves toward the market.) After a fast fall in the collateral's price, a position can be under water at the market price while the stablecoin still counts it as healthy and refuses its seizure. Liquidations on this host therefore start later than they would under the mock host's market-price rule, or do not start at all while the gap stays, and if they start, the auction prices the collateral from the market oracle within the band around the redemption price, so in a large gap bids can stop. The market price may already be far below what the redemption price implied. The gap is a loss the system carries. A second, smaller lag: the stored `redemption_price_at_last_update` is only correct after projection to the current time, so the hook must project it and the engine must not use the stored number as it stands.

**Trade-offs**
- One oracle and one health rule, both the stablecoin's own: the engine cannot seize a position the stablecoin considers healthy, and cannot price from a market the stablecoin does not trust.
- Three Tier 2 defences are inert on this host. They remain in the code and work on a host whose oracle reports a spot price and a confidence value (the mock host and our oracle, where their tests run).
- Every cycle budget is measured again. The private bid (ADR-086, ADR-087) changes: one account per asset, each private target initialised first (which shows the asset publicly), and two transactions per reshielded asset. ADR-086's widened checks are not needed on upstream's token.
- The engine's image changes, so every deployed instance and recorded image id of the 0.4 engine is replaced.

**Evidence**
- S13 (`docs/spikes/S13.md`): the health rule and the vault, read in upstream's source at the pin; a throwaway seizure measured at 141,506 cycles.
- S14 (`docs/spikes/S14.md`): two transfers on upstream's token in 78,856 cycles; a credit visible later in the same transaction; a payment burnt in the transaction it arrived in. One dev-mode test, no chain.
- The health rule and the controller were read again on 2026-12-19 at the pin (`programs/stablecoin/core/src/collateralization.rs`, `core/src/controller.rs`, `src/oracle.rs`).
- Not run: everything about the oracle (S14 part 3 is reading only), any private transfer on upstream's token, the engine built against either, anything on a sequencer.

**Status**
Accepted 2026-12-19 (owner's decision; closes D16-7 and D16-8). A note raising the confidence value, a readable spot price and the lag with upstream is drafted, kept outside this repository, and has not been sent.

---

## ADR-090: The Engine Pays Exact Amounts From Its Vaults; a Donation to a Vault Stays There (Amends ADR-033)

**Context**
ADR-033 made the terminal payouts of the 0.4 engine sweeps: a bid that emptied the lot, `ClaimLeftover` and the surplus close each sent our token's `Sweep { definition, to, at_least }`, which moves a holding's whole balance and refuses a balance below `at_least`. A donation to a vault was therefore paid to whoever the sweep paid. ADR-089 moves the engine to upstream's token, which has `Transfer { to, amount }` and no message that moves a whole balance. The engine must not depend on a message its token will not have. This change is made while the engine is still on our token, so that the later change of token is mechanical (plan item T5-7).

**Options**
- (A) Keep the sweeps by reading the vault's balance first and transferring what was read. Rejected for the auction vault: a read costs a reply and a `Proceed` step in every emptying bid and every claim, to pay out tokens the books do not know.
- (B) Transfer exactly the amount on the engine's books. Chosen.

**Decision**
- A bid that empties the lot transfers exactly `collateral_out` from the auction vault, as every other bid does. The two branches are one.
- `ClaimLeftover` transfers exactly `leftover_claimable − leftover_claimed`.
- The surplus close is unchanged in effect. It already reads the surplus vault's balance before it pays, and it now transfers exactly the balance it read, so the whole balance still returns to the buffer and is booked in `total_surplus_returned`.
- A vault that holds less than the booked amount fails the transfer and the transaction reverts, as the sweep's `at_least` did.
- The engine no longer builds a `Sweep` (`engine/token.rs`). `TokenMsg::Sweep` stays in our token program, and the mock host still uses it for its own seizure.
- ADR-033 is amended in its first two clauses only. `settle_debt` still burns from the buffer's read balance, `settle_empty` still moves nothing, and balances are still compared with `>=` only.

**Trade-offs**
- Tokens sent to an auction vault by mistake are not recoverable through the engine. No message pays them out: the bid and the claim pay booked amounts, and a second claim fails with `NothingToClaim`. This includes a donation made to a host vault before the seizure, which arrives in the auction vault unbooked. It is the donor's loss and changes no booked number.
- The surplus vault is the exception, because its close reads the balance first. A donation made after the close stays there like any other.
- A settled auction's vault is no longer known to be empty. The R6 invariant was already a floor (the vault holds at least what the books say is still owed), so it did not change.
- The engine's image changes.

**Evidence**
- `v04/harness/tests/bid.rs`: `lot_emptying_final_bid_pays_the_booked_lot_leaves_a_donation_and_books_the_shortfall`, `a_lot_emptying_bid_pays_the_booked_lot_to_the_named_account_and_leaves_a_donation` and `claim_leftover_only_by_the_owner_once_pays_the_booked_leftover_and_leaves_a_donation` donate 7 to the vault and find the recipient paid the booked amount and 7 left in the vault. Their new assertions failed against the sweeping engine before the change.
- `v04/harness/tests/surplus.rs`: `donation_to_a_future_surplus_vault_is_returned_and_booked`, unchanged, still finds the whole balance returned.
- Run on 2026-12-20 in dev mode, on our token: all 44 harness test targets and all 12 SDK test targets pass, and clippy reports nothing.
- Not run: anything on upstream's token or on a sequencer.

**Status**
Accepted 2026-12-20 (Plan 16, T5-7). Amends ADR-033.

---

## ADR-091: The Engine Runs on Upstream's Token: Payments Are Pulled Into an Engine Holding and Burnt There

**Context**
ADR-089 chose upstream's token. On it a holding is the token actor `(account, T)` itself and holds one definition. Four of its rules shape the engine:
- A holding must be initialised (`InitializeHolding`, authorised by the holding) before it can be credited. A credit to an uninitialised holding, or to a holding of another definition, is refused.
- `Burn { amount }` names no definition. It burns whatever the holding it is sent to holds.
- A transfer's credit is an asynchronous message. It is delivered inside the transaction only if the transaction declares the recipient; otherwise the transaction fails with the debit rolled back.
- `NewDefinition` writes the first holding only if that holding is empty and authorises the message. A PDA seed authorises only the actor a message is addressed to, so the engine cannot authorise a holding it merely names.

**Options**
- (A) Burn a payment where it is, at the payer's holding, as the engine did on our token. Rejected: the payer names the holding, so a bidder could have a worthless token burnt in place of the stablecoin.
- (B) Pull the payment into an engine holding initialised for the expected definition, then burn there under the engine's seed. Chosen.

**Decision**
- A stablecoin payment (a bid's debt and penalty parts, the payment of a debt take) is transferred from the payer's holding to the config's buffer `(pda(E, ["BUFFER", K]), T)`. What must be destroyed is then burnt at the buffer under the BUFFER seed. The penalty part stays in the buffer, as before.
- A protocol-token payment (a surplus take) is transferred to a new holding, the protocol sink `(pda(E, ["PSINK", K]), T)`, and burnt there under the PSINK seed.
- The engine never sends `Burn` to a holding a caller named. The token refuses a credit of any other definition to the buffer or the sink, so a wrong token fails the transfer.
- Every handler that credits an engine holding also sends that holding a synchronous message: the burn that follows, or a no-op `InitializeHolding` when nothing is burnt (a bid with no debt part, the surplus close returning to the buffer). The transaction must therefore declare the holding, and a refused credit fails the whole transaction.
- The engine initialises its own holdings under its seeds: the buffer and the sink at `Init`, the auction vault in `Liquidate` before the host is asked to seize, the surplus vault at `StartSurplus`.
- Users name holding accounts. `bidder` and `taker` are the paying holdings and sign. `collateral_to`, `to`, `coin_to` and `protocol_to` receive and must already be holdings of the right definition. The keeper's reward goes to the account that signed `Liquidate`, which must be a collateral holding.
- The protocol token's first holding is the genesis recipient's own token actor. The recipient signs `Init` and the engine lends exactly that grant to the definition's creation, so the engine never holds the starting supply (owner's decision, 2026-12-20). With no genesis the first holding is the admin's own token actor, with supply 0 (owner's decision, 2026-12-20).
- The protocol token's mint authority is the config's account. The engine mints by a message to `(K, T)` under the CONFIG seed; only the debt auction's path reaches it.
- `Init` refuses a token program that is the engine or the host's program (`WrongAccount("token")`).
- Balance reads accept an empty state as 0 and a holding of exactly the expected definition; anything else fails with the caller's error.
- Mock host only: its mint authority for the stablecoin is one PDA per params actor, `pda(H, ["MINT", params])`. A single shared authority would let anyone create a second params actor naming the real stablecoin and mint it.

**Trade-offs**
- With no genesis, `(admin, T)` becomes a permanent empty protocol-token holding. One account cannot be the admin of two configs on the same token, and an admin whose account already holds a token is refused at `Init`.
- Every recipient must initialise a holding before it can be paid. A payout to an uninitialised or undeclared account fails the transaction; nothing is parked.
- A payment to a vault that does not exist yet is refused, where our token would have created the holding.
- A bid costs one more token message when it has a debt part (transfer, then burn) and `Liquidate` gains the vault's initialisation.
- The mock host seizes by an exact transfer, so a donation to a host vault stays in the host vault.
- The private bid (Plan 14) is not ported: its five SDK tests are ignored until it is rebuilt on upstream's token.
- Every engine image id changes.

**Evidence**
- `v04/harness/tests/upstream_token.rs`: a `Burn` at a holding of another definition succeeds (the reason for option B); a transfer to an undeclared recipient fails with the debit rolled back; a second `InitializeHolding` is a no-op; `NewDefinition` with an unsigned holding is refused.
- `v04/harness/tests/token_flip.rs` (14 tests) covers the pulls, burns and pins, both `Init` cases without a genesis, and the surplus, debt, `SettleDebt` and `CheckSolvency` paths with balance and supply assertions.
- `v04/harness/tests/mock_host_token.rs`: `a_second_params_actor_cannot_mint_the_real_stablecoin` minted before the per-params authority and is refused after it. `v04/harness/tests/init_host.rs`: the two refused token programs.
- Cycle budgets were not changed and all hold: `Liquidate` 994,686 (worst measured state 1,044,351) against 1,100,000; partial bid 506,307 against 520,000; final bid 637,439 against 720,000; `TakeDebt` with the bucket on 405,345 against 420,000.
- `v04/harness/tests/token_custody.rs` (15 tests, added after an independent review of the tests): an engine holding named as the payer (the buffer, the sink, a vault) is refused by the token ("sender holding must authorize the transfer"); a penalty-only bid and a surplus close that do not declare the buffer are refused; a vault account funded before the engine initialises it cannot be paid and is still initialised; a junk-token bid against a buffer that holds penalties burns none of them. All 15 passed on their first run: they pin behaviour the engine already had.
- `v04/sdk/tests/builder`: `undeclared_fresh_recipient_is_caught_in_simulation` pins a limit of simulation. An undeclared payer or buffer, and a declared but uninitialised recipient, are caught. An undeclared recipient passes simulation and fails only at settlement (`UnboundAsyncDestination`).
- Run on 2026-12-21 in dev mode: all 48 harness test targets pass (385 tests, none ignored); `engine_core` 156 and `mock_host_core` 18 unit tests pass; the SDK passes with 106 tests and with the `session` feature 151, the 5 private-bid tests ignored in both; clippy reports nothing; all ten guest ELFs are within the deploy limits (engine 914,500 bytes).
- Not run: the private bid, the SDK examples (`examples/system.rs` and the private modules still assume our token), `v04/scripts/e2e.sh`, real proofs, anything on a sequencer.

**Status**
Accepted 2026-12-21 (Plan 16, T5 step 3). Builds on ADR-089 and ADR-090.

---

## ADR-092: A Config Names Its Host Kind; on Upstream's Stablecoin the Engine Reads the Stablecoin's State and Its Oracle, and Asks the Position to Be Seized

**Context**
ADR-089 decided that against upstream's 0.4 stablecoin the engine prices from the stablecoin's oracle and leaves the health judgement to the stablecoin. ADR-091 moved the engine to upstream's token, still against the mock host. This step (Plan 16, T5 step 5) makes the engine speak to the patched stablecoin itself (`patches/stablecoin-v04`, pin `1bcbaa2`): its state read, its price read, its `LiquidatePosition` (hook 2) and its freeze (hook 3). The mock host stays, because every existing test and the Tier 2 defences run on it.

The plan listed seven decisions for the owner (D1 to D7). Each was built at a default so the work could proceed. On 2026-12-22 the owner ruled on D1, D2 (the remedy for M2) and D4; those three are marked below as ruled, with what was built, and the section "The owner's rulings of 2026-12-22" gives the detail. On 2026-12-23 the owner ruled on the other four, D3, D5, D6 and D7; the section "The owner's rulings of 2026-12-23" says what changed. D3 and D7 changed code that had first shipped the other way. An independent security review of the two commits of this step (`8da1b44`, `fe38ec2`) found nothing critical or high; its findings are recorded here as M1, M2 and L1 to L5.

**Options**
- How the engine knows its host: (A) one engine image per host; (B) one image, and a config that records its host kind at `Init` for its life. Chosen: (B). `HostKind { Mock, UpstreamStablecoin }` is the last field of `Init` and of the config.
- Where the tests against the real stablecoin live: see D1.

**Decision**
- **Host kind.** `Init` records the kind and is refused unless the host and the oracle answer as that kind. Every host call (state read, price read, seizure, freeze) branches on the kind in one guest module (`engine/host.rs`); the byte formats of upstream's messages and replies are mirrored in `engine_core::upstream`, so the guest does not depend on upstream's crates.
- **Reads.** At each observation the engine sends the stablecoin `ReadState` and the oracle the standard `ReadPrice`. From the stablecoin's reply it takes the token definition, the oracle the stablecoin names, the redemption price and its rate, and whether new debt is frozen. (Until 2026-12-23 it also took the stability-fee accumulator; see D3.) The host is asked first; a price that arrives before the host's reply is refused (`HostMismatch`). The price reply names its pair. The engine accepts the pair in either order, converts the `Q64.64` number to RAY collateral per coin (inverting when the pair is quoted the other way), and refuses any other pair.
- **The accumulator is not read (since 2026-12-23).** As first built, the engine carried two bounds on the stability-fee accumulator from the observation to the seizure, because the stablecoin accrues at its own clock reading inside the seizure and the engine cannot know that value. D3 removed the need: the stablecoin converts the limits after it has accrued.
- **Redemption projection.** The engine's price is the market price clamped to a band around the redemption price `R`. A lower `R` gives a lower or equal price, which sells collateral for more coins: the side that favours the protocol and the position's owner. The stored `R` is projected to the conservative end of the clock window: to `now_ms` while the rate is one or more, to `now_ms + slack_ms` while it is below one. The engine's `R` only prices; whether a position may be seized is judged by the stablecoin at its own clock.
- **The clock is the chain's clock (review L2).** The projection above assumes that the config's clock is the clock the stablecoin reads. Upstream reads `clock_core::clock_actor()`, unrounded. On this kind `Init` now refuses any other clock (`WrongAccount("clock")`); the constant is mirrored in `engine_core::upstream::clock()` and compared with `clock_core` in `engine_core`'s own tests, which CI runs. The config's clock granularity does not matter to the argument: by the claim rule (`now_ms <= r` and `r + (g - 1) <= now_ms + slack`) the true time lies in `[now_ms, now_ms + slack]` for any granularity `g`.
- **D1, ruled 2026-12-22: no fork and no copied code; CI makes the patched stablecoin itself.** The tests against the real stablecoin live in `v04/upstream_host_tests`, a crate excluded from the `v04` workspace that builds the stablecoin from a clone. `v04/scripts/upstream-host-tests.sh <clone>` first proves the clone is the pin plus the four patches and fails otherwise. As first built CI had no clone and did not run this crate. Since the ruling a second job of the `v04` workflow (`upstream-host`) fetches the one commit pinned in `patches/stablecoin-v04/UPSTREAM` from upstream's public repository, applies the four patches (`v04/scripts/fetch-patched-stablecoin.sh`) and runs that script. When this was written the workflow had not run on GitHub. Update 2026-12-23: the job is on `main` since PR #28 and passes there (run 51177148284). (Update, 2026-12-22: pushed in PR #28. The job first ran green on `main` at f1163c7, `v04` run 51177148284.)
- **D2, ruled 2026-12-22: the engine keeps its oracle until its own admin accepts the stablecoin's new one.** If the stablecoin's state names another oracle than the config's, the observation is refused (`OracleMismatch`), as first built. Nothing switches by itself. The engine's admin ends the halt with `AcceptHostOracle` (remedy (a) of M2, built on 2026-12-22; see the rulings section).
- **D3, ruled 2026-12-23: the stablecoin converts the seizure limits.** Hook 2 takes `max_debt` and `min_remainder` in debt with the fees included, the unit the engine and the mock host already use. The stablecoin converts both after its accrual, the most rounded down and the least rounded up. A part is therefore never worth more than the chunk, except for the widening described under M1. As first built (PR #28) the engine converted them; see the rulings section.
- **D4, ruled 2026-12-22: measure longer gaps first, then the owner sets the budget.** The transactions are measured and printed (`v04/CYCLES.md`, the sections of 2026-12-21 and 2026-12-22). The measurement was done, a budget was proposed, and the owner set it the same day: 2,600,000 for `Liquidate` and 1,500,000 for `ObserveFeed`, asserted in `cycles_upstream.rs`. Bids on this kind have no budget.
- **D5, ruled 2026-12-23, as built: a collateral type cannot claim a defence this kind does not have.** `SetCollateral` on this kind refuses (`InvalidConfig`) a nonzero `oracle_scale`, the ring (`twap_window_ms`), the spot-against-average breaker (`max_spot_twap_dev_bps`) and stale-feed bids (`stale_bid_max_age_ms`). The grace period, the health cap and chunked liquidation stay allowed.
- **D6, ruled 2026-12-23, as built: the health cap keeps the market price.** No code changed.
- **D7, ruled 2026-12-23: the reference oracle for the protocol token may answer in Logos's standard price format, or in our oracle's format, on both kinds.** The config says which (`ref_scale`). As first built only our format was read.
- **Pin bounds on this kind (review L4).** `feed_min_raw` and `feed_max_raw` are compared with the price as the engine reads it: RAY, collateral per coin, after the pair's order is resolved. They are not the oracle's raw `Q64.64` number, and for a pair quoted the other way the oracle's largest answer is the smallest reading. They stay usable; the unit is documented at `OracleBounds` in the SDK and pinned by a test.
- **One stablecoin per program.** The stablecoin's engine account, its token definition and its surplus holding sit at fixed seeds under the stablecoin's program. One program id is one stablecoin; "another instance" is another program id, with another image at another account. The engine names the stablecoin by that actor and derives the position's address as `(owner, stablecoin program)`.
- **SDK.** `sdk::upstream` derives the stablecoin's four addresses and the four actors a seizure touches on its side: the position, its vault, the stablecoin's token definition and its surplus holding. The last two are needed because the stablecoin accrues fees before it judges the position and mints them through an asynchronous message. The other plans declare the same actors on both kinds.

**What the security review found, and what was done**
- **M1, the stablecoin applies its own debt floor after the engine's.** Confirmed in upstream's source (`stablecoin/src/liquidate.rs`, `parts_above_the_floor`): when the remainder a partial seizure would leave is under `minimum_debt_amount` (nominal debt), the whole position is taken. The engine does not read that floor. The review proposed giving the engine the larger of the two floors. That was not done, because it does not change the outcome: the stablecoin applies both floors whatever the engine sends, and the engine cannot tell that a position will be widened without reading the position, which it does not. In the chunk rule a larger floor would only refuse chunks that are valid. What bounds the widening is the same check that bounds it on the mock host (ADR-078): the quote of the seized amount is checked against the room, and a seizure over it is refused whole (`CapacityExhausted`). So on this kind one seizure is at most the chunk plus a remainder smaller than the larger of the engine's `debt_floor` and the stablecoin's `minimum_debt_amount`, and never more than the room. An operator should set `debt_floor` to at least the stablecoin's floor and size caps with that much slack. Both outcomes are pinned against the real stablecoin.
- **L1, a part whose collateral share floors to zero is also the whole position.** Confirmed (`stablecoin/core/src/liquidation.rs`, `seize_parts`). The engine-side effect is the same widening, bounded the same way. Pinned by calling upstream's function directly. It was not produced on a chain: it needs a position with almost no collateral per unit of debt, which the stablecoin's own health rule does not let a test open.
- **L2**: fixed, above. **L4**: documented and pinned, above.
- **M2, a new trust assumption beyond ADR-089: the stablecoin's admin can halt this config's auctions.** This is D2 as built and was not changed. After the stablecoin's admin sends `SetMarketPriceOracle`, every observation by this config is refused. No position is liquidated, live auctions take no bids, and their collateral stays in the engine's vaults until the stablecoin's admin points back. When this was reviewed the engine had no message that changes its oracle (`AcceptHostOracle` below came from it); a permanent change means a new config and a new binding. Separately, when the stablecoin's admin unbinds the config (`SetLiquidationEngine`), liquidations stop and a `CheckSolvency` that needs to freeze reverts, because the stablecoin refuses the freeze from an engine it does not name. Two remedies were put to the owner: (a) a message only the engine's admin may send that reads the stablecoin again, re-pins `config.oracle` and pushes it to the collateral types; (b) on this kind, follow the oracle the stablecoin names at each observation, which is what ADR-089's text describes, and which lets the stablecoin's admin choose the auction's price source at any time. The owner chose (a) on 2026-12-22 and it is built (`AcceptHostOracle`, below). The halt itself remains: between the stablecoin's change and the engine admin's acceptance nothing is liquidated and no bid is taken. The unbinding half of M2 is unchanged and has no remedy in the engine.
- **L3, what `Init` proves about the host.** On this kind `Init` proves that the host actor answers `ReadState` with an engine state whose token definition is the one named, that the oracle it names is the one named, that the oracle answers the standard price read, and that the clock is the chain's. It does not prove that the stablecoin has bound this config as its liquidation engine (the binding lies after the part of the state the engine decodes), nor that the oracle prices the right pair (the pair is checked at each observation, against a collateral type that does not exist yet at `Init`). A hostile program named as the host can only harm the config that named it: it has no authority over another config's vaults. An operator, and the SDK's user, should check the binding before relying on a config; until the stablecoin's admin binds it, every `Liquidate` fails.
- **L5, the byte mirrors are pinned outside CI.** `engine_core::upstream` repeats upstream's layouts and arithmetic. The tests that compare them with upstream's own types (`upstream_pins.rs`) are in the excluded crate. If the pin moves, only the `upstream-host` job notices. The one exception is the clock actor, compared in CI.

**The owner's rulings of 2026-12-22, and what was built**
- **D2 / M2: `AcceptHostOracle { salt, oracle }` (message 52), a root at the admin's proxy.** The config checks its admin, refuses on the mock kind (`InvalidConfig`: that kind's ring and breaker hold prices of the oracle named at `Init`), writes `oracle` as its price oracle with both of `Init`'s reads pending, and sends them. The oracle must answer the standard price read with a price, and the stablecoin's state must name exactly that oracle, the config's stablecoin definition and its token program; `Proceed` refuses a read that never completed. The recorded collateral actor gets `OracleUpdate { oracle }` (message 53), which it accepts only from its own config and which writes `ctx.oracle`. Three properties follow. The engine never follows the stablecoin by itself. The engine's admin cannot choose a price source alone: the only oracle that passes is the one the stablecoin already names. It is still a new power for the two admins together: an acceptance changes the price source of auctions already running and of collateral already in the vaults, which making a new config could not do. And it changes only the oracle: the test compares the whole config and the whole collateral state before and after.
- **It applies at once, with no `loosen_delay_ms`.** ADR-081 delays a change that loosens. This one has no looser or tighter side to choose (one oracle passes) and a delay would only prolong the halt it ends. This is a choice of this build, not something the owner was asked: a delay would give bidders and keepers notice that the price source is about to change. The stablecoin's own change gives that notice on chain already, because the config is halted from that moment.
- **Reviewed on 2026-12-22** (a read of the diff; no critical or high finding; the admin check, the oracle check, "only the oracle changes" and the mock-kind refusal were confirmed from the code). Two things it found are limits recorded here and in `THREAT_MODEL.md`: the engine's admin cannot pause before accepting, because `SetPauseLevel` ends in an observation that the halt refuses; and, when this was written, no test moved the clock across a halt. `long_halt.rs` now does (four tests, local run 2026-12-22): the first bid after the acceptance is charged the halted time up to `max_oracle_age_ms` past the last price seen before the halt, plus the age of the new oracle's price, and never more than the schedule's largest discount. With the test defaults a 6-hour halt takes the auction to its largest discount (11,111 collateral for 10,000 coins against 10,204 at the start); with a maximum age of 10 minutes the same halt is charged 10 minutes (10,392). The engine was not changed; `THREAT_MODEL.md` has the figures and what they mean. Guidance recorded there: on this kind a collateral type's `max_oracle_age_ms` should be shorter than its auction schedule, which caps what a halt can cost; `SetCollateral` does not enforce it.
- **What it does not do.** It does not check that the new oracle prices the right pair (as at `Init`, the pair is checked at each observation: a wrong pair leaves the config halted with `OracleMismatch` and the admin can accept again once the stablecoin names a right one). It does not reset the collateral type's feed state: the pause clock and the grace period carry over, so if the feed was paused the next valid observation ends the pause as it would have on the old oracle. On this kind there is no price history to carry (D5). It is not available on the mock kind.
- **SDK.** `sdk::plan_accept_host_oracle` declares the proxy, the config, the oracle, the host and the recorded collateral actor. After it applies, a `Deployment` loaded again names the new oracle.
- **D1: CI makes the patched stablecoin.** `v04/scripts/fetch-patched-stablecoin.sh <new directory>` reads the repository and the commit from `patches/stablecoin-v04/UPSTREAM`, fetches that one commit (a shallow fetch by id), checks it is the pin and applies the series with `git am`. `upstream-host-tests.sh` gained `--update-shallow` on the fetch it makes from the clone, so it reads a shallow clone without a warning. The `upstream-host` job in `.github/workflows/v04.yml` runs the fetch, the tests in dev mode, and then `cargo fmt --check` and clippy on the crate. It is a separate job because a second target directory with upstream's guests would not fit beside the workspace's on one runner. Limits: the job needs upstream's repository to stay public and to keep serving the pinned commit; if the pin moves, `UPSTREAM` and the patches move together and this job is what notices a layout change in the byte mirrors (L5).
- **D4: the measurement.** Gaps of 3, 7 and 30 days, and a constructed worst case, are in `v04/CYCLES.md` (section of 2026-12-22). In short: the cost stops at a seven-day window, so 7 and 30 days cost the same (`Liquidate` 1,489,975); it follows the bits of the elapsed time, at about 10,380 cycles a step in the engine; and a redemption rate that is not one adds a second compounding that no earlier row contained. The costliest case built is `Liquidate` 2,425,378 and `ObserveFeed` 1,409,386. Proposed and then set by the owner: 2,600,000 and 1,500,000. A bid at the costliest gaps was estimated (about 1.67 and 1.81 million), not measured.
- **Evidence for these three, all in dev mode on one machine on 2026-12-22.** `oracle_change.rs` (7 tests against the real stablecoin): the admin accepts and observations resume; only the oracle changes; a config without a collateral type accepts too; an oracle the stablecoin does not name is refused, whether the stablecoin changed its oracle or not; a new oracle that answers no price is refused; only the engine's admin accepts, and `OracleUpdate` only from the config; with an auction running and a second position unhealthy, the bid and the liquidation are refused before the acceptance and go through after it without the stablecoin pointing back. `the_sdk_s_acceptance_plan_follows_the_real_stablecoin_s_new_oracle` (`sdk_plans.rs`). In CI's workspace: `the_mock_kind_takes_no_new_oracle` (harness), `only_the_upstream_kind_accepts_a_new_oracle`, `oracle_update_accepts_only_its_config` and the two message layout tests (`engine_core`), and the plan's shape (`sdk/tests/slack_plan.rs`). The fetch script: `v04/scripts/tests/stablecoin_fetch_test.sh` (8 cases, no network), and one real run against upstream's repository whose result had the same tree as the local patched clone. The full local run on the final tree is recorded in `OVERNIGHT.md`.
- **The runs owed on 2026-12-21 were made on 2026-12-22 at `5654d25`, before any of this was written:** all 28 SDK test targets passed (14 plain, 14 with `session`; 113 and 163 tests, the 5 private-bid tests ignored in each), and the 62 tests of the excluded crate passed again in 7 targets.

**The owner's rulings of 2026-12-23, and what was built**
- **D3: the stablecoin converts.** The owner asked for a benchmark before choosing. It ran both ways side by side on the real programs (dev mode, one machine, 2026-12-23) and compared every seizure with an independent rule in unbounded integers.

  | | Engine converts (as first built) | Stablecoin converts (now) |
  |---|---|---|
  | Hard cases that match the exact rule | 38 of 49 | 51 of 51 |
  | A part worth more than the limit | never | never |
  | `ObserveFeed`, a day after the last accrual | 665,242 | 249,273 |
  | `Liquidate`, whole position, a day after | 1,530,934 | 1,106,868 |
  | Costliest `Liquidate` built | 2,425,133 | 1,846,133 |

  The totals differ because the two versions take a different number of steps through the same positions. The cycle figures are the benchmark's own runs; `v04/CYCLES.md` has the ones on this tree. The cases were picked to be hard, so 38 of 49 is not a failure rate for ordinary liquidations. The misses were on the safe side: a slightly smaller part, dust left on a very large position, or a whole position taken where a remainder just over the floor could have stayed. The first way also breaks without an error if the stablecoin changes how fees compound. With its compounding window changed from 7 to 30 days, the engine took 41,785 against a limit of 40,000, and the stablecoin took 40,000.
- **What D3 changed.** In patch 0002, `stablecoin_core::liquidation::normalized_limits` converts both limits at the accrued accumulator, called from `parts_above_the_floor`. A `max_debt` under one unit of normalized debt is refused (`a liquidation seizes some debt`). The message layout is the same; only the unit of the two numbers changed. It matches the stablecoin's own repay and generate messages, which also take amounts with the fees included. In the engine the accumulator bounds are gone from `HostView`, from the pending observation and from `LiqCtx`, along with the arithmetic behind them. The engine still projects the redemption price.
- **The two sides must match.** An engine from before this change against the new patch, or the reverse, would use the wrong unit, and nothing on chain can tell. Against the old patch the new engine takes too much, by the fee multiplier. In the repository the pair is guarded three ways: `upstream-host-tests.sh` runs only against the pin plus the patches of the same checkout; `the_stablecoin_takes_the_seizure_limits_with_the_fees_included` (`upstream_pins.rs`) calls `normalized_limits`, so it does not compile against the old patch; and `chunks_stay_within_the_limit_when_the_accumulator_is_above_one` fails for either wrong pair. All three were tried with the wrong pairs on 2026-12-23. A deployment has no such guard (`THREAT_MODEL.md`).
- **The fallback, if Logos will not take the conversion.** The hook is a proposal to Logos. If Logos takes it in normalized debt instead, the engine must convert again. The benchmark has a third version for that, in which the engine projects the accumulator only for a liquidation in chunks. It keeps most of the saving (`ObserveFeed` 252,174, a whole `Liquidate` 1,118,353, but 1,543,812 for a chunk) and the accuracy of the first way. It is not in this repository.
- **D5: refuse the setup.** The reason is the owner's: nobody should think they are protected when they are not. Nothing changed in the code. `the_upstream_kind_refuses_the_ring_the_breaker_stale_bids_and_a_scale` (`engine_core`) covers each refused setting alone, and `set_collateral_refuses_what_this_kind_cannot_honour` covers the ring preset and the scale on the real stablecoin.
- **D6: keep the market price.** Also tested before choosing: the health cap from the engine's price (as built), from the redemption price, and no cap. 33 on-chain cases for each and random price paths in simulation, 2026-12-23. In a 17 % crash just before the seizure, lots sold within 48 hours were 100, 78 and 100 % for bidders who need 1 %, and 94, 58 and 96 % for bidders who need 4 %. In a calm market with one patient bidder the borrower gave up 5.3, 5.3 and 11.1 % of what the bidder paid. The built version was the best overall. The bidders' margins are assumptions, not measurements.
  - **Set `health_floor_bps` above the margin bidders need.** It matters more than the choice above. With a floor of 500 and bidders who need more than about 5.3 %, a barely unsafe lot does not sell in a calm market. In the simulation a floor of 700 covered 6 % and 800 covered 8 %.
  - **A limit all three share.** The engine's price is held within `band_hi_bps` of the redemption price. With a band top of 1.1 and a largest discount of 10 %, no bid pays once the market price (collateral per coin) is about 22 % above the redemption price, and the lot waits until the market comes back. It stayed unsold for 12 hours at 30 % on chain under all three. A band top of 1.3 moves that point to about 44 % by the same arithmetic (43 % in simulation for bidders who need 1 %; not run on chain). No setting was changed.
- **D7: the protocol token's price in Logos's format too.** `ref_scale` in the engine parameters gets a third value, 2 (`REF_SCALE_STANDARD`), beside 0 (our oracle, RAY) and 1 (our oracle, `Q64.64`). With 2 the accounting sends the reference oracle the standard `ReadPrice` and reads the standard `PriceReply`, the same code path as the collateral's price on the stablecoin. The reply names its pair. The engine takes the protocol token against the stablecoin in either order and converts to stablecoin per protocol token. No message or state layout changed, and it works on both host kinds.
  - **What protects the price is unchanged.** The reading must pass the feed checks (age, confidence, bounds) and sit inside the sanity window around the admin's price, and then it moves the price by at most `ref_clamp_bps` (20 % by default). A reply that is not a price, names another pair, or is zero, too large, stale or too wide leaves the admin's price in use, as for our format.
  - **What still fails the operation.** A named oracle that does not answer at all, or that does not understand the format asked for, fails `StartSurplus`, `StartDebt` and `CheckSolvency`, and so the freeze, until the admin repairs the setting. This was already true for our format (ADR-061). The repair can wait `loosen_delay_ms`, and `ref_scale` is locked while a system auction is live. An admin should check that the oracle answers in the named format before setting it. The engine does not check it.
  - **SDK.** A plan cannot compute a standard oracle's answer off chain, so it cannot tell whether that price lets an auction start. It declares the new auction in every case, so a start the chain accepts goes through (`a_start_priced_by_a_standard_oracle_declares_its_auction`, `v04/sdk/tests/builder/system.rs`).
- **Evidence for these rulings, all in dev mode on one machine on 2026-12-23.** The crate against the real stablecoin passes with the new patches (77 tests in 10 targets). D7: `v04/harness/tests/ref_standard.rs` (5 tests: a price quoted either way round moves the start within 20 %; wrong pair, zero, huge, stale and unreadable prices fall back to the admin's; a silent feed and a reply from another actor are refused; a feed can be switched between the formats while idle), two unit tests in `engine_core`, and `a_surplus_auction_is_priced_by_the_real_twap_oracle` (`ref_twap.rs`), which prices a surplus auction with Logos's own TWAP oracle program at the pinned commit. A separate AI review of the diff found no fault in the engine or the stablecoin and one in the SDK, fixed before this was merged: a debt auction that only the oracle's price lets start was planned without its auction actor. D3 in the patches: `stablecoin_core` 102 and `stablecoin_program` 334 unit tests, and 8 liquidation integration tests. Costs are in `v04/CYCLES.md` (section of 2026-12-23).
- **Not run for these rulings:** a sequencer, a real proof, the TWAP oracle as the collateral's price source, the raised floor and the wider band on chain, and upstream's other test targets.

**What is lost on this host (ADR-089, restated)**
The confidence check, the spot-against-average breaker with `min(spot, TWAP)`, and the engine's own price window are not available: upstream's oracle reports no confidence and one already-averaged price. "Stale" means nobody published, not that nobody traded. The health rule uses the redemption price, which does not follow the market, so liquidations start later than under a market-price rule or not at all (ADR-089, corrected 2026-12-23). D5 makes the first three explicit: a collateral type on this kind cannot be configured with them.

**Trade-offs**
- One engine image serves both hosts. Each observation on the mock kind pays for the branch; see Evidence.
- The engine trusts the stablecoin's state reply for the definition, the oracle and the redemption price, and trusts the stablecoin's admin not to move the binding (M2). Moving the oracle halts the config until the engine's admin accepts it; the engine's admin must then be reachable for the config to recover.
- The seizure's size is bounded by the room, not by the chunk alone (M1).
- The tests of everything upstream-facing were outside CI as first built (D1, L5). Since PR #28 the `upstream-host` job runs them.
- A `Liquidate` on this kind costs between about 1.02 and 1.85 million cycles depending on the millisecond and on whether the redemption rate is moving, against about 1.0 million on the mock kind and a budget of 2.6 million (D4). Before D3's change it was 1.04 to 2.43 million.
- The exact size of a seizure now rests on a conversion in the stablecoin, so the engine and the stablecoin must be deployed as a matching pair (D3).
- The engine's image id changes again.

**Evidence**
This list is the record of 2026-12-21, before the rulings. Where it speaks of accumulator bounds or gives cycle figures on the upstream kind, D3's change replaced them.
- All tests named here that touch the real stablecoin are in `v04/upstream_host_tests/tests/` and were run on 2026-12-21 in dev mode through `v04/scripts/upstream-host-tests.sh` against the clone verified as the pin plus four patches: 62 tests in 7 targets, all passed. CI did not run them then; since PR #28 the `upstream-host` job does.
- Reads and refusals: `host_kind.rs` (17 tests): `Init` against the real stablecoin; `Init` refused for another definition, token program, oracle, clock, kind, or a position named as the host; a price read the same in either pair order; another pair, a reply that is not a price, a silent source and a reply from an actor that was not asked, each refused; a stale price; the oracle changed by the stablecoin's admin; the sanity window following the projected redemption price; the D5 refusals.
- Seizure and freeze: `host_kind_liquidate.rs` (13 tests): a healthy position is not seized; an unhealthy one is seized into an auction; an unbound stablecoin refuses; the fee mint's actors must be declared; chunks stay within the limit with the accumulator above one; a report from another actor is refused; a position of another stablecoin program is not liquidated; bids complete the auction and the owner claims; a booked shortfall freezes new debt at the stablecoin.
- The clock (L2): `init_naming_another_clock_is_refused` failed before the change ("the transaction applied") and passes after it. `the_upstream_kind_takes_only_the_chain_s_clock` and `the_clock_is_the_chain_s_clock_actor` (`engine_core`, run by CI) did not compile before the change and pass after it.
- The floors (M1, L1): `a_remainder_under_the_stablecoin_s_own_floor_is_seized_with_the_chunk` (engine floor 100, stablecoin floor 10,000, chunk 50,000: a debt of 59,000 is seized whole, a debt of 65,000 leaves 15,000); `a_widened_seizure_over_the_room_is_refused_whole` (`CapacityExhausted`, nothing moved, and the next position's chunk still fits). `a_part_whose_collateral_floors_to_zero_is_the_whole_position` calls upstream's `seize_parts`. These passed on their first run: they pin behaviour the engine already had.
- Pin bounds (L4): `the_pin_bounds_are_ray_collateral_per_coin_whichever_way_the_pair_is_quoted`. Passed on its first run; no code changed.
- Unbinding (M2): `a_freeze_from_a_config_the_stablecoin_no_longer_names_reverts`: after the stablecoin's admin binds another actor a bid on the running auction still goes through, a `CheckSolvency` that must freeze reverts, and after the config is bound again it freezes. Passed on its first run.
- Mirrors (L5): `upstream_pins.rs` (13 tests, no chain) compares every mirrored layout, message and calculation with upstream's own types and functions.
- SDK: `sdk_plans.rs` (4 tests): the SDK's four addresses equal upstream's `compute_*_pda` functions; `Init`, `SetCollateral`, `Liquidate`, `ObserveFeed`, a partial and a final `Bid`, `ClaimLeftover` and a freezing `CheckSolvency`, each built by the SDK, pass the SDK's simulation, apply against the real stablecoin and change only declared actors; a liquidation plan without any one of the four host actors is refused once fees have accrued. In CI: `v04/sdk/tests/upstream_plans.rs` (4 tests) and two unit tests in `sdk::upstream` check the three fixed seeds against the values upstream's tests print and the shape of the lists.
- Cycles, whole transactions on this kind, dev mode, in-process (`cycles_upstream.rs`): `Liquidate` 1,039,652 with no fee accrued and 1,530,067 after a day of fees; `ObserveFeed` 260,396 with no time since the stablecoin's last accrual and 665,245 a day after it (the engine projects two compounded rates by repeated squaring, so the cost grows with the logarithm of the elapsed time); partial `Bid` 719,301, final `Bid` 850,528; a freezing `CheckSolvency` 338,923. No budget is asserted for them.
- Cycles on the mock kind: the host kind cost each observation about 4,100 cycles when it was added. Boxing the value the upstream kind carries through an observation (`Option<Box<HostSeen>>`, the same bytes on the wire) removed that: `ObserveFeed` 238,233 to 233,751, partial `Bid` 507,293 to 503,116, `Liquidate` 1,005,000 to 996,089 (Tier 2 rows, `v04/CYCLES.md`). No budget was edited. The worst measured `Liquidate` is 1,047,085 against 1,100,000; the high-price partial `Bid` is 506,302 against 520,000; the least headroom is `TakeDebt (bucket on)`, 407,695 against 420,000.
- Run on 2026-12-21 in dev mode: fmt and clippy (workspace, SDK with `session`, the excluded crate) report nothing; `cargo build --locked -p methods`; `engine_core` 190 and `risk_core` 118 unit tests pass; all 48 harness test targets pass (386 tests, none ignored); the refusal-code catalogue was regenerated. The 62 tests of the excluded crate ran on the final engine image; one line of one of those tests was changed afterwards for clippy and that target was not run again.
- Not completed on 2026-12-21 (completed on 2026-12-22, see the rulings section): the machine's system disk filled during the full SDK run and WSL stopped. Of the SDK only `upstream_plans` (4 tests), the library's unit tests (32) and `authority` (7) are known to pass on this tree; the rest of the SDK suite, plain and with `session`, was not run on it. The guest ELF deploy-limit check was run afterwards on the final build and passes (11 files, engine 945,968 bytes).
- Not run: CI itself; anything on a sequencer; real proofs; upstream's TWAP oracle as the engine's price source (the tests use a probe guest; the real oracle is run only to check that its reply decodes); a position whose seized part's collateral floors to zero, on a chain; the SDK examples and `v04/scripts/e2e.sh`; the private bid.

**Status**
Proposed 2026-12-21 (Plan 16, T5 step 5). On 2026-12-22 the owner ruled on D1 (CI patches the pin itself), D2 and M2 (an engine-admin action accepts the stablecoin's new oracle) and D4 (measure first); all three were merged to `main` in PR #28. The owner also set D4's budget that day. On 2026-12-23 the owner ruled on D3 (the stablecoin converts), D5 (refuse, as built), D6 (keep the market price, as built) and D7 (Logos's format too). Still awaiting the owner: whether this ADR is accepted. Builds on ADR-089 and ADR-091.

---

## ADR-093: The Private Bid on Upstream's Token: the Engine Pays a Private Alias, and Every Proof Pays Its Own Fee (Amends ADR-087 and ADR-089)

**Context**
ADR-091 moved the engine to upstream's token and left the private bid behind: it was built on our own token's private holdings (ADR-086), which upstream's token does not have. ADR-089 expected the port to need one account per asset, each private target initialised first, and two transactions per reshielded asset. On 2026-12-23 the owner decided to make the port before the RFP-014 bid is submitted.

Upstream's token has no private code at all. A holding is the token's state on an account, one definition per account, and LEZ lets a private account hold actor state like a public one. So the question was what the chain allows, not what the token offers. The predictions and the list of what could go wrong were written before anything ran.

**Options**
- (A) Port ADR-087 as ADR-089 described it: the collateral is paid to `F`, then reshielded in two transactions, a public payment and a claim.
- (B) Have the engine pay the collateral straight to an alias of the bidder's private account. LEZ v0.4.1 lets a public transaction pay a private address that has a recovery binding: the credit is published and its owner claims it later. Chosen.
- (C) One private transaction that bids, with no one-time account. It works in a dev-mode test (`a_private_account_bids_in_one_transaction`), but the bid carries a time claim, and the slack is at most five minutes while a real proof takes 10 to 20 minutes on the machine used here. Not chosen now. It becomes possible when a proof is faster than the slack.

**Decision**
(B). Neither the engine nor the token changes. No image id moves.
- **Two private accounts.** `P` holds the stablecoin and the native money, `Q` the collateral. The SDK refuses one key set for both (`TargetIsSource`).
- **The target is read before anything moves.** The engine cannot see what a private account holds. A payout to a `Q` that holds another token could never be claimed, so the flow asks `Q`'s owner first, opens `Q` if it holds nothing, and refuses it if it holds another token (`TargetHoldsAnotherToken`).
- **The alias is bound by the stablecoin deshield.** The transaction that gives `F` its stablecoin also registers the alias the bid will name. So `F` never has funds to bid with while the collateral has nowhere to go.
- **The alias is not declared in the bid.** `plan_private_bid` is `plan_bid` without that one actor. Declared, the payment would be delivered to a public actor that does not exist and the token would refuse it. Undeclared, it is published. If the alias has no binding, settlement refuses the whole bid.
- **Only the auction's own payment is claimed.** Anyone can pay a bound alias. `sdk::private::payout` accepts the collateral, from the auction's vault, to the flow's alias, and nothing else.
- **`P` pays for every proof, inside the proof.** `F` pays only for its own two public transactions, opening its stablecoin holding and the bid. ADR-087 had `F` pay for the token reshields, which left dust sent to `F` stuck once its money had gone home. It can now always be swept.
- **One transaction per reshield.** ADR-089 expected two. The credit to `P`'s alias is promoted into the proof, so the payment and its receipt are one transaction.
- **A receipt is no longer needed to spend.** What came back sits on the bidder's own accounts. The key sets are enough, and losing the saved state after the bid does not lose the collateral.
- **The auction is chosen last.** `FlowState::aim` changes the auction, the limits and the time claim until the bid is sent, never the collateral, the bidder or the payee. Three proofs come before the bid and each takes minutes, so a flow that had to know its auction at the start would reach it late. The live example funds `F` first and liquidates the position afterwards.
- **The live prover pads like the wallet.** Seven private actions and 512-byte notes, as LEZ's wallet sends. Without this a claim would stand out by its size and by an empty filler note.
- **What an old flow becomes.** The saved state has a new tag (`PRVBID03`). A flow saved by the earlier version does not decode.

**What is lost or not better than before**
- Opening `Q` shows the collateral's definition and an alias. Do it long before a bid.
- Everything ADR-087 lists as public stays public: amounts, times, `F`, what it paid. The payout's alias is public too.
- The deshield is still two transactions, and now `F` opens its holding between them. PA2 is still not met as worded.
- A sequencer serves the publication log but not which messages were claimed. The live prover remembers its own claims only, and it reads the log from the start each time it looks.
- An in-proof fee is fixed before the proof is made. If base fees rise while a slow proof is made, the sequencer refuses the transaction and it must be proved again. Nothing moves.
- Someone who uses `Q` for another token in another wallet between the read and the bid loses the payout. The flow trusts the notes it is given.

**Evidence**
- Dev-mode proofs, in-process (`RISC0_DEV_MODE=1`: the circuit and the guests execute and settlement runs, no real proof is made):
  - `v04/harness/tests/private_upstream_token.rs` (15 tests): the token initialised, deshielded, reshielded and claimed by a private account; refused with nothing moved for a recipient with no holding or with another token; a payment that waits at an alias for an account that holds another token cannot be claimed; an alias is bound once; a stranger cannot claim; two proofs of one account do not both settle.
  - `v04/harness/tests/private_bid_engine.rs` (5 tests): the engine pays an alias and the owner claims it; an unbound alias refuses the bid; the one-transaction bid, and the same bid sent too late.
  - `v04/sdk/tests/private_bid` (22 tests): the five tests ignored since ADR-091 run again on this flow. New: a stop before and after every transaction of the flow; dust; a stranger's payment; a late bid; the loss of the saved state; a second claim; an unbound alias; a flow funded before its auction was known.
  - `v04/sdk/tests/private_plans` (31 tests, no chain): the plans, the state machine, and that nothing printed links `F` to the bidder. Thirteen deliberate breakages of the SDK's code were each caught by them.
- Circuit sizes, executor statistics and not proving times: opening a holding and the claim 2,097,152 cycles in 2 segments, the stablecoin deshield 1,114,112 in 2, a reshield 1,048,576 in 1. Padding did not move the claim's.
- Real proofs (`RISC0_DEV_MODE=0`), all accepted by a verifier with dev mode off:
  - In-process, `v04/harness/tests/real_private_proofs.rs`, run by hand on 2026-12-23 on a four-core machine that was also compiling: opening a private holding proved in 1,085 s and a reshield in 1,392 s, about 225 KB each. Its second test, `real_bind_and_claim`, has not been run.
  - The whole flow, `E2E_PROOFS=real v04/scripts/e2e.sh up`, `deploy`, `private`, on 2026-12-24 on the same machine: nine proofs in 2 h 12 min for the stage, 10 to 20 minutes each. The bid landed in the block after the liquidation, paid 100,000 and 51,043 of collateral was claimed privately. The peak was about 9 GB of memory. This run used the engine as it was before the ADR-092 rulings.
- A standalone LEZ v0.4.1 sequencer in dev mode, `v04/scripts/e2e.sh up`, `deploy`, `private`, on 2026-12-24 on a Linux machine with four cores: the bid paid 100,000 and 51,043 of collateral was paid to the alias and claimed; `F` ended empty; each of the six proofs of the flow paid its fee inside itself, about 5.8 to 6.0 million native units at the base fees of `networks/local.json`, of which about 0.65 to 0.69 million was the surplus kept as a tip; a rescan of the wallet from genesis found both private accounts. The first run stopped before the bid because the example's keeper had no collateral holding, a mistake in the example's setup.
- Not run: anything of this on a public testnet or on hosted CI, the flow against the patched stablecoin (the bench uses the mock host). Update: the hosted run is green since (`v04-e2e` run 51681751622 on `main` at `8af3a9c`, started 2026-12-24, dev-mode proofs).

**Status**
Decided by the owner on 2026-12-23 (port before the bid is submitted). Closes Plan 16 step 7. Amends ADR-087 (the steps, the fees, the receipts) and ADR-089 (two transactions per asset is one). ADR-086's private holdings stay in our own token, which the engine no longer uses.

---

## ADR-094: The Private Bid in One Transaction, Proved Before Its Moment (Beside ADR-093's Flow)

**Context**
ADR-093 rejected its option (C), one private transaction that bids, because the bid carries a time claim. The slack is at most five minutes and a real proof took 10 to 20 minutes, so the claim would be stale before the proof was done. That reasoning assumed the claim is the time the proof starts. It does not have to be. The claim is a public argument of the engine's public `Bid`, the engine checks it when the transaction lands, and nothing in the proof reads the clock. So a proof can name a time that has not come yet. On 2026-12-24 the owner asked for work on the private bid's three limits (public testnet, what stays visible, the speed of a proof), and then for this to be built. The predictions were written before the code.

**Options**
- (A) Keep only ADR-093's flow: six proofs, a one-time public account, funds in place before the auction.
- (B) One transaction whose root is the engine's `Bid`, proved for a moment ahead. Chosen, beside (A).
- (C) Hide the amounts as well. The engine is a public program and what it is paid is public. This needs another kind of auction (sealed bids with deposits) or a change in Logos. Not built.

**Decision**
(B), next to ADR-093's flow and not instead of it. RFP-014's privacy rows ask for a deshield to a fresh one-time account, an interaction and a reshield, and the flow is that. Neither the engine nor the token changes. No image id moves.
- **What the transaction is.** The root is `Bid`. The bidder is an alias of `P`, the payee an alias of `Q`, both new for every bid. The same transaction binds the payee's alias, so the engine can pay it. The proof covers one thing: the charge leaving `P`'s private holding.
- **The moment.** `BidArgs::now_ms` is picked ahead. The transaction is good from the first block that reads the clock at or after it until the slack runs out. It is proved on a copy of the public state with the clock at that moment and the last price published then (`session::private::Moment`).
- **Check, then send.** The proof fixes what crosses between the private and the public side, so what the bid pays. Just before the send the same plan runs once more without a proof on the live state, and its crossings must equal the proved ones (`Prover::check_proved`). Too early, too late, a stale price, a settled auction, a rival who left less debt than the bid pays for: nothing is sent and nothing is paid. Only a change in the block that includes the bid can still make it revert, which costs the fee.
- **A proof is something you can keep.** `Prover::prove_at` returns a `Proved` transaction, which can be saved, picked up by another process and sent later. It holds no key. It holds the plan, which links the bid to the bidder, so it is a secret.
- **One proof a bid.** The next bid's proof can also claim what earlier bids won, up to five, which fills the seven private actions every transaction is padded to.
- **The target is still read first.** `DirectBid::new` refuses a `Q` that does not hold the auction's collateral.
- **The fee has room.** It is fixed when the proof is made and base fees can rise until it is sent. The caller prices it at today's fees and adds room; the live example doubles it. The chain keeps the surplus.

**What is lost or not better than before**
- Amounts and times stay public, and so does the auction. What disappears is the one-time account and the four transactions around the bid that an observer could match to it.
- The proof pays exactly what was proved. A bid that would now be charged less has to be proved again. In the flow of ADR-093 the public bid just takes what is left.
- One proved bid waits per private account: a second one would spend the same note.
- A rival sees nothing until the bid is sent, and then only what every public bidder shows.
- A proof made ahead names an old commitment root, which says roughly when it was made.

- The room in the fee is not returned. In the local run the bid carried 21.4 million native units and needed 8.8 million. LEZ v0.4.1 publishes a surplus above one million back to the payer if the proof binds an alias for it, and the next proof could claim that. Not built.

**Evidence**
- `v04/sdk/tests/private_plans/direct.rs` (10 tests, no proof): what is refused before anything moves, what a plan names, how earlier payouts are claimed, that a saved bid finds its payout and no other, and that nothing printed links a bid to its bidder.
- Dev-mode proofs, in-process (`RISC0_DEV_MODE=1`: the circuit and the guests execute and settlement runs, no real proof is made):
  - `v04/harness/tests/private_direct_bid.rs` (5 tests): proved an hour ahead and filled with the price moved; sent too early; an auction emptied meanwhile; a rival's partial bid; the next bid claiming the last one's payout.
  - `v04/sdk/tests/private_bid/direct.rs` (6 tests), from the SDK's plans: the bid and its claim, then everything spent with the key sets alone; one proof a bid; a rival who leaves less than the bid pays for (it reverts, costs the fee, binds nothing, and a new bid for the rest fills); a bid above what is left, proved for what is left; the same random bytes twice; a target that cannot hold the collateral.
- `v04/sdk/src/session/private/proved.rs` (3 unit tests): what a moment changes in the state a proof is made on, and that other bytes are not a saved transaction.
- Circuit sizes, executor statistics and not proving times: the bid 1.77 million user cycles in 2 segments, the claim 1.75 million in 2, a bid that also claims one payout 2.59 million in 3.
- A standalone LEZ v0.4.1 sequencer in dev mode, `v04/scripts/e2e.sh up`, `deploy`, `direct`, on 2026-12-24 on a Linux machine with four cores: two bids, each proved for a moment 90 seconds ahead, refused by the prover's own check while it was early, saved to a file, picked up by a new prover from that file and the key sets, and landed with the head 15 seconds past the moment. They paid 100,000 each and received 51,182 and 51,346 of collateral. The second one's proof claimed the first one's payout. No transaction names the bidder, no two share a bid's alias, and a rescan of the wallet found both accounts.
- The same with real proofs, `E2E_PROOFS=real DIRECT_SECOND_BID=0 v04/scripts/e2e.sh up`, `deploy`, `direct`, dev mode off, on 2026-12-24 on the same machine: six proofs, four to set up the two private accounts, one for the bid, one for its claim. The bid was proved in 28 minutes for a moment 35 minutes ahead, refused by the prover's check while it was early, and landed with the head 15 seconds past the moment. It paid 100,000 and received 54,505, which the last proof claimed (about 33 minutes, with the test suites running beside it). It carried 21.4 million native units of fee and needed 8.8 million. The stage took 3 h 5 min, most of it proving. The peak was about 9.6 GB of memory.
- Proving in smaller pieces, on a prover of our own build: 2^18-cycle segments instead of 2^20 bring the peak down to 3.6 GB. The same bid then took 63 minutes while the machine was shared with the run above, so its time alone was not measured; from the parts that ran alone it should be 35 to 40 minutes.
- Not run: a public testnet, hosted CI, the flow against the patched stablecoin (the bench uses the mock host), and a revert in the block that includes the bid on a sequencer (only in-process). Update: the hosted run is green since (`v04-e2e` run 51681751622 on `main` at `8af3a9c`, started 2026-12-24, dev-mode proofs).

**Status**
Asked for by the owner on 2026-12-24. Amends ADR-093's option (C), which it now builds. ADR-093's flow stays as it is.

---

## ADR-095: The Engine and the Patched Logos Stablecoin Run on a Sequencer, From Examples Outside the Workspace (Builds on ADR-092 to ADR-094)

**Context**
Until now the engine and the patched Logos 0.4 stablecoin had only met inside one process (ADR-092). The end-to-end runs on a sequencer used our mock host. The two differ in ways that matter: a sequencer deploys the programs under accounts of their own, moves the clock by itself, charges fees, and takes a transaction seconds after it was simulated. On 2026-12-26 the owner asked for work on the engine to go on, and this was the first item of the README's next steps. The predictions were written before anything ran.

**Options**
- (A) Teach the SDK's examples a second host kind. The patched stablecoin is not a dependency the `v04` workspace can have, because its commit exists in no public repository (ADR-092, D1).
- (B) Examples in `v04/upstream_host_tests`, the crate that already builds that stablecoin, on the SDK's session. Chosen.
- (C) A script around the wallet. It would build none of the plans the SDK builds, so it would test something else.

**Decision**
(B). The engine, the token, the patches and every deployed image stay as they were.
- **Three examples, four stages.** `logos` is a collateral auction and the freeze, `logos_system` the debt and the surplus auction, `logos_private` either private bid. `v04/scripts/e2e.sh` has a stage for each, and `e2e.sh all` runs them after the mock host's.
- **The private bids run the same code on both hosts.** What the two examples ask of a stablecoin is a trait (`v04/sdk/examples/private/host.rs`), which the mock host and the Logos stablecoin implement. The flow, the checks and the printed lines are shared.
- **Each stage deploys its own stablecoin.** `Initialize` works once per deployment, and it has to be signed by the program's own account, whose key the wallet made when it deployed the program.
- **Figures are compared with the chain.** Fees accrue between the simulation and the block, so no debt is a constant in these examples. Every step reads the state after the transaction and checks the supply, the vaults and the books against each other.
- **The price source is `price_probe`**, the test guest that answers the standard `ReadPrice` with what its signer stored. The Logos averaging oracle is not used for the collateral yet.
- **A CI job of its own**, `logos` in `v04-e2e.yml`, because it builds a second crate and the first job is long already.

**What this does not show**
- A liquidation that a crash causes. This stablecoin judges a position by its redemption price, so the examples make positions unsafe with the admin's minimum ratio. A fall in the market price alone does not open a position (ADR-089).
- The averaged collateral price, a public testnet, and real proofs of a private bid with this stablecoin. The private side of both bids touches the Logos token only, so the circuits are those of the real-proof runs in ADR-093 and ADR-094, but that was not run here.
- A move of the price time stamp for a bid proved ahead. `session::private::Moment` rewrites the time stamp of our own oracle only. On another oracle the last price published before the proof must still be under `max_oracle_age_ms` old at the bid's moment. With a real proof of about 30 minutes and the hour these examples allow, that holds.

**Evidence**
All on 2026-12-26, on one Linux machine with four cores, against a standalone LEZ v0.4.1 sequencer at its usual 15 s blocks. Public transactions carry no proof. For the first two stages the sequencer ran with `RISC0_DEV_MODE=0`, for the private ones in dev mode.
- `logos`: 14 minutes. The liquidation accrued the stability fee first, so the auction carried 3,000,009 of debt for 3,000,000 borrowed. It raised that and a penalty of 300,001 for 3,369,950 of collateral, the keeper held its reward, the vault held the rest, and the owner claimed 5,630,000. A second config without a protocol token then sold a lot that raised 19,604 less than its debt. `CheckSolvency` froze new debt at the stablecoin, a borrower was refused in simulation, and the freeze authority lifted it.
- `logos-system`: 14 minutes. No coin was donated. A shortfall of 19,606 was booked, `CheckSolvency` did not freeze because a protocol token exists, a debt auction burned 500 coin for 325 new protocol tokens, `SettleDebt` paid the other 19,106 from a real penalty, and a surplus auction sold 500 coin for 200 protocol tokens. The protocol supply ended at 10,125, which is 10,000 plus 325 less 200, and the buffer at 280,396.
- `logos-private`: 13 minutes. The bid paid 100,000 and received 102,087, the one-time account ended empty, and a rescan of the wallet found both private accounts.
- `logos-direct`: 15 minutes. Two bids, each proved for a moment 90 seconds ahead, refused by the prover while it was early, and landed. They paid 100,000 each and received 102,365 and 102,692, and the second proof claimed the first payout. No transaction names the bidder.
- All four also passed on a sequencer with 2 s blocks, which is how they were developed.
- Trying to break it: the stablecoin without our patches is refused at the engine's `Init`; a second run of a stage on one sequencer is refused at its first transaction, and one with a new run tag passes; a private bid whose moment comes after the last price is too old is refused with `PriceFeedStale` before anything is sent; a sequencer killed in the middle makes the stage fail. These ran at 2 s blocks.
- The deploy limits: the patched stablecoin is 482,164 bytes in memory and 4 segments to load, against limits of 4 MiB and 8.
- Cycles: `Liquidate` 1,089,858 with a fee to accrue and 1,017,076 without, the partial `Bid` 510,814, the final one 642,146. All are simulated just before the send, and near the in-process rows of `v04/CYCLES.md`.
- The SDK's own `private` and `direct` stages passed again on the mock host after their code moved.
- Not run: hosted CI, a public testnet, real proofs with this stablecoin, the averaging oracle.

**Status**
Asked for by the owner on 2026-12-26. Builds on ADR-092, ADR-093 and ADR-094.

---

## ADR-096: The Collateral Price From Logos's Averaging Oracle: It Works, It Is Late, and It Can Look Fresh After Its Source Stopped (Builds on ADR-089, ADR-092 and ADR-095)

**Context**
Every run with the Logos stablecoin had taken the collateral's price from `price_probe`, a test guest that repeats what its signer stored. Upstream means that price to come from its own averaging oracle (`twap_oracle`), and the engine turns its own average and its spike check off on this host for that reason (ADR-089). On 2026-12-26 the owner asked for the engine to be run with it. The predictions were written before anything ran.

How upstream's oracle works. A source, a key or a program such as a trading pool, reports a spot price. Anyone may record that price into a ring of 2,048 entries, at most once per window / 2,048. Anyone may publish the average of the ring to the price actor, which is refused when the newest entry is older than four of those steps. The published price is stamped with the time of publishing.

**Options**
- (A) Swap the test source for the averaging oracle in every stage. The freeze needs the market at 1.1 within minutes, which an average will not do, and the other stages would only be slower.
- (B) One stage of its own, `logos-average`, and the averaging oracle as a setting for the two private bids. Chosen.

**Decision**
(B). The engine, the token, the patches and every deployed image stay as they were.
- **`logos_average`** is a collateral auction whose price is averaged while it runs. Every published price is compared with the ring on the chain, and every bid with what that price buys at the auction's discount of the moment.
- **The source is a key** that reports prices we made up. A trading pool as the source was not run.
- **`LOGOS_PRICE=average`** runs `logos-private` and `logos-direct` on the average. Recording and publishing need no signature, so whoever sends a bid proved ahead can refresh the price for it.
- **In process**, `v04/upstream_host_tests/tests/market_average.rs` has eleven tests, and `cycles_upstream.rs` the costs.

**What we learned**
- **The engine needs no change to use it.** An auction on the average is, field for field, the auction the test source gives when it quotes the same number at the same time.
- **The window's name is not the time it covers.** A full ring averages its 2,048 entries, however far apart they are. With one entry per 15 s block that is 8 hours and 32 minutes, for a window called 34 minutes too. Steps round up to whole blocks, so a 9 hour window, whose step is 15.8 s, gets an entry every other block and covers about 17 hours. Much longer windows cover about what they say if somebody records at every step, and more if not.
- **A short window is hard to publish.** Under about 2 hours and 8 minutes, four steps are shorter than a 15 s block, so the publish has to land in the same block as the record.
- **The price is late.** After a fast crash the engine asks near the old price and nobody bids until the average or the discount catches up. After a fast recovery it sells too cheaply, up to the band. The figures are below. The health cap reads the same late price (ADR-092, D6). Right after a crash it therefore does no better than one from the redemption price, and from about three hours on it does again (53 % against 19 % of lots sold within three hours).
- **A dead source looks alive.** The time stamp says when the average was published. If the source stops reporting while someone goes on recording and publishing, the price stays fresh for the engine and the stablecoin for ever, and `max_oracle_age_ms` never bites. For a pool that is right, since no trade means no new price. For a key it hides an outage. The current-tick actor holds the time of the last report, so a monitor can see it. The standard price read does not carry it, so the engine cannot.
- **A price nobody publishes does go stale**, and liquidations and bids stop until someone records and publishes, which anyone may do. A record, a publish and the liquidation are three transactions, because upstream takes the first two only as root messages.
- **One false report does little only where every step is recorded.** An entry moves by at most a factor of about 2.5, and one entry among hundreds is under half a percent. But an entry counts the live price for all the time since the entry before it. After an hour nobody recorded, one false report that lasted a block moved an 8.5 hour average by 11 %.

**Guidance for whoever deploys with this price**
- Choose the window so that a step is just under a whole number of blocks, and run a keeper that records at every step and publishes before the price ages out. Treat a gap in the records like an outage.
- Let the discount climb further than the 10 % of the test settings. In simulation, 2 % rising to 20 % over 90 minutes, with the floor of the health cap at 20 %, sold every lot within three hours of a 17 % crash. Both settings are needed. The cost is that a bidder without competition can wait for the 20 %.
- Watch the time of the source's last report when the source is a key, and use the pause level if it stops.

**Evidence**
All on 2026-12-26, on one Linux machine with four cores, against a standalone LEZ v0.4.1 sequencer. Public transactions carry no proof.
- `logos-average` at 15 s blocks, the sequencer with `RISC0_DEV_MODE=0`: 12 minutes. The market moved from 1.00 to 1.08 at once and the published average followed from 1.0000 to 1.0441 in seven publishes, each equal to the mean of the ring on the chain. The partial bid paid the average of 1.0360 and the final one 1.0441, both to the unit at the auction's discount of the moment. The auction raised 3,000,000 of debt and 300,000 of penalty for 3,512,651 of collateral, and the owner claimed 5,487,298. A publish with an entry older than four steps was refused in simulation. It also passed twice at 2 s blocks.
- `LOGOS_PRICE=average` with `logos-direct` at 2 s blocks, in dev mode: both bids landed on a price that anyone published again before their moment. The live price never moved in that run.
- `market_average.rs`: eleven tests, in process. The full ring was also filled once with 2,528 real records.
- Cost: `Liquidate` after a day of fees 1,110,816 cycles against 1,106,929 on the test source, a bid 3,939 more. A keeper pays 552,414 for a record and 369,719 for a publish (`v04/CYCLES.md`).
- The deploy limits: the oracle is 360,436 bytes in memory and 4 segments to load, against limits of 4 MiB and 8.
- Simulation, 400 random markets a case, bidders who need 1 %, the average over 8.5 hours, the settings of the D6 benchmark. After a 17 % crash ten minutes before the seizure no lot sold within three hours (all at the market price) and half of those that sold took more than 7.4 hours. After a recovery from +17 % the borrower gave up 13.2 % of what the bidder paid (2.4 % at the market price). With 2 % to 20 % and a floor of 20 % every lot sold within three hours, and a lone patient bidder in a calm market took 25 % (5.3 % today).
- Trying to break it: a window of 34 minutes on 15 s blocks stops the stage with the oracle's own refusal, `observations are stale`; a stranger's report is refused; a stablecoin that changes to this oracle while an auction runs stops its bids until the engine's admin accepts it.
- Not run: hosted CI, a public testnet, a trading pool as the source.

**What this does not show**
- A trading pool as the source, a full ring on a sequencer, a public testnet, real proofs of a private bid with this price.
- Real prices or real bidders. The simulation uses random markets, and the margins bidders need are assumptions.

**Status**
Asked for by the owner on 2026-12-26. The engine was not changed. Builds on ADR-089, ADR-092 and ADR-095.

---

## ADR-097: The 0.4 IDL Comes From SPEL v0.8.1, Read From the Core Crate and Checked Against the Engine's Own Types (Design Note Task 15)

**Context**
RFP-014 asks for an IDL made with SPEL. The v0.2.4 engine has one. For 0.4 it waited for a SPEL that supports LEZ v0.4.1. SPEL v0.8.1 (2026-12-04) does. It has retired the guest framework, so a program is written against `lee_core` directly, as ours is, and the IDL is read from the source of the program's core crate. Its format (version 2) lists messages, state types, events and types. It names no accounts, because on the actor model the caller chooses them.

**Options**
- (A) Ask everyone who changes a message to install the `spel` tool and run it by hand.
- (B) A small crate, `v04/idl_gen`, that calls SPEL's own generator as a library, and a test that compares the result with the committed file. Chosen.
- (C) Write the generator ourselves. SPEL's is the format's reference, so a second one could only disagree with it.

**Decision**
(B). `v04/idl/auction_engine-idl.json` is generated and committed.
- **One message enum, all of it.** SPEL suggests leaving a program's internal messages out. Ours share one enum with the ones a transaction sends, and a tag is the position in that enum, so all 54 are listed. A client sends 21 of them, and a test pins which.
- **Seven state types.** Each kind of actor holds its own struct, told apart by an 8-byte tag at its start.
- **`Actor`.** SPEL v0.8.1 has no name for `lee_core`'s `Actor` and reads types only from `path` dependencies. `v04/idl_gen/lee_shapes` holds a copy it can read, with a test that both encode the same. `engine_core` names it as an optional dependency that no build turns on.
- **No events.** The engine sends none, so none are listed.

**Evidence**
On 2026-12-27, on one Linux machine.
- For each of the 54 messages and 7 states, 200 random values were written from the IDL alone. The engine's own types read every one and wrote the same bytes back.
- The two argument structs with hand-written encodings are checked field by field, by name.
- Trying to break it: a field of the wrong width in the IDL fails two tests, and two swapped fields in a hand-written encoding fail the test by name.
- All eleven programs of the workspace, built before and after the change on one machine, are the same byte for byte.

**What this does not show**
- Nobody has built a client from this IDL yet. SPEL's own client generator is not ported to 0.4, and `spel send` was not run against the engine.

**Status**
Asked for by the owner on 2026-12-27. The engine was not changed.

---

## ADR-098: The 0.4 Clients Share One Library and One Core Module, and the Module Sends Through `lez_core` 0.8.1 (Amends ADR-052, ADR-053 and ADR-055 for 0.4)

**Context**
The command line tool and the Basecamp app still drive the v0.2.4 engine. RFP-014 asks for a core module and for a command line tool on top of it. The 0.4 SDK could plan and send with LEZ's own wallet crate, and could find auctions, but it had no quotes for a client, no positions at risk and nothing a Logos module can call.

`lez_core` 0.8.1 is the version on LEZ v0.4.1, and 0.8.2 moved on to a later LEZ. Its first commits send without any account's signature, which the engine refuses, and `5abb440` has the fix, so the module pins that commit. The send call takes the message as bytes, names the account that pays, simulates the transaction, sets the fee and signs.

**Options**
- (A) Point the v0.2.4 library at the 0.4 SDK behind a switch. The two LEZ releases cannot be in one build, and every type differs.
- (B) A second library and module under `v04/`, with the names, functions and replies of the first pair. The old pair stays until the tool and the app have moved. Chosen.
- (C) Let the module sign with LEZ's wallet crate, as the SDK's examples do. Then a second program would open the user's wallet, and Basecamp's own wallet module would not know.

**Decision**
(B). `v04/auction_ffi` plans and `v04/module` sends.
- **The same seven functions.** `version`, `view`, `prepare`, `tx_begin`, `tx_poll`, `tx_end` and `free`, with the same envelopes (ADR-055). Fields that only make sense on one engine differ.
- **The engine's own arithmetic.** Quotes and refusals come from `engine_core` and `risk_core`, the code the programs run. There is no second copy of a formula in the client.
- **Pinned code.** On 0.4 an account's owner can replace a program's code. The deployment file can pin the image id of the engine, the host and the token, and the library reads each program's header and compares it before it quotes or plans.
- **Positions at risk** come from reading blocks for the host's opening messages (`sdk::scan`), then the live state of each position.
- **Who pays.** The account that acts, unless the request names another. A payer that is not part of the action signs for the fee only.
- **An account is opened first.** On the Logos token an account holds one token. Where the account to be paid is new, the plan starts with a transaction that opens it.
- **A result the wallet cannot vouch for is never resent.** `lez_core` returns numbered errors. Four of them (no key, not enough money, the payer cannot pay, the simulation refused it) mean nothing left the machine, and the lock is released. Any other failure ends as `unknown`, with the read that shows what happened.
- **A third way to end.** On 0.4 a transaction can be in a block, be charged and still not have acted. The library reads the receipt and reports `reverted`.

**What this does not cover**
- Positions of the Logos stablecoin. The library reads that engine's settings and auctions but does not judge its positions, because it would have to work out the stablecoin's accrued fee first.
- A price sent along with the transaction. `lez_core` cannot carry it, so the price has to be published before.
- Private bids. They need the prover, which stays in the SDK.

**Evidence**
On 2026-12-27, on one Linux machine and a local LEZ v0.4.1 sequencer in dev mode, with no real proofs.
- The module, built with Nix, was driven through `logosctl` with `lez_core` signing (`v04/module/tests/live.py`): an empty lot and the debt auction for it, a price move, a liquidation, two bids, the owner's claim and a surplus auction. It passed on three fresh networks. What moved is compared with what each quote had said.
- Requests that must fail did, and nothing was sent: a safe position, a bid below its bound, somebody else's leftover, a second claim, and a surplus auction with debt outstanding. The last one was refused by the wallet's own simulation, with the engine's reason passed on.
- The library is tested against the real programs in process (`v04/auction_ffi/tests`), and the module's own logic against mocks of the library and the wallet, faults included.
- The build with `lez_core` 0.8.1 before its signing fix was refused by the engine at the first liquidation. The mocks could not have shown that.
- `lee`'s `test-utils` feature moved from the workspace to the harness, because LEZ refuses to compile it into a release build.

**What was not run**
- A public testnet, a real proof, and the module inside Basecamp.

**Status**
Asked for by the owner on 2026-12-27. The engine was not changed. The command line tool and the app follow in their own changes.

---
