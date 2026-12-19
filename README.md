<p align="center">
  <img src="docs/assets/hero.svg" alt="LEZ Auction Engine: liquidation and auctions for an over-collateralised stablecoin on the Logos Execution Zone" width="100%">
</p>

<p align="center">
  <a href="https://github.com/paschal533/lez-auction-engine/actions/workflows/v04.yml"><img alt="v04" src="https://github.com/paschal533/lez-auction-engine/actions/workflows/v04.yml/badge.svg?branch=main"></a>
  <a href="https://github.com/paschal533/lez-auction-engine/actions/workflows/v04-e2e.yml"><img alt="v04 end to end" src="https://github.com/paschal533/lez-auction-engine/actions/workflows/v04-e2e.yml/badge.svg?branch=main"></a>
  <a href="https://github.com/paschal533/lez-auction-engine/actions/workflows/core.yml"><img alt="core" src="https://github.com/paschal533/lez-auction-engine/actions/workflows/core.yml/badge.svg?branch=main"></a>
  <a href="https://github.com/paschal533/lez-auction-engine/actions/workflows/e2e.yml"><img alt="e2e" src="https://github.com/paschal533/lez-auction-engine/actions/workflows/e2e.yml/badge.svg?branch=main"></a>
  <a href="https://github.com/paschal533/lez-auction-engine/actions/workflows/real-proofs.yml"><img alt="real proofs" src="https://github.com/paschal533/lez-auction-engine/actions/workflows/real-proofs.yml/badge.svg?branch=main"></a>
  <img alt="LEZ v0.4.1" src="https://img.shields.io/badge/LEZ-v0.4.1-2dd4bf">
  <img alt="Licence: MIT or Apache-2.0" src="https://img.shields.io/badge/licence-MIT%20or%20Apache--2.0-blue">
</p>

# LEZ Auction Engine

