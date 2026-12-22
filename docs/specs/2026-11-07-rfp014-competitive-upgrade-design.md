# RFP-014 engine upgrade: design

Date: 2026-11-07. Status: approved by the author 2026-11-07.

> Bid strategy, pricing, milestone payouts and notes on other applicants were removed from this document on
> 2026-12-22, with the working rule against naming AI tools. The engineering design (sections 5 to 7) is unchanged.

## 1. Intent

Every hard requirement of RFP-014 should be cleared with nothing a strict reviewer can mark "partial", and
the engine should be safer, more private and more reusable for the next CDP host. The evidence should be the
easiest part to check.

Research behind this design: `docs/research/2026-11-07-evm-engines.md` and
`docs/research/2026-11-07-non-evm-engines.md`.

## 2. Decisions the author made

- D1. All four tiers are in scope (documents, engine, evidence, tooling).
- D2, D3. Removed (bid timing and price).
- D4. R5: while a collateral type's feed is stale or invalid, **bids on its live auctions continue at
  the last good TWAP**, only while that TWAP is younger than a configurable maximum age and never
  below the auction's floor. Risk-reducing operations (settle, claim leftover, settle debt, owner
  actions) run under every pause level.
- D5. No port to LEZ v0.3. We deploy on public testnet 0.4 the day it exists.
- D6 (constraint carried from Plan 5). All engine changes land in `v04/` only. The v0.2.4 engine
  stays byte-identical so the `rfp014-poc` ImageID is unchanged.

### Settled after the builder check (marked as the designer's call unless stated)

- S1. "PoC (partial)" rows (today R1, R2, R5, S1, U6, F5) are worded as "partial now, closed in M_n" with the
  milestone named. E1 and E2 are built first, because they decide R2 and R5.
