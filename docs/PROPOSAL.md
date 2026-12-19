# RFP-014 proposal: LEZ Auction Engine

**Status:** not yet filed. RFP-014 is closed upstream (its frontmatter says `status: closed`, and the proposal
form does not list it; last checked 2026-12-02). This document is the proposal as it will be filed when RFP-014
reopens. It is kept current: the [update log](#update-log) at the end gains one entry per merged piece of work.

**Price:** $40,000 all-in, audit included; 12 weeks.

**Written against rfp PR #229** (the legal-review rewrite of RFP-014, still open on 2026-12-02), because that is
the text most likely to be in force at reopening. Where #229 differs from the text on `master`, this proposal
follows #229. The differences that matter here:
- U6: a Logos core module replaces the SDK ("No separate SDK is required"); the CLI is built on the Logos Core
  headless framework and the mini-app on the same core module (U2, U3).
- Privacy: the deshield-interact-reshield pattern and the ephemeral-account rules are removed. Operations are
  performed directly from the user's private account; any operation that cannot be is documented.
- F8 is new (authorities and parameters set at initialisation); F3 and U4 are reworded.

If #229 does not land as written, the U6, Privacy and M4/M5 wording below is revised before filing. Contact
details, the audit firm and the milestone durations are settled at filing; the durations below are provisional.

---

**Title:** `[PROPOSAL] RFP-014 — LEZ Auction Engine: increasing-discount collateral auctions, with debt and surplus auction houses`

**RFP ID:** RFP-014 — Liquidation & Auction Engine

**Your Project Name:** LEZ Auction Engine (`lez-auction-engine`)

**Team or Organization Name:** Independent

**Primary Contact:** through GitHub (`paschal533`); direct contact details are added on filing

### Team Members

Member 1
Name or pseudonym: Paschal
Social links: https://github.com/paschal533
Role: Lead engineer: programs, core module, CLI, Basecamp app, CI
Status: Full-time

### Project Summary

A CDP protocol relies on liquidation to keep its debt backed by collateral, and LEZ has no liquidation engine a
CDP protocol can deploy today. This proposal delivers one as a separate program with a defined host interface: a
host CDP binds an engine instance, and the engine seizes collateral from unsafe positions, sells it in
increasing-discount auctions with partial fills, and balances the system with a debt auction house (mint a
protocol token against shortfalls) and a surplus auction house (sell surplus for a protocol token, then burn it).

Most of the on-chain work already runs, on two engines that share one pure Rust core:
- **0.4 engine (primary):** LEZ v0.4.1 actors. Liquidation (whole or in chunks), bids, `settle_debt`, both system
  auctions and `check_solvency` with the host freeze; a per-type on-chain TWAP with confidence-adjusted prices, a
  spot-vs-TWAP breaker, pinned-reading and grace-period rules, four pause levels, and bids that continue on a
  stale feed at the last good TWAP. It runs end to end on a standalone sequencer with `RISC0_DEV_MODE=0`,
  against our own token and oracle actors and a mock CDP host that implements the F7 interface.
- **v0.2.4 engine:** a SPEL program on LEZ v0.2.4 with hooks on the lez-programs stablecoin, a Rust SDK, a CLI, a
  Logos core module and a Basecamp app, deployed and run through the full demo scenario on the public legacy
  testnet.

Every hard requirement maps to evidence, a milestone or a stated gap in
[`REQUIREMENTS.md`](https://github.com/paschal533/lez-auction-engine/blob/main/REQUIREMENTS.md), and CI fails if
any cited test, script or document goes missing. Thirteen rows are partial on `main`, five of them for the private
bid (Plan 14, merged in PR #18); each names the milestone that closes it (see "Requirements status").

What is not built, and what the grant funds: the private-account path for liquidate and settle, and a live,
real-proof run of the private bid (its live stage has run with dev-mode proofs only); the core
module, CLI and mini-app on the 0.4 engine (they drive the v0.2.4 engine today); a reference liquidator bot; the
deployment on public testnet 0.4 once it exists, against upstream's host, token and oracle programs; the remaining
hardening tests; and an external audit. Each milestone states both parts separately: a "Built before the grant"
line with links, then its deliverables.

### Design choices

- **Real custody and payouts.** Seized collateral moves through the token program into a per-auction vault; the
  keeper reward and every fill are real token transfers. A 0.4 liquidation under the Tier 2 preset
  with a full TWAP ring is under 10 % of the 10,000,000-cycle gas cap on `main` (after Plan 12, merged on 2026-12-06,
  the costliest rows are 1,005,517 to 1,048,426 cycles, at most 10.48 %; the `Liquidate` regression budget is 1,100,000, a gate and not a limit)
  ([`v04/CYCLES.md`](https://github.com/paschal533/lez-auction-engine/blob/main/v04/CYCLES.md); breakdown in
  [`pricing-model.md`](https://github.com/paschal533/lez-auction-engine/blob/main/docs/architecture/pricing-model.md) §4).
- **Live pricing on every bid.** Each bid re-reads and validates the feed; only the discount moves with time, so
  there is no restart or expiry machinery (Maker's `redo`/`cusp`/`tail`). Inside the price band, an auction does
  not get stuck when the market falls past the maximum discount, and does not sell far under market when the
  market rises. Where the band limits this is stated in
  [`pricing-model.md`](https://github.com/paschal533/lez-auction-engine/blob/main/docs/architecture/pricing-model.md) §1 (ADR-067).
- **Prices that are hard to push.** Liquidation uses the smaller of spot and an on-chain TWAP, less a confidence
  edge, and is refused when spot is outside a band around the TWAP. A bid's payout is capped by a one-sided TWAP
  anchor. A reading pinned at the feed's bound is invalid. After a feed or chain gap, new liquidations wait out a
  grace period while bids and settlements run (ADR-070 to ADR-075).
- **A stale feed stops liquidations, not the market.** On a stale or invalid feed, liquidation of that type is
  refused; bids on its live auctions continue at the last good TWAP, only while that TWAP is younger than a
  configured maximum age and never below the auction's floor, with the discount frozen (ADR-074). Settles, claims
  and closes run at every pause level.
- **Liquidation sized to the position.** The maximum discount is capped by the position's health at seizure, so a
  barely unsafe owner is not sold at the deepest discount (ADR-077). An oversized position is liquidated in
  chunks under a per-liquidation limit (ADR-078).
- **F4 and F5 on both engines.** A system buffer absorbs shortfalls; debt auctions mint a protocol token under an
  absolute cap; surplus auctions sell buffer coin for the protocol token and burn it. `check_solvency` is
  permissionless: it settles bad debt against the buffer, then freezes new debt at the host above an admin-set
  threshold when no protocol token is configured. The engine never unfreezes.
- **Nothing hardcoded (F8).** The init signer becomes the instance's admin; every economic parameter arrives in
  the init or setter message and is validated against a bound. Presets live off chain
  ([F8 audit](https://github.com/paschal533/lez-auction-engine/blob/main/docs/architecture/f8-parameters.md),
  ADR-082).
- **Refusal-code catalogue.** Every refusal with its wire code, where it is raised and the tests that prove it,
  generated by a script that CI checks for drift
  ([`refusal-codes.md`](https://github.com/paschal533/lez-auction-engine/blob/main/docs/architecture/refusal-codes.md)).
- **Requirement checker in CI.** [`check-requirements.py`](https://github.com/paschal533/lez-auction-engine/blob/main/scripts/check-requirements.py)
  fails the `requirements` job if any evidence named in `REQUIREMENTS.md` does not exist; the same job fails if
  the README test counts or the refusal catalogue drift from the source.

### Technical Approach

**Architecture.**
- `auction_core`: pure, `no_std`, dependency-free Rust auction logic (discount schedule, fills, accounting) that
  does not know about LEZ, so it is property-tested in isolation and shared by both engines.
- `v04/`: the 0.4 engine as actor conversations, with `risk_core` (TWAP, feed policy, pause table, presets; pure,
  no LEZ dependency), our token and oracle actors and a mock CDP host that implements the F7 host interface,
  because lez-programs has no released 0.4 stablecoin yet
  ([design note](https://github.com/paschal533/lez-auction-engine/blob/main/docs/v04-port-design.md)).
- `programs/auction_engine` (SPEL, v0.2.4): 17 instructions over `auction_core`, plus three hooks appended to the
  vendored stablecoin and exported as a patch series for upstream
  ([`patches/stablecoin`](https://github.com/paschal533/lez-auction-engine/tree/main/patches/stablecoin)). This
  engine is frozen; it is kept as public-chain evidence.
- One engine instance per host, created at init (F7, F8).
- Client side today: on 0.4, a Rust library (`v04/sdk`) with a plan per instruction, simulate-then-send with a
  fitted gas limit, block-level confirmation and a block scanner. It marks the least authority each message needs
  and signs for the zone, as LEZ v0.4.1 requires. On v0.2.4, a Rust SDK, a C ABI over it (`auction_ffi`), the
  `auction_engine` Logos core module that signs through `lez_core`, a CLI and the Auctions app.
- Client side as delivered (U2, U3, U6 as in #229): one Logos core module for the 0.4 engine that runs headless
  in Logos Core, with the CLI and the mini-app built on it. The Rust library above becomes its implementation.

**Mechanism.** Reflexer/RAI-style (F2): the discount rises on a configurable piecewise schedule until the target
is raised, with early settlement and no expiry. A bid may buy any portion of the remaining lot; a bid for the
whole remaining lot is exempt from the minimum-bid and dust rules, which apply only to bids that leave a remainder
(F3). Transitions only move forward (F6). The keeper reward comes out of the liquidation penalty and is capped
(F1). A bad feed pauses only its collateral type (R2, R4).

**Evidence today.**
- Tests, counted from the source by `scripts/count-tests.py` (CI fails if README §Tests drifts from the source).
  Counted on `main` at `e2923e3`, 2026-12-02:

  | Area | Tests |
  |---|---:|
  | 0.4 engine (v04/) | 549 |
  | v0.2.4 programs | 851 |
  | Shared crates | 344 |
  | CLI | 85 |
  | Fuzz + Kani proofs | 7 |
  | Basecamp QML | 162 |
  | Core module C++ | 51 |
  | Python tooling | 118 |
  | **Total** | 2167 |

  The Kani harnesses are counted but not yet run; running them in CI is M6 (SOFT2).

- 0.4 end to end at `RISC0_DEV_MODE=0` on a standalone sequencer: three stages (`slice`, `system`, `tier2`).
  Hosted `v04-e2e` runs on LEZ v0.4.0-rc1: 42015414886 (cold cache, 59m30s), 42033888263 (warm, 41m51s) and
  43392160297 (with the `tier2` stage, 2026-11-13). On LEZ v0.4.1: hosted `v04-e2e` run 46934293721 at `e2923e3`, all three
  stages green in 82 minutes (2026-12-02); hosted `v04` run 46934293572 green on the same commit
  ([`ci.md`](https://github.com/paschal533/lez-auction-engine/blob/main/docs/architecture/ci.md)).
- Guest ELFs checked against LEZ v0.4.1's deploy limits (at most 8 loadable segments, 4 MiB) in CI.
- Hosted CI green on `main` for the v0.2.4 side: `core`, `basecamp-module` (51 module tests; 162 QML test
  functions), `guests` (Docker rebuild of the guests equal to the committed manifest), `e2e` (the full v0.2.4
  demo at `RISC0_DEV_MODE=0`) and `real-proofs` (a real RISC Zero receipt for `settle_debt`).
- Real receipts for the whole v0.2.4 instruction suite, proved locally: 42 executions, all verified
  ([`real-proofs.md`](https://github.com/paschal533/lez-auction-engine/blob/main/docs/architecture/real-proofs.md)).
- Cycle budgets for every instruction: [`CYCLES.md`](https://github.com/paschal533/lez-auction-engine/blob/main/CYCLES.md)
  (v0.2.4, with a 10 % regression gate) and [`v04/CYCLES.md`](https://github.com/paschal533/lez-auction-engine/blob/main/v04/CYCLES.md);
  liquidation and bids are single transactions (P1, P3).
- Public legacy testnet (LEZ `v0.2.4-lez-legacy`, 2026-10-17): stablecoin and engine deployed in blocks
  5280–5281; the full scenario (F1–F5, shortfall, freeze path) ended `demo complete` with every check `ok` (an
  RPC outage interrupted F5; it was finished by hand under the documented exit-10 procedure)
  ([`DEPLOYMENTS.md`](https://github.com/paschal533/lez-auction-engine/blob/main/DEPLOYMENTS.md),
  [`testnet-legacy.md`](https://github.com/paschal533/lez-auction-engine/blob/main/docs/architecture/testnet-legacy.md)).
- Basecamp story (v0.2.4 engine): all 172 steps and every figure check `ok`, in Basecamp `e09962f5` and in
  Basecamp master `c154375` (2026-11-06).
- Threat model and a red-team pass: 0 Critical, 0 High, 0 Medium; 6 Low (all off-chain) and 6 Info
  ([`THREAT_MODEL.md`](https://github.com/paschal533/lez-auction-engine/blob/main/THREAT_MODEL.md),
  [red-team report](https://github.com/paschal533/lez-auction-engine/blob/main/docs/security/redteam-2026-10.md)).
  It predates the Tier 2 engine work; the M7 audit covers that.
- Design decision log, ADR-001 to ADR-087
  ([`design-log.md`](https://github.com/paschal533/lez-auction-engine/blob/main/docs/design-log.md)); research on
  liquidation engines on [EVM](https://github.com/paschal533/lez-auction-engine/blob/main/docs/research/2026-11-07-evm-engines.md)
  and [non-EVM](https://github.com/paschal533/lez-auction-engine/blob/main/docs/research/2026-11-07-non-evm-engines.md) chains.

**Dependencies.** What the engines build against today, and how an interface change is absorbed. "Not pinned"
means nothing in the repository pins a version.

| Capability | Built against today | If late or changed | Where the interface is isolated |
|---|---|---|---|
| Price feed | 0.4: our oracle actor with a relay publisher (`v04/programs/oracle_core`). v0.2.4: the vendored `twap_oracle` core from lez-programs `64c01210` | The engine validates every reading (age, zero price, confidence, pin bounds, band around the reference price) and keeps its own TWAP of validated readings, so it needs only a spot reading from the feed; another feed program needs only a new reader | `v04/engine_core/src/feed.rs` and the guest's `engine/observe.rs` |
| Host CDP | 0.4: a mock host that implements the F7 interface (`v04/programs/mock_host_core`), host interface v3 (chunked seizure). v0.2.4: the vendored stablecoin with our three hooks | Keep the mock until upstream releases a 0.4 stablecoin, then bind to it; chunked liquidation needs v3 from the host, and without it the engine liquidates whole positions | The F7 host messages (`v04/programs/mock_host_core/src/lib.rs`); on v0.2.4 the hook patch series ([hooks.md](https://github.com/paschal533/lez-auction-engine/blob/main/docs/architecture/hooks.md)) |
| Token transfer authorities | 0.4: our token actor port, one holding actor per owner and definition (`v04/programs/token_core`, ADR-062), with LEZ v0.4.1's explicit grants: each transfer lends only the payer's token authority | Swap in upstream's 0.4 token program when it exists; a host whose definitions disagree with the config is refused (`HostMismatch`) | `v04/programs/token_core/src/lib.rs` |
| Admin authority | Not pinned: no RFP-001 implementation is used. The engine admin is the init signer's key ([THREAT_MODEL.md](https://github.com/paschal533/lez-auction-engine/blob/main/THREAT_MODEL.md)) | Adopt a standard admin authority when one is released for 0.4 | 0.4: the signer proxy `(admin, E)` in front of the config (design note §3) |
| Freeze authority | Not pinned: no RFP-002 implementation is used. The engine only freezes, through the host's `EngineFreezeNewDebt`, which the host accepts only from its bound engine; unfreezing is the host's own authority | Route the freeze through a standard freeze authority when one is released; the engine never unfreezes, so only that one call changes | The host freeze message |
| Runtime (LEZ) | 0.4: LEZ `v0.4.1`, risc0 3.1.0. v0.2.4: LEZ `v0.2.4`, risc0 3.0.5 | Re-pin the tag and re-run `v04.yml` and `v04-e2e.yml`. The move from v0.4.0-rc1 to v0.4.1 (new clock requests, explicit grants, zone-bound signatures) was absorbed this way. No public 0.4 testnet exists yet | The `v04/` workspace pins LEZ in `v04/Cargo.toml`; `auction_core`, shared with v0.2.4, does not depend on LEZ |
| Framework (SPEL) | v0.2.4: SPEL `1ef0500f`. 0.4: none; SPEL has no released 0.4 support, so the guest uses the actor entrypoint directly and tests pin its message variant indices | Move the 0.4 guest to the SPEL entrypoint, IDL and client when SPEL supports 0.4 | The engine guest's entrypoint; the decision code in `engine_core` and `auction_core` does not use SPEL |
| Logos Core / `lez_core` | `lez_core` 0.4.1, used by the v0.2.4 core module. The 0.4 client signs with LEZ's own `wallet` crate at `v0.4.1` | The 0.4 core module (M5) moves to the `lez_core` release that targets LEZ 0.4 | `modules/auction_engine`, where the module calls the wallet |

**Challenges, stated plainly.**
- *Private accounts.* On LEZ v0.4.1 one private transaction cannot reach the engine's bid: the bid's time claim
  needs a clock reading, a private transaction that reads the clock is valid only while that reading stands
  still, and the 300 s slack cap lets it stand still for about 300 s at most, well under the only measured
  proving time, 938 s for a bid on the v0.2.4 engine, used as a stand-in (none is measured on 0.4). So a private
  bid is three steps around a one-time public account: a
  deshield from the bidder's private holdings, an ordinary public bid from that account, and a reshield of
  everything it holds; no proof reads the clock (ADR-087, which decides ADR-083's open question). It is merged
  to `main` (PR #18), with private token holdings (ADR-086), and shown in-process and by its live stage on a
  standalone sequencer, locally and on hosted CI, all with dev-mode proofs (no real proof made); its real
  proving time is not measured. Amounts and
  timing stay public, so an observer can match a deshield to a bid; what is hidden is which private owner
  funded the bid and who holds the collateral afterwards
  ([`PRIVACY.md`](https://github.com/paschal533/lez-auction-engine/blob/main/docs/PRIVACY.md)). Under #229 this
  is the path a bid takes instead of a direct private call, with what it records in public state (Privacy 2).
  Private `liquidate` and settlement are not built: on v0.2.4 `liquidate` could not be made private, and whether
  it can on 0.4.1 is open.
- *Client surfaces are on the older engine.* The core module, CLI and mini-app drive the v0.2.4 engine. The 0.4
  engine is driven through its Rust library and has no at-risk view or bid quote yet. M5 moves all three to 0.4.
- *Testnet 0.4.* There is no public 0.4 testnet yet (S1), no released SPEL for 0.4 (U1), and no released 0.4
  stablecoin, token or oracle program upstream. M6 lands each piece as its dependency ships.
- *Two collateral types.* A 0.4 instance holds one collateral type today, so "a failed feed pauses only that
  type" (R4) is shown on chain with two instances on v0.2.4 and in the shared core's model, not yet with two
  types in one 0.4 instance. That is an M1 deliverable.
- *Concurrency.* Concurrent, isolated auctions (R3, P2) are tested on v0.2.4 only. The 0.4 load test and
  contention audit are M6.
- *Re-entrancy.* LEZ has no platform re-entrancy guard. On 0.4 a pending actor accepts only the expected reply
  from the expected actor, and tests show forged, out-of-phase and duplicate messages are refused. There is no
  re-entry test yet; M1's sequence fuzz includes one (R1).
- *Price scale.* The upstream TWAP producer's Q64.64 scale does not match the host's 1e27 price scale
  (lez-programs #401), so the PoC reads a RAY price account.

### Requirements status

Every row marked `PoC (partial)` in `REQUIREMENTS.md`, and the milestone that closes it:

| ID | Requirement | Missing today | Closed in |
|---|---|---|---|
| F5 | Surplus auction burned; buffer accumulates without a token | No-token buffer test | M3 |
| U6 | Core module with public and private account paths | Private liquidate and settle; a live, real-proof run of the private bid; the module on 0.4 | M4, M5 |
| R1 | Non-reentrant operations, ordered transitions | Re-entry test | M1 |
| S1 | Deployed and tested on LEZ testnet 0.4 | Public 0.4 testnet | M6 |
| S4 | Every hard requirement has a test | Tests for milestone rows | M6 |
| SOFT2 | Formal verification of auction invariants | Kani run | M6 |
| SOFT3 | Liquidator bot | At-risk scan and the bot | M4 |
| PEND4 | Privacy document | Full document | M6 |

Five more rows are partial for the private bid (Plan 14, merged to `main` in PR #18), each shown for the bid
in-process with dev-mode proofs; the live `private` stage has run with dev-mode proofs only:

| ID | Requirement | Missing today | Closed in |
|---|---|---|---|
| PRIV1 | Public and deshield-interact-reshield paths; reshield not skippable | Liquidate and settle; a real-proof live run | M4 |
| PRIV2 | Reshield target must be private; explicit error otherwise | A real-proof live run | M4 |
| PRIV3 | Fresh ephemeral account per operation | Other operations; a real-proof live run | M4 |
| PA1 | Private flow for liquidate, bid, settle | Liquidate and settle; a live, real-proof run of the bid | M4 |
| PA3 | Outputs reshielded; account never reused | A real-proof live run | M4 |

Rows with no evidence yet: multi-oracle redundancy (SOFT1, M2). PA2 (atomic deshield of token and gas) has
evidence that the deshield is two transactions, not one, and
stays M4; PA4 stays M4 and points at `docs/PRIVACY.md`. Rows shown on the
v0.2.4 engine only: U2–U5 (M5), R3 and P2 (M6), R4 on chain (M1).

Since November, three rows moved from partial to shown: R2 (TWAP and confidence-adjusted prices), R5
(operations under a pause) and F8 (the five values that were fixed in code).

### Milestones, Payout and Timeline

Sequential. Each milestone is invoiced only when its deliverables are merged and its tests are green in CI. The
codes in brackets are requirement IDs from `REQUIREMENTS.md`.

Milestone 0 — Alignment with the reopened RFP and upstream hand-off
Payout: $2,000
Duration: 0.5 weeks
**Built before the grant:** the per-engine requirement checker; generated test counts; the refusal-code
catalogue; the F8 audit; the README dependency table; CI drift checks in the `requirements` job; the pricing
model ([`pricing-model.md`](https://github.com/paschal533/lez-auction-engine/blob/main/docs/architecture/pricing-model.md)).
Deliverables: the requirement table updated to the RFP text as reopened; the host hook pull request and the
oracle-scale issue (lez-programs, re #401) filed; a `SECURITY.md` for private vulnerability reports; two CI
gates: every repository path and link in the docs exists, and the cycle tables match measurement.

Milestone 1 — Collateral auctions hardened
Payout: $6,000
Duration: 1 week
**Built before the grant:** live-priced collateral auctions with partial fills, no expiry and a capped keeper
reward on both engines; on 0.4, four pause levels per type with all 17 operations tested at every level and with
a stale feed (R5), the health-aware discount cap (ADR-077), chunked liquidation (ADR-078) and the stairstep
preset (ADR-079); forged, out-of-phase and duplicate message tests (R1); proptests of the auction invariants
([`invariants.rs`](https://github.com/paschal533/lez-auction-engine/blob/main/crates/auction_core/tests/invariants.rs)).
Deliverables: incident-replay tests (zero bids under congestion, a feed stuck at its floor, a single bad print,
self-liquidation, a debt-auction restart loop, a dust farm), an invariants document and a sequence fuzz that
includes a re-entry case (R1); two collateral types in one 0.4 instance on chain in the e2e, one paused and the
other liquidating and bidding (R4); a 0.4 test that interleaves bids across concurrent auctions (R3).

Milestone 2 — Price feeds
Payout: $4,000
Duration: 1 week
**Built before the grant:** on 0.4, a per-type on-chain TWAP with a configurable window and minimum
observations, confidence-adjusted prices, the spot-vs-TWAP breaker, the bid anchor, pinned readings, the grace
period and bids on a stale feed at the last good TWAP (R2, ADR-070 to ADR-075); every one of these a parameter
set by the instance admin (F8)
([`feed.rs`](https://github.com/paschal533/lez-auction-engine/blob/main/v04/engine_core/src/feed.rs),
[`gate.rs`](https://github.com/paschal533/lez-auction-engine/blob/main/v04/engine_core/src/gate.rs)).
Deliverables: a reader for the price-feed program available on testnet 0.4 (RFP-020's, if it has shipped) behind
the same interface, with the price-scale question (lez-programs #401) resolved; multi-oracle redundancy with
fallback when the primary is stale (SOFT1); the Kani harnesses for the TWAP bound and the feed check run in CI.

Milestone 3 — Debt and surplus auctions hardened
Payout: $3,000
Duration: 1 week
**Built before the grant:** `settle_debt`, the debt and surplus auctions, the burn and `check_solvency` with the
host freeze on both engines, and in the 0.4 e2e `system` stage.
**Built and merged (Plan 12, PR #16, 2026-12-06):** a per-collateral-type deficit ledger and a token-bucket
cap on debt-auction minting (E7, ADR-080), and delayed loosening of admin parameters, with instant tightening
(E8, ADR-081). The ledger has no separate minimum write-off: dust shortfalls cannot start recovery already, so a
third knob would change nothing observable. `Liquidate` at a price of 2,000,000 measures 1,005,517 cycles, and up
to 1,048,426 with a booked shortfall or a queued change (measured again after the token's private holdings); its regression budget was raised from 1,000,000 to
1,100,000 on 2026-12-04 (a gate at 11 % of the gas cap, not a limit). The full workspace test and the live
end-to-end run for Plan 12 passed on 2026-12-06.
Deliverables: a per-type deficit ledger and a rolling-window mint cap on debt auctions (a separate minimum write-off
amount was dropped, because dust shortfalls cannot start recovery already, see ADR-080); safety-loosening parameter
changes wait a delay, tightening is instant; a test of the buffer accumulating surplus while no protocol token is
configured (F5). The first two are built as above; the third remains.

Milestone 4 — Private accounts and liquidator bot
Payout: $6,000
Duration: 3 weeks
**Built before the grant:** the public-path client on 0.4 (plans, simulate-then-send, confirmation, block
scanner; [`v04/sdk`](https://github.com/paschal533/lez-auction-engine/tree/main/v04/sdk)); the stairstep preset
(a price that holds still between a deshield and the bid); UI designs for the private path
([`docs/design/ui`](https://github.com/paschal533/lez-auction-engine/tree/main/docs/design/ui)).
**Built and merged to `main` (Plan 14, PR #18):** private token holdings (ADR-086) and the private
bid as three steps around a one-time public account (ADR-087), which settles how a private bidder meets the
time-claim rule: no proof reads the clock. Shown in-process with dev-mode proofs (no real proof made); the live
`private` stage of the e2e has run locally and on hosted CI, also with dev-mode proofs; no real proof has been
made and no real proving time is measured. What stays public is in `docs/PRIVACY.md`.
Deliverables: the private bid above run on a standalone sequencer, with a real-proof deshield and reshield
timed, as the documented path for the bid (Privacy 2: the reason, the path used instead and what it records in
public state); liquidate and settle performed directly from the user's private account where LEZ allows it,
with outputs returned to a private account of the user, tested on a standalone sequencer (Privacy 1); for
either that cannot be, the documented reason, the path used instead and what it records in public state
(Privacy 2); an
at-risk position scan and a reference liquidator bot with a break-even estimator, as software third parties can
fork and run (SOFT3); a preview of what an operation makes public before it is sent.
If the reopened RFP keeps the deshield-interact-reshield pattern instead, this milestone delivers that pattern:
an unskippable reshield, a shielded-target check with an explicit error, and a fresh account per operation
(built for the bid, above; liquidate and settle remain).

Milestone 5 — Core module, CLI and mini-app on the 0.4 engine
Payout: $4,000
Duration: 2 weeks
**Built before the grant:** on the v0.2.4 engine, the `auction_engine` Logos core module, a CLI and the Auctions
app, installed as `.lgx` packages into a clean Basecamp profile, with 162 QML test functions, 51 module tests and
a 172-step scripted story that passes in Basecamp master
([`apps/auctions`](https://github.com/paschal533/lez-auction-engine/tree/main/apps/auctions),
[`basecamp-app.md`](https://github.com/paschal533/lez-auction-engine/blob/main/docs/architecture/basecamp-app.md)).
Deliverables: the core module for the 0.4 engine, running headless in Logos Core, with its API documented (U6);
the CLI on the Logos Core headless framework and that module: trigger liquidation, bid, settle, and the position
and auction queries, on public and private account paths (U3, U4, U5); the mini-app on the same module, with the
remaining approved designs (account picker, private path, settled history) (U2); downloadable `.lgx` assets and
local build instructions.

Milestone 6 — LEZ testnet 0.4
Payout: $5,000
Duration: 1.5 weeks
**Built before the grant:** the engine on LEZ v0.4.1 with end-to-end CI against a standalone 0.4 sequencer at
`RISC0_DEV_MODE=0` (S2), and its guests checked against the deploy limits.
Deliverables: the mock host replaced by the upstream 0.4 stablecoin (or our own host port if upstream's is late);
the programs deployed and the full scenario run on public LEZ testnet 0.4 (S1), with addresses in the README
(S5); a reproducible build of the 0.4 guests, with ImageIDs compared in CI; a concurrent-auction benchmark and a
shared-account contention audit (P2); the SPEL entrypoint and IDL once SPEL supports 0.4 (U1); the remaining
Kani harnesses run in CI (SOFT2); the full `docs/PRIVACY.md` (PEND4); tests for every row that is milestone-only
today (S4).
Depends on: public testnet 0.4, SPEL for 0.4 and the upstream 0.4 programs. If one is late, the milestone ships
the rest and that item is invoiced when it lands.

Milestone 7 — External audit and remediation
Payout: $10,000
Duration: 2 weeks
**Built before the grant:** a threat model and an internal red-team pass that scope the audit
([`THREAT_MODEL.md`](https://github.com/paschal533/lez-auction-engine/blob/main/THREAT_MODEL.md),
[red-team report](https://github.com/paschal533/lez-auction-engine/blob/main/docs/security/redteam-2026-10.md)).
Deliverables: an independent security review of the 0.4 engine and its host interface by an independent
firm (named at filing, once quotes are in), the published report, and remediation of every finding with tests. The auditor's fee is paid from this
milestone.

### Total Requested Budget (USD)

$40,000

### Relevant Experience

- This repository: https://github.com/paschal533/lez-auction-engine — the working PoC described above, with its
  CI history, testnet run and design log.
- Logos Basecamp contributions: logos-co/logos-basecamp#493 (merged 2026-10-27: show `ui_qml` load failures to
  the user with the error text).

### Post-Delivery Plan

I maintain the engine after delivery: keeping it building across LEZ releases (as with the move from v0.4.0-rc1
to v0.4.1), keeping the core module and CLI working, and answering integrators in `#builder-hub`. `auction_core`
and the host interface are built so that another CDP protocol can integrate by implementing the host messages,
and I will help the first such integration. Issues go through the repository; security reports go privately
through `SECURITY.md` (added in M0).

### Permissions and Consent
- [x] Logos may contact me using the primary contact above.
- [ ] Optional public-use consent: decided at filing

### Program Requirements
- [x] Terms and Conditions
- [x] RFP specifications are proposals, not instructions
- [x] MIT and Apache 2.0
- [x] Milestone-based delivery

---

## Update log

One short dated entry per merged piece of work: what moved in `REQUIREMENTS.md`, the hosted CI run that shows it, and any
figure above that changed.

- 2026-12-02: proposal revised for rfp #229 and for Plans 9–11 and 13. R2, R5 and F8 moved to shown;
  the 0.4 engine moved to LEZ v0.4.1; local e2e passed on v0.4.1 on 2026-12-01.
- 2026-12-02: Plans 11 and 13 merged to `main` (PR #13, `e2923e3`). First hosted runs on LEZ v0.4.1
  are green: `v04` 46934293572, `v04-e2e` 46934293721 (82 minutes). Health cap, chunked liquidation, the stairstep
  preset and the v0.4.1 port are now visible on `main`. Test counts unchanged (2167). Still open: private bids
  cannot yet satisfy the time-claim rule (ADR-083).
- 2026-12-02: proposal published in the repository as `docs/PROPOSAL.md`. README rewritten with architecture
  and lifecycle diagrams; internal plan files removed (PR #14). RFP-014 still closed upstream.
- 2026-12-03: Plan 12 (E7, E8) built on the branch `feat/tier2-plan-12`; not yet merged to `main`. A per-type
  deficit ledger and a mint bucket on debt auctions (ADR-080), and tighten-now, loosen-after-a-delay admin
  changes (ADR-081), with refusal codes 6079 to 6081. In `REQUIREMENTS.md`, F4, F8 and R6 gained evidence (the
  bucket, delay and ledger tests) and keep their status; P1 gained a note. Test counts on the branch: 2259 (0.4
  engine 640). On that date `Liquidate` at a price of 2,000,000 measured 1,004,761 cycles against a 1,000,000
  budget (4,761 over), and more in three other states; the budget and three admin-key choices were decided on
  2026-12-04 (next entry). Not yet run for Plan 12: the full workspace test and the live end-to-end run on a
  standalone sequencer.
- 2026-12-04: four Plan 12 decisions applied on the branch. (1) A queued loosening is due at its claim plus the
  slack plus the delay, so it waits at least the delay even when the claim lags the clock by the whole slack.
  (2) Three parameters wait the delay in both directions (`max_oracle_age_ms`, `twap_min_obs`, `band_lo_bps`);
  the five reference-feed limits are instant when tightened again, because the exempt reference price already
  gives a key holder that lever. (3) The reference price stays exempt, as an accepted risk: its factor-2 bound
  is per transaction, with no bound in time; `max_mint_per_auction`, the mint bucket when it is on and
  `surplus_lot` limit the damage (ADR-081, `THREAT_MODEL.md`). When a queued change is cleared stays as built.
  (4) The `Liquidate` regression budget is 1,100,000 (11 % of the gas cap; a gate, not a limit) and also covers
  a booked shortfall and a queued change: 1,009,255, 1,019,576 and 1,047,670 cycles. Test counts on the branch:
  2262 (0.4 engine 643). Still not run for Plan 12: the full workspace test and the live end-to-end run.
- 2026-12-06: Plan 12 merged to `main` (PR #16, `e6afa92`). The per-type deficit ledger, the mint bucket and
  delayed loosening are now visible on `main`. Before the merge the full workspace test passed (66 suites, 653
  tests) and so did the live end-to-end run on a standalone LEZ v0.4.1 sequencer: a queued lowering of the pause
  level was refused before it was due (6080) and applied 16 blocks after it was queued, and the two chunked
  `Liquidate` transactions used 999,949 and 1,000,115 cycles, inside the 1,100,000 budget. Hosted runs on the
  merge are green: `v04` 47661170952, `v04-e2e` 47661170950. Test counts unchanged (2262, 0.4 engine 643). No
  status moved in `REQUIREMENTS.md`. Still open: private bids cannot yet satisfy the time-claim rule (ADR-083).
- 2026-12-09: Plan 14 (the private bid) built on the branch `feat/plan-14-private-bid`; not yet merged to
  `main`. The token gained private holdings (ADR-086), and the SDK a private bid in three steps around a
  one-time public account (ADR-087), which closes D13-1: no proof reads the clock, `recommended_clock_granularity`
  returns 1, and the stairstep preset is no longer tied to a proving time. In `REQUIREMENTS.md`, PRIV1, PRIV2,
  PRIV3, PA1 and PA3 moved from M4 to PoC (partial); U6 and PA2 gained evidence and keep their status (PA2 is two
  transactions, ruling R14-2); PA4 points at the fuller `docs/PRIVACY.md`. All of it is shown in-process with
  dev-mode proofs (no real proof made). Test counts on the branch: 2344 (0.4 engine 725). On the branch the e2e
  starts its sequencer in risc0 dev mode by default (`E2E_PROOFS=dev`). Still owed: the full workspace test, the
  live end-to-end run including the new `private` stage, and a real-proof timing of a deshield and a reshield.
- 2026-12-19: Plan 14 (the private bid) is on `main`: merged in PR #18 (`ce13f81`). Its first hosted runs on
  `main` failed; PR #19 fixed them, and on `main` at `0696bad` the hosted runs are green: `v04` 48506480167 (the
  full workspace test and the SDK's session tests) and `v04-e2e` 48506480214, including the new `private` stage.
  That stage has now run locally and on hosted CI, each time with dev-mode proofs: `e2e.sh` defaults to
  `E2E_PROOFS=dev`, which starts the sequencer with `RISC0_DEV_MODE=1` for the whole run, hosted job included.
  Still owed: a real proof of the private bid (`E2E_PROOFS=real` has not been run) and a real-proof timing of a
  deshield and a reshield.