A liquidation and auction engine for the [Logos Execution Zone](https://github.com/logos-blockchain/logos-execution-zone) (LEZ), built for [RFP-014](https://github.com/logos-co/rfp). It runs the three auctions behind an over-collateralised stablecoin:

- **Collateral auctions** sell the collateral of a liquidated position. The discount grows with time, the price is re-read from the feed on every bid, fills can be partial, and an auction never expires or restarts.
- **Surplus auctions** sell coin from the protocol's buffer for the protocol token, which is burned.
- **Debt auctions** mint protocol tokens to cover debt that no collateral backs.

Every decision (pricing, fills, rounding, the auction state machine) lives in `auction_core`, a pure, `no_std`, dependency-free Rust crate that knows nothing about LEZ. The on-chain programs, the SDK, the CLI and the Basecamp app are built around it.

## Contents

- [How it works](#how-it-works)
- [Architecture](#architecture)
- [What is built](#what-is-built)
- [Quick start](#quick-start)
- [Tests](#tests)
- [Evidence](#evidence)
- [Dependencies](#dependencies)
- [Repository map](#repository-map)
- [Documentation](#documentation)
- [Licence](#licence)

## How it works

<p align="center">
  <img src="docs/assets/lifecycle.svg" alt="Life of a liquidation: a position becomes unsafe, a keeper liquidates it, a collateral auction opens, bidders fill it, and it settles" width="100%">
</p>

A bid of `coin` receives `floor(coin × P / (1 − d))` collateral, where `P` is the live feed price clamped to a band around the redemption price, and `d` is the auction's discount at that moment. The discount only rises, and it is capped at 30 %. The full model, with what happens on a bad feed, is in [pricing-model.md](docs/architecture/pricing-model.md).

The engine protects that price in several ways:

| Protection | What it does |
|---|---|
| Feed validation | Every reading is checked for age, zero price, confidence and sanity bounds. A bad feed pauses that collateral type; there is no fallback feed. |
| TWAP and deviation breaker | Each collateral type keeps a ring of up to 8 validated readings. Liquidation is refused when spot and TWAP disagree by more than a set margin. |
| Pause levels | Four levels (0 to 3) per collateral type and for the system, so an admin can stop new liquidations without stopping bids. |
| Grace period | After a feed outage, liquidations wait before resuming, so positions are not seized on the first reading back. |
| Health-aware discount cap | A position that is only slightly unsafe gets a smaller maximum discount (ADR-077). |
| Chunked liquidation | A large position is seized in parts, sized to what the system can absorb (ADR-078). |
| Solvency check | When unbacked debt passes a threshold and nothing can recover it, the engine asks the host to stop issuing new debt. The engine can freeze, never unfreeze. |

## Architecture

The decision code is shared. Two engines are built on it: the 0.4 engine, which is the primary one, and the earlier v0.2.4 engine, which the CLI and the Basecamp app still run against.

```mermaid
flowchart TB
    subgraph CORE["Pure decision code: no_std, no LEZ dependency"]
        direction LR
        AC["<b>auction_core</b><br/>schedule, quote, fills,<br/>auction state machine"]
        RC["<b>risk_core</b><br/>TWAP, pause levels,<br/>health cap, chunking"]
        EC["<b>engine_core</b><br/>messages, actor addresses,<br/>checks"]
    end

    subgraph V04["0.4 engine: LEZ v0.4.1 actors (primary)"]
        direction LR
        PROXY["Signer proxy"] --> CFG["Config"]
        CFG --> COLL["Collateral actor<br/>TWAP ring, pause, grace"]
        COLL --> AUC["Auction actors<br/>collateral, surplus, debt"]
        AUC --> ACCT["Accounting"]
    end

    subgraph EXT["Programs the engine talks to"]
        direction LR
        ORA["Oracle"]
        HOST["Host CDP<br/>F7 interface"]
        TOK["Token program"]
        CLK["Clock"]
    end

    subgraph V02["v0.2.4 engine"]
        direction LR
        PROG["auction_engine program<br/>17 instructions"]
        HOOKS["Stablecoin hooks<br/>patch series"]
    end

    SDK4["0.4 SDK<br/>plan, simulate, fit gas,<br/>send, confirm, scan"] --> PROXY
    CLI["auction-cli"] --> SDK2["auction_sdk"]
    APP["Basecamp app<br/>QML UI + core module"] --> SDK2
    SDK2 --> PROG
    PROG --- HOOKS

    COLL -. reads .-> ORA
    COLL -. reads .-> HOST
    COLL -. reads .-> CLK
    CFG -- "liquidate, freeze" --> HOST
    AUC -- "burn, transfer, mint" --> TOK

    V04 ==> CORE
    V02 ==> CORE
```

On 0.4 there are no account lists. Each actor writes only its own state, derives every actor it messages from its own stored fields, and checks the full sender of every message. One instruction is one transaction, so any refusal reverts all of it. A liquidation and the first bid look like this:

```mermaid
sequenceDiagram
    autonumber
    actor K as Keeper
    participant C as Collateral actor
    participant G as Config
    participant H as Host CDP
    participant A as Auction
    participant T as Token program
    actor B as Bidder

    K->>C: Liquidate (through the keeper's signer proxy)
    C->>C: Observe: read oracle, host and clock, validate the feed
    C->>G: liquidation context
    G->>A: Open
    G->>H: LiquidatePosition (chunk size, custody vault)
    H->>T: move collateral to the auction vault
    H->>A: Seized
    A->>T: pay the keeper reward from the vault
    Note over A: the auction is live

    B->>C: Bid
    C->>C: Observe again: the price is live on every bid
    C->>A: bid context (price, time)
    A->>T: burn the debt part, send the penalty to the buffer
    A->>T: send collateral to the bidder
    A->>G: on the final fill: settle and release
```

The design note for the 0.4 engine, with the full instruction-by-instruction mapping, is [docs/v04-port-design.md](docs/v04-port-design.md).

## What is built

| Area | Status |
|---|---|
| **0.4 engine** (`v04/`, LEZ v0.4.1) | Liquidation, bids, leftover claims, surplus and debt auctions, `settle_debt`, `check_solvency` with the host freeze, and the admin setters. Runs against our own token and oracle actors and a mock host that implements the F7 host interface. |
| **0.4 SDK** (`v04/sdk`) | A plan per instruction, simulate then send with a fitted gas limit, block-level confirmation and a scanner. |
| **Private bid** (`v04`, merged to `main` in PR #18) | Private token holdings (ADR-086) and an SDK flow: deshield from the bidder's private holdings to a one-time public account, an ordinary public bid from that account, then reshield everything it holds (ADR-087). Shown in-process with dev-mode proofs; its live `private` stage has run locally and on hosted CI, with dev-mode proofs. Amounts and timing stay public ([PRIVACY.md](docs/PRIVACY.md)). |
| **v0.2.4 engine** (root workspace) | The `auction_engine` program (17 instructions) and three hooks for the upstream stablecoin, exported as a patch series. Ran on the public v0.2.4 legacy testnet on 2026-10-17. |
| **CLI** (`cli/`) | `auction-cli`, on the v0.2.4 engine. |
| **Basecamp app** (`apps/auctions`, `modules/auction_engine`) | A `ui_qml` app and its core module, on the v0.2.4 engine. A scripted run drives the whole demo as 172 UI steps. |

Costs on LEZ v0.4.1: the most expensive measured instruction, `Liquidate`, uses at most 998,889 cycles, under 10 % of the gas cap ([v04/CYCLES.md](v04/CYCLES.md)). That figure is from before Plan 12 (the deficit ledger, the mint bucket and delayed loosening, merged on 2026-12-06). After Plan 12, and measured again after Plan 14's token change, `Liquidate` at a price of 2,000,000 measures 1,005,517 cycles (about 10.06 % of the gas cap). In three further states a live system is in (a booked shortfall, a queued engine change, a queued collateral change) it measures 1,010,011, 1,020,332 and 1,048,426 cycles (at most 10.48 %). The `Liquidate` regression budget was raised from 1,000,000 to 1,100,000 on 2026-12-04 and all of these rows are asserted against it; the budget is a regression gate at 11 % of the gas cap, not a limit (v04/CYCLES.md, "Plan 12: the `Liquidate` budget and the states it gates").

**Not built yet, or waiting on upstream:**

- **Real proofs of the private bid, and private operations beyond the bid.** The private bid is on `main` (above): it is shown in-process and its live `private` e2e stage has run locally and on hosted CI, both with dev-mode proofs. No real proof of it has been made, `E2E_PROOFS=real` has not been run, and no proving time has been measured for it. An observer still sees every amount and when it moved, so a deshield can be matched to a bid; what is hidden is which private owner funded the bid and who holds the collateral afterwards ([PRIVACY.md](docs/PRIVACY.md)). Private liquidation, settlement and system auctions are not built.
- **The real host on 0.4.** Upstream ported its stablecoin to LEZ 0.4 on 2026-12-04 (lez-programs `refactor/lez-v0.4.x`); it has no liquidation instruction, so the 0.4 engine still runs against a mock host until our hooks are ported (Plan 16, [spike S13](docs/spikes/S13.md)).
- **IDL and SPEL entrypoint on 0.4.** SPEL does not support 0.4 yet.
- **CLI and Basecamp app on 0.4.** They move once `lez_core` 0.6.0 is released.
- **A public 0.4 testnet run.** No public 0.4 testnet exists yet.

## Quick start

All commands run on Linux or WSL Ubuntu with the risc0 toolchain installed through `rzup`. Versions and prerequisites are in [v04/README.md](v04/README.md) and [DEMO.md](DEMO.md).

**0.4 engine: build and test**

```bash
cd v04
cargo test --workspace
```

**0.4 engine: end to end on a standalone LEZ v0.4.1 sequencer**

```bash
v04/scripts/e2e.sh        # stages: up, deploy, slice, system, tier2, private, down
                          # the private stage proves in risc0 dev mode unless E2E_PROOFS=real
```

**v0.2.4 engine: one-command demo**

```bash
scripts/bootstrap-lez.sh && scripts/demo.sh
```

The demo starts a standalone sequencer, deploys the programs and runs a liquidation, bids, the surplus and debt auctions, a price move and the freeze path, with checks. It needs port 3040 free and about 20 GB of disk.

**Basecamp app: install and run the scripted demo**

```bash
scripts/basecamp/install-lgx.sh /tmp/auctions-profile --setup --test apps/auctions/tests/story.mjs
```

Without `--test`, Basecamp stays open on a fresh localnet. Details are in [basecamp-app.md](docs/architecture/basecamp-app.md). Day-to-day build commands, including the WSL wrappers, are in [docs/development.md](docs/development.md).

## Tests

Counted from the source by `scripts/count-tests.py`, one row per area. CI fails if this block drifts from the source; regenerate it with `python3 scripts/count-tests.py --markdown`.

<!-- test-counts:begin -->
| Area | Tests |
|---|---:|
| 0.4 engine (v04/) | 783 |
| v0.2.4 programs | 851 |
| Shared crates | 344 |
| CLI | 85 |
| Fuzz + Kani proofs | 8 |
| Basecamp QML | 162 |
| Core module C++ | 51 |
| Python tooling | 118 |
| **Total** | 2402 |
<!-- test-counts:end -->

Counts include `#[ignore]`d tests, which named CI jobs run. The eight Kani harnesses (two in `crates/auction_core`, six in `v04/risk_core`) are written but have never been run: no Kani toolchain is installed and no CI job runs them (ADR-015).

## Evidence

| What | Where |
|---|---|
| Every RFP-014 requirement mapped to a test, document or CI job | [REQUIREMENTS.md](REQUIREMENTS.md), checked in CI by `scripts/check-requirements.py` |
| 0.4 engine on hosted CI, LEZ v0.4.1 | `v04` run 46934293572 and `v04-e2e` run 46934293721 (82 minutes, `RISC0_DEV_MODE=0`), both on `main` at `e2923e3`. The private bid (PR #18) failed its first hosted runs; PR #19 fixed them, and on `main` at `0696bad` the hosted runs are green: `v04` run 48506480167 and `v04-e2e` run 48506480214, whose `private` stage proves in dev mode (`e2e.sh` defaults to `E2E_PROOFS=dev`, which starts the sequencer with `RISC0_DEV_MODE=1` for the whole run, hosted job included); no real proof of the private bid has been made |
| v0.2.4 engine on hosted CI | Program tests, IDL drift, hook patches, cycle gate, coverage gate, reproducible guests, the end-to-end demo and a real proof of `settle_debt` ([ci.md](docs/architecture/ci.md), [real-proofs.md](docs/architecture/real-proofs.md)) |
| Public testnet run (v0.2.4 legacy, 2026-10-17) | [testnet-legacy.md](docs/architecture/testnet-legacy.md) |
| Basecamp app, scripted run | Passed in Basecamp `e09962f5` and in master `c154375` (2026-11-06), every figure checked against `auction-cli` ([basecamp-app.md](docs/architecture/basecamp-app.md)) |
| Red-team pass (2026-10) | 0 Critical, 0 High, 0 Medium; 6 Low (all off-chain) and 6 Info ([redteam-2026-10.md](docs/security/redteam-2026-10.md)) |
| Threat model | [THREAT_MODEL.md](THREAT_MODEL.md) |
| Cycles, fees and transaction sizes | [v04/CYCLES.md](v04/CYCLES.md) for 0.4; [CYCLES.md](CYCLES.md) for v0.2.4, with a 10 % regression gate |
| Submission index with hashes (v0.2.4 PoC) | [SUBMISSION.md](SUBMISSION.md) |

## Dependencies

What the engines build against today, and what happens if a dependency is late or changes. "Not pinned" means nothing in the repository pins a version.

| Capability | Built against today (version/commit) | If late or changed | Where the interface is isolated |
|---|---|---|---|
| Price feed | 0.4: our oracle actor with a relay publisher (`v04/programs/oracle_core`). v0.2.4: the vendored `twap_oracle` core from lez-programs `64c01210` (`programs/UPSTREAM.md`) | The engine validates every reading (age, zero price, confidence, band around the reference price) and pauses the collateral type on a bad feed, with no fallback (ADR-005); another feed program needs only a new reader | `v04/engine_core/src/feed.rs` and the guest's `engine/observe.rs`; on v0.2.4 `programs/auction_engine/src/feed.rs` and `observe.rs` |
| Host CDP | 0.4: a mock host that implements the F7 interface at host interface v3 (`v04/programs/mock_host_core`; `LiquidatePosition` carries `max_debt` and `min_remainder`, so it can seize part of a position, and `max_debt = u128::MAX` reproduces v2; safety is judged in collateral per coin, [hooks.md](docs/architecture/hooks.md)), because the upstream 0.4 stablecoin (lez-programs `refactor/lez-v0.4.x`, ported 2026-12-04) has no liquidation instruction. v0.2.4: the vendored stablecoin, lez-programs `64c01210`, with our three hooks | Port our three hooks to the upstream 0.4 stablecoin as a patch series and run the engine against that; keep the mock for the engine's own unit tests (Plan 16) | The F7 host messages (`v04/programs/mock_host_core/src/lib.rs`); on v0.2.4 the hook patch series `patches/stablecoin/` ([hooks.md](docs/architecture/hooks.md)) |
| Collateral and stable token programs | 0.4: our token actor port, one holding actor per owner and definition (`v04/programs/token_core`, ADR-062). v0.2.4: the vendored token program, lez-programs `64c01210` | Swap in upstream's 0.4 token program when it exists; on v0.2.4 the engine checks every definition it is given (`WrongDefinition`, `ProtocolTokenMismatch`); on 0.4 the definitions come from the config and a host that disagrees is refused (`HostMismatch`, `v04/engine_core/src/check.rs`) | `v04/programs/token_core/src/lib.rs`; on v0.2.4 `token_program_id` in the engine config |
| Admin authority (RFP-001) | Not pinned: no RFP-001 implementation is used. The engine admin and the host admin are user keys held by the operator ([THREAT_MODEL.md](THREAT_MODEL.md)) | Adopt the RFP-001 authority when it lands. Today a PDA or multisig host admin cannot call `set_liquidation_engine` (top-level only, ADR-026) | 0.4: the signer proxy `(admin, E)` in front of the config (design note §3); v0.2.4: the `admin` signer of the engine's admin instructions |
| Freeze authority (RFP-002) | Not pinned: no RFP-002 implementation is used. The host's existing freeze authority (a user key) unfreezes; the engine only freezes, through `engine_freeze_new_debt` | Route the freeze through the RFP-002 authority when it lands; the engine never unfreezes, so only that one call changes | The host freeze hook: `engine_freeze_new_debt` (v0.2.4), `EngineFreezeNewDebt` (0.4) |
| Runtime (LEZ) | 0.4: LEZ `v0.4.1` (`v04/Cargo.toml`), Rust 1.98.1, risc0 3.1.0. v0.2.4: LEZ `v0.2.4` (tag in the root `Cargo.toml`; commit `47eba256` in `scripts/submission-hashes.sh`), Rust 1.94.0, risc0 3.0.5 | Re-pin the tag and re-run `v04.yml` and `v04-e2e.yml`. No public 0.4 testnet exists yet (design note §8, task 14) | The `v04/` workspace pins LEZ in `v04/Cargo.toml` (the `*_core` crates repeat the tag); `auction_core` and `auction_engine_params`, shared with v0.2.4, do not depend on LEZ |
| Framework (SPEL) | v0.2.4: SPEL `1ef0500f` (the programs' `Cargo.toml` files). 0.4: none; SPEL has no 0.4 support, so the guest uses `actor_entrypoint!` directly | Move the 0.4 guest to the SPEL entrypoint, IDL and client when SPEL supports 0.4 (design note §8, task 15) | The engine guest's entrypoint; the decision code in `engine_core` and `auction_core` does not use SPEL |
| Wallet / core module (`lez_core`) | `lez_core` 0.4.1, `logos-execution-zone-module` `acf0cd50` ([basecamp-app.md](docs/architecture/basecamp-app.md)), used by the v0.2.4 Basecamp module. The 0.4 SDK signs with LEZ's own `wallet` crate at `v0.4.1` | `lez_core` 0.6.0 (upstream PR #72) changes `send_generic_public_transaction`; the CLI, FFI and module move to it once it is released (design note §8, task 11) | `modules/auction_engine/src/auction_engine_impl.cpp` and `lez_args.h`, where the module calls `send_generic_public_transaction` |

## Repository map

| Path | What it holds |
|---|---|
| `crates/auction_core` | The pure decision code shared by both engines |
| `crates/` (others) | Engine parameters, the v0.2.4 SDK and the FFI used by the Basecamp module |
| `v04/` | The 0.4 engine: its own cargo workspace with `engine_core`, `risk_core`, the guest programs, the test harness and the SDK |
| `programs/` | The v0.2.4 engine program, the vendored upstream programs and the integration tests |
| `patches/stablecoin/` | The three host hooks as a patch series for upstream |
| `cli/` | `auction-cli` |
| `apps/auctions`, `modules/auction_engine` | The Basecamp app and its core module |
| `scripts/` | Demo, end-to-end, CI helpers and the requirement and test-count checkers |
| `fuzz/`, `tools/differential/` | Fuzz targets and an independent Python model the Rust core is checked against |
| `spikes/` | The experiments that settled each open platform question before code was written |
| `docs/` | Architecture, decisions, research, security and specs (see below) |

## Documentation

**Start here**

- [docs/v04-port-design.md](docs/v04-port-design.md): the 0.4 engine's design and status table
- [docs/architecture/pricing-model.md](docs/architecture/pricing-model.md): how an auction is priced, bad feeds, extractable value and costs
- [REQUIREMENTS.md](REQUIREMENTS.md): the RFP-014 requirements, each mapped to evidence
- [docs/PROPOSAL.md](docs/PROPOSAL.md): the RFP-014 proposal (milestones, budget, what is built and what is left), with a dated update log
- [docs/design-log.md](docs/design-log.md): every design decision, ADR-001 to ADR-087

**Architecture**

- Core: [auction state machine](docs/architecture/core.md), [fixed-point arithmetic](docs/architecture/math.md)
- Programs: [engine program](docs/architecture/programs.md), [stablecoin hooks](docs/architecture/hooks.md), [per-instruction security checklist](docs/architecture/security-checklist.md)
- Parameters and errors: [F8 parameter audit](docs/architecture/f8-parameters.md), [refusal codes](docs/architecture/refusal-codes.md) (generated)
- Clients: [SDK](docs/architecture/sdk.md), [CLI](cli/README.md), [Basecamp app](docs/architecture/basecamp-app.md)
- Operations: [CI](docs/architecture/ci.md), [real proofs](docs/architecture/real-proofs.md), [localnet](docs/architecture/localnet.md), [legacy testnet](docs/architecture/testnet-legacy.md), [deployments](DEPLOYMENTS.md), [demo](DEMO.md)

**Security and privacy**

- [THREAT_MODEL.md](THREAT_MODEL.md), [red-team pass](docs/security/redteam-2026-10.md), [privacy](docs/PRIVACY.md)

**Background**

- Specs: [the original PoC design](docs/specs/2026-10-01-rfp014-auction-engine-poc-design.md), [the Basecamp app](docs/specs/2026-10-17-plan-4-basecamp-app-design.md), [the competitive upgrade](docs/specs/2026-11-07-rfp014-competitive-upgrade-design.md), [the Tier 2 engine](docs/specs/2026-11-08-tier2-engine-design.md), [the private bid](docs/specs/2026-12-07-private-bid-design.md)
- Research: [liquidation engines on EVM chains](docs/research/2026-11-07-evm-engines.md), [on non-EVM chains](docs/research/2026-11-07-non-evm-engines.md), [the stablecoin CDP, oracle and hook design](docs/research/research-2-stablecoin.md), [the LEZ 0.4 port](docs/research/2026-10-31-lez-0.4-port-research.md), [all notes](docs/research/)
- Spikes: [docs/spikes/](docs/spikes/), with the code in [spikes/](spikes/)
- Upstream drafts, not yet filed: [docs/outreach/](docs/outreach/)
- Superseded: [the LEZ v0.3 port plan](docs/v03-port-plan.md), written before the 0.4 port and never started

## Licence

MIT OR Apache-2.0.