- S2 (designer's call). Shared `crates/auction_core` may grow, but every new item goes behind a
  cargo feature (e.g. `v04-ext`) that the v0.2.4 program never enables, so v0.2.4 guest bytes
  cannot change; `guests.yml` byte-compare stays the proof. Existing functions keep their
  behaviour. This keeps the "one reusable pure core" claim true.
- S3 (designer's call). The 0.4 engine (`v04/`) becomes the primary engine in README and
  REQUIREMENTS. REQUIREMENTS gets separate evidence columns for v04 and v0.2.4. The v0.2.4
  engine is kept as the public-chain evidence (legacy testnet run) and as history.
- S4 (designer's call). The ecosystem research (`evm-engines`, `non-evm-engines`) is committed.
- S5 (designer's call). Commits are GPG-signed by the author. The plan batches commits so the
  author can sign them in a few sittings (a `make-commits.sh`-style script, as in Plan 6/7).

## 3. Goals, non-goals, anti-goals

Goals
- Pass the hard-requirement filter of the current RFP text **and** the pending PR #229 text
  (new F8, tightened F3, dependency-naming clause).
- Close the three weakest requirements: R2 (TWAP / confidence-adjusted price),
  R5 (operations continue under a pause), R4 (two types isolated inside one instance, on chain).
- Make the evidence easy to check: one-command verifier, refusal-code catalogue,
  honest-docs CI gates, reproducible guest build.
- Add the best-in-class safety mechanisms the ecosystem research found, where in RFP scope.

Non-goals
- A v0.3 deployment (D5). Changing v0.2.4 code (D6).
- Anything the RFP lists out of scope: flash-loan liquidations, aggregators/batching,
  insurance/socialised loss, multi-collateral atomic liquidations.
- Mechanisms the research rejected for LEZ: sealed-bid / commit-reveal zk auctions, stability
  pools, on-chain standing-bid queues, backstop vaults, LLAMMA soft liquidation, kicker bonds.

Anti-goals (failure even if it "works")
- Any claim that the repo cannot prove with a test, run ID or on-chain record.

## 4. Tier 1 — documents (do first; no engine code)

Lands in the repo on one branch (`docs/rfp014-bid-refresh`).

T1.1 Ecosystem research committed: `evm-engines` and `non-evm-engines` under `docs/research/`,
with a header saying which claims are secondary-sourced (both reports flag these).

T1.2 Dependency / capability table (PR #229 clause), in `README.md`:
one row per capability — price feed, host CDP, collateral/stable token authorities,
admin authority (RFP-001), freeze authority (RFP-002), runtime (LEZ version), framework (SPEL) —
with: implementation we build against today, version/commit, what we do if it is late,
and how an interface change is absorbed (the adapter/hook boundary that isolates it).

T1.3 `REQUIREMENTS.md` gains rows for F8 and for F3 as reworded in PR #229. F8: list every
constant in the 0.4 engine and show it is either an init parameter or a hard *safety bound*
on an init parameter (e.g. max bps), with the reason. Any value that is really a production
default hidden in code becomes a Tier 2 item. F3: a written justification for `BelowMinBid`
and `DustRemainder` (dust lots cost more to settle than they raise; Maker `chost` precedent), and
show that a bid for the **whole remaining lot** is always accepted regardless of size.

T1.4 `README.md` refresh: current status (0.4 port, Plans 5–7 merged, hosted CI run IDs),
correct test counts generated by a script rather than typed (≈1,569 `#[test]` today; split
v0.2.4 / v04 / integration / QML), deployments, how to verify.

T1.5 `docs/architecture/refusal-codes.md`: every engine error variant (v0.2.4 and v04) with its
numeric code, the instruction(s) that raise it, the condition, and the test that proves it.
Generated or checked by a script so it cannot drift.

T1.6 Design note `docs/architecture/pricing-model.md`:
- live oracle pricing on every bid versus a price fixed at auction open — why ours needs no
  restart/expiry machinery (Maker `redo`/`cusp`/`tail`) and cannot get stuck when the market
  moves past the maximum discount, and cannot sell far below market when it rises;
- the R5 rule (D4) and why bounded last-good TWAP is safer than either refusing bids or
  freezing the open price;
- oracle-extractable value: the rising discount auctions it back; the capped trigger reward
  is the only fixed prize;
- the cycle-cost note: our ~840k-cycle liquidation on 0.4 includes real token transfers,
  custody and buffer accounting; what a counters-only implementation would cost by comparison.

T1.7 Removed (proposal wording).

## 5. Tier 2 — engine (v04 only). Outline; gets its own design doc.

Fixed by this design:
- E1 R2 price: on-chain TWAP (observation ring buffer, configurable window and minimum
  observations) and confidence-adjusted pricing (collateral valued at the protocol-favourable
  edge of the confidence band; reject above max confidence). Liquidation triggers and bids use it.
- E2 R5 / pause levels: stepped pause per collateral type — level 1 no new liquidations,
  level 2 also no new system auctions, level 3 also no bids. A stale/invalid feed behaves per D4.
  Risk-reducing operations always run. Every operation × every level gets a test.
- E3 Oracle safety: spot-vs-TWAP deviation breaker; a reading pinned at the feed's min/max
  counts as invalid; a grace period after a sequencer or feed gap blocks **new liquidations
  only** (never bids on live auctions).
- E4 Health-aware discount: the starting (and maximum) discount is bounded by how far underwater
  the position was, so a barely-unsafe position is not sold at full discount.
- E5 Chunked partial liquidation (per-liquidation quantity limit) — closes the ADR-012 gap where
  one oversized auction holds the global cap.
- E6 A stairstep schedule preset whose step length exceeds the measured private proving time,
  with a test; documented as the recommended setting for privacy-heavy deployments.
- E7 Deficit ledger with a minimum write-off amount; rolling-window mint cap on debt auctions.
- E8 Parameter changes that loosen safety wait a delay and emit an event; tightening is instant.
- E9 Any F8 findings from T1.3. The audit (`docs/architecture/f8-parameters.md`) found five
  values fixed in code that the admin cannot set (`production default — Tier 2`); each becomes
  an init parameter with today's value as its default:
  - `MAX_CONF_BPS` (1_000 bps) as the reference oracle's confidence limit (`price.rs:31`);
  - `REF_ORACLE_CLAMP_BPS` (±2_000 bps) reference-oracle clamp around the admin price
    (`price.rs:32`);
  - `DEBT_RELIST_DELAY_MS` (600_000 ms) debt-auction relist delay (`args.rs:20`);
  - the feed sanity window, market price within [R / 2, 2 · R] (inline, `price.rs:79-80`);
  - the reference-oracle scale, hardcoded to `OracleScale::Ray` (`programs/auction_engine/src/system.rs:44-50`, `v04/engine_core/src/system.rs:41-47`), default Ray.

Left to that design: data layouts, exact parameters and defaults, error codes, ADR numbers
(continue from ADR-068), cycle budgets.

## 6. Tier 3 — evidence. Outline; own design doc.

- V1 Manifest-based verifier (`scripts/verify-onchain.*`, curl + python only): per-run manifest
  of applied and refused transactions and state checks; checks refused transactions changed no
  state (account hash before/after), and that an unknown random hash does not resolve. Runs
  against the legacy v0.2.4 testnet run, the local 0.4 sequencer, and in `v04-e2e` CI.
- V2 Reproducible v04 guest build (Docker), byte-compared in CI like `guests.yml` does for v0.2.4.
- V3 Honest-docs CI gates: README test counts vs cargo, every repo path and link in docs exists,
  cycle tables diffed against measurement, refusal-code catalogue in sync.
- V4 Incident-replay tests: Black Thursday zero bids, feed stuck at floor (LUNA), single bad
  print, self-liquidation, debt-auction restart loop, dust farm; plus an invariants document in
  Certora-rule style linked to the Kani/proptest harnesses, and a sequence fuzz including a re-entry case (R1).
- V5 R4 on chain: two collateral types in one instance in the e2e, one paused, the other
  liquidating and bidding.
- V6 Concurrent-auction benchmark and a shared-account contention audit (every bid writes the
  buffer and collateral config today).

## 7. Tier 4 — tooling. Outline; own design doc.

- K1 Reference keeper bot on the SDK with a break-even / profitability estimator (fees, proving
  time, discount path).
- K2 Private-mode SDK safeguards: rounded deshield amounts, one-use key tombstones, reshield
  recovery journal, a "what becomes public" preview / privacy meter in CLI and Basecamp.
- K3 Client-side conditional bids ("bid when discount ≥ X") and local-only alerts in CLI and
  Basecamp (no third-party service learns positions).
- K4 (stretch) leftover claim by proof of a secret bound at liquidation — needs a host-hook
  change, so it is written as an upstream proposal, not built unilaterally.

## 8. Milestone mapping

| Milestone | Adds from this design |
|---|---|
| M0 alignment | T1.2–T1.5; F8 audit result; the remaining V3 gates (doc link/path-existence check, cycle-table diff against measurement) |
| M1 collateral auctions | E2, E4, E5, E6, V4, V5 |
| M2 price feeds | E1, E3, E9 |
| M3 debt & surplus | E7, E8 |
| M4 private path + bot SDK | K1, K2, K3 |
| M5 Basecamp mini-app | K2/K3 surfaces in the GUI |
| M6 testnet 0.4 | V1 on public 0.4, V2, V6; Kani in CI (SOFT2), full PRIVACY.md (PEND4), tests for milestone-only rows (S4) |
| M7 audit | unchanged |

## 9. Order of work

1. Tier 1 (this design → plan → build).
2. Tier 2 design → plan → build, E1 and E2 first (they decide R2/R5 scoring).
3. Tier 3 (V1 and V3 can start in parallel with Tier 2; V4/V5 follow the engine changes).
4. Tier 4.
After each tier: update REQUIREMENTS.

## 10. Constraints and working rules

- Signed commits (GPG); never bypass signing. Fast-forward or merge commits,
  never squash/rebase merges. No push or post without the author's go-ahead.
- Subagent-driven development with tests, review and security review per task (as Plans 1–7).
- Heavy builds run in WSL (memory limits; see the project's host notes).

## 11. Left to the builder

File layout of new docs, script language for generators/checkers (prefer what `scripts/`
already uses), how test counts are split, the order of
tasks inside Tier 1.
