# v04 — the auction engine on LEZ v0.4.1

A separate cargo workspace (the root one, on LEZ v0.2.4, lists `v04` in `exclude`). Design:
[`docs/v04-port-design.md`](../docs/v04-port-design.md); plans: Plan 5 (the liquidation slice), Plan 6
(holdings per owner and definition, system auctions and solvency), Plans 9 to 11 (Tier 2), Plan 13 (the
re-port from LEZ v0.4.0-rc1 to v0.4.1), Plan 14 (the private bid); decisions: ADR-056 to ADR-094 in
[`docs/design-log.md`](../docs/design-log.md) (the v0.4.1 port: ADR-083 to ADR-085; the private bid: ADR-087,
ADR-093, ADR-094).

| Path | What |
|---|---|
| `programs/methods` | the guest programs, embedded as `<NAME>_ELF` / `<NAME>_ID` by `risc0_build` |
| `programs/methods/guest` | the guest crate (its own workspace, built for `riscv32im-risc0-zkvm-elf`): engine, token, oracle, mock host, relay, test guests |
| `programs/{token,oracle,mock_host}_core` | the message and state types those guests speak |
| `engine_core` | the engine's messages, actor addresses, states and pure decision code (calls into `crates/auction_core`) |
| `harness` | `harness::Chain`: an in-process `lee::V03State` with our guests and the clock program, signed sends, simulation (`cycles`) and harness-set time (`set_now_ms`); `World`, the deployed token, oracle, mock host and engine the tests share |
| `sdk` | plans per instruction (`builder`: the slice; `system`: the system instructions), `simulate_with` over any state source, `fit_gas`, and `simulate` / `send` / `confirm` over a live sequencer; `private`: the private bid's plans and its resumable state machine, and `private::direct`, the bid in one transaction; `session::private`: the prover that proves and sends them, or proves now and sends later |
| `sdk/examples/slice.rs` | the slice end to end on a live sequencer |
| `sdk/examples/system.rs` | `settle_debt`, one debt auction, one surplus auction and `check_solvency` on a live sequencer |
| `sdk/examples/tier2.rs`, `sdk/examples/private.rs`, `sdk/examples/direct.rs` | the Tier 2 steps, the private bid, and the private bid in one transaction, on a live sequencer |
| `upstream_host_tests` | a crate outside this workspace that builds the patched Logos stablecoin: the engine's tests against it, in-process, and its live examples (`logos`, `logos_system`, `logos_private`) |
| `scripts/e2e.sh` | standalone sequencer, deploy, run the examples |
| `CYCLES.md` | cycles and fees per instruction |

## Build and test

Needs Rust 1.98.1 (pinned in `rust-toolchain.toml`, as LEZ v0.4.1) and the risc0 toolchain
(rzup: r0vm 3.1.0, `.github/actions/install-risc0` with `r0vm: "3.1.0"`; with 3.0.5 left as the rzup
default for the v0.2.4 workspace, point `RISC0_SERVER_PATH` at the 3.1.0 `r0vm`, spike S10) for the
guests; `risc0_build`
compiles them with the local toolchain, no Docker. librocksdb-sys (via LEZ) needs libclang; the
wallet crate links libpcsclite.

On a clean Ubuntu 22.04 or 24.04 machine:

```bash
sudo apt-get install -y build-essential clang libclang-dev pkg-config libssl-dev libpcsclite-dev python3 git curl
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh     # Rust; rust-toolchain.toml picks the version
curl -L https://risczero.com/install | bash        # then open a new shell
rzup install rust 1.94.1 && rzup install cpp 2024.1.5 && rzup install cargo-risczero 3.0.5 && rzup install r0vm 3.1.0
rzup default r0vm 3.1.0 && rzup default cargo-risczero 3.0.5
```

```bash
cd v04
RISC0_DEV_MODE=1 cargo test --workspace                        # builds the guests, then runs everything in-process
RISC0_SKIP_BUILD=1 cargo clippy --workspace --all-targets -- -D warnings   # ruling R-2b
cargo test -p harness --test cycles -- --nocapture             # the CYCLES.md table
```

Memory-constrained machines: `CARGO_BUILD_JOBS=2`. The first build compiles LEZ and takes 15-20 minutes with two jobs. `Cargo.lock` (and the guest's
`programs/methods/guest/Cargo.lock`) started from LEZ v0.4.0-rc1's own lockfile (Plan 5) and were
re-resolved against the v0.4.1 tag in Plan 13 (one `risc0-zkvm`, 3.1.0). `crates/auction_engine_params`
pins risc0-zkvm 3.0.5 for the v0.2.4 guest, so the workspace compiles its unchanged sources through the
twin manifest `params/` (ADR-085).

CI: `.github/workflows/v04.yml` runs fmt, clippy (default features, then `sdk` with `--features session`),
the guest build (`cargo build -p methods`) with every guest ELF checked against LEZ v0.4.1's deploy limits
(`scripts/check-elf-limits.sh`), `cargo test --workspace`, and `cargo test -p sdk --features session` (the
session-plan tests the workspace run leaves out) on changes under `v04/`,
`crates/auction_core/` or `crates/auction_engine_params/`. The e2e below also runs on hosted runners
(`.github/workflows/v04-e2e.yml`: pushes to `main` that touch those paths, weekly, and on dispatch). The job
runs the public stages against a sequencer at `RISC0_DEV_MODE=0` (`E2E_PROOFS=real`). The private and
direct stages run after them on a second sequencer in dev mode. A second job does the same with the patched Logos
stablecoin (the five `logos` stages); it has not run on a hosted runner yet. The first job needs a LEZ build and about 75 minutes of 15 s blocks (an
estimate; not re-timed since the delay stage was added; the private stage took 8m32s in dev mode on 2026-12-24).

## End to end on a standalone sequencer

```bash
v04/scripts/e2e.sh              # from the repository root; or in stages: up, deploy, slice, system, tier2, private, direct,
                                # logos, logos-system, logos-average, logos-private, logos-direct, down
```

`e2e.sh` builds (or reuses) LEZ v0.4.1's `sequencer_service` (standalone) and `wallet`, builds the
guests and the example, sets up a fresh sequencer home from `lez/sequencer/service/networks/local.json`,
imports the genesis-funded public dev key A as the fee payer, deploys token, oracle, mock host, relay and
engine with `wallet program-loader deploy` (each guest first checked against the deploy limits by
`scripts/check-elf-limits.sh`; the segment count is computed from the ELF size, since v0.4.1 has no dry
run, ADR-085), runs
`cargo run -p sdk --example slice`, then `cargo run -p sdk --example system`, and stops the sequencer with
`pkill -x sequencer_servi`. It exits non-zero on any failed step and expects `slice complete` and
`system complete`. The `system` stage needs the `up` and `deploy` stages (it reads
`$E2E_HOME/programs.env`) but not the slice: the system example derives its keys from `RUN_TAG` + `/system`,
so it creates its own token definitions, oracle, mock-host params and engine config on the same deployed
programs.

The `private` stage (`cargo run -p sdk --features session --example private`, ADR-093) runs the private
bid through the SDK on the Logos token: a holder shields native money and stablecoin into a private account
P, a second private account Q opens its collateral holding, and the flow deshields to a one-time account F. Then a
position is liquidated, and the flow bids on it from F (F signs and pays its own fee), claims the collateral the
engine paid to Q's alias, and sends what F has left back to P. Each privacy-preserving transaction is proved and sent by
`sdk::session::private::Prover` against the deployed guests. It expects `private ok: deshield <tx>,<tx> bid <tx>
claim <tx> reshield <tx>,<tx>` and `private complete`, and checks that the bid filled, that F ends empty, that each
proof paid its fee inside itself, and that a rescan of the wallet's key chain finds both private accounts as they
should be. **By default no real proof is made:**
`E2E_PROOFS=dev` (the default, and what CI uses for this stage) proves in risc0 dev mode and starts the sequencer with
`RISC0_DEV_MODE=1`, whose verifier accepts dev-mode receipts (LEZ's own integration tests run the same
way). With the default the sequencer runs in dev mode for the whole local run, every stage and not only `private`; the
other stages send public transactions only, which carry no proof, so it does not affect them. The
private stage needs a fresh `up`: its key sets derive deterministically from the e2e wallet's seed, so a
second run on the same sequencer would try to create the same private account again. The circuit and the
guests still execute, so the fees, the classifier and the settlement are the sequencer's own.
`E2E_PROOFS=real v04/scripts/e2e.sh` proves for real (set before `up`; much slower, an owner run: the private
stage took 2 h 12 min on four cores on 2026-12-24). Amounts are public: what the flow hides is which private owner funded F, and who holds the
collateral afterwards. The stage ran on 2026-12-24 on a standalone sequencer on a Linux machine, with dev-mode proofs and with real ones. Hosted CI runs it with dev-mode proofs, first green in `v04-e2e` run 51681751622 (2026-12-24, `8af3a9c`).

The `direct` stage (`--example direct`, ADR-094) runs the private bid in one transaction. It proves a bid for a
moment `DIRECT_LEAD_S` seconds ahead (90 with dev-mode proofs, 2700 with real ones), checks that the prover
refuses to send it early, saves it, and has a new prover pick it up from the file and send it when the moment
comes. A second bid's proof also claims what the first one won (`DIRECT_SECOND_BID=0` leaves it out), and the last
payout is claimed on its own. It expects `public ok:`, `direct ok: bid <tx>,<tx> claim <tx>` and `direct complete`.
Like `private` it runs once per `up`, and both can run on the same one.

The five `logos` stages (ADR-095, ADR-096) run the engine with the patched Logos stablecoin instead of our mock host. They
fetch upstream's pinned commit, apply `patches/stablecoin-v04` and build that stablecoin with the examples in
`upstream_host_tests/examples` (`LEZ_PROGRAMS_DIR` names an existing clone at exactly that state). Each stage deploys a
stablecoin of its own, because one can be initialised once, and a price source. That is a test one, the `price_probe`
guest, except in `logos-average`, which deploys Logos's averaging oracle from the same clone. Each runs once per `up`.

| Stage | What it runs | Expects |
|---|---|---|
| `logos` | a healthy position refused, a liquidation, a partial and a final bid, the owner's claim; then a lot that raises less than its debt, the freeze, a refused borrower and the unfreeze | `auction ok:`, `freeze ok:` |
| `logos-system` | a shortfall and the debt auction that covers part of it, the rest paid from a real penalty, then a surplus auction | `debt auction ok:`, `surplus auction ok:`, `system ok:` |
| `logos-average` | a collateral auction priced by Logos's averaging oracle, recorded and published while the auction runs, after the market moved by 8 % | `average ok:` |
| `logos-private` | the `private` stage's code on this stablecoin | `private ok:` |
| `logos-direct` | the `direct` stage's code on this stablecoin | `public ok:`, `direct ok:` |

```bash
v04/scripts/e2e.sh up && v04/scripts/e2e.sh deploy && v04/scripts/e2e.sh logos && v04/scripts/e2e.sh down
```

`LOGOS_PRICE=average` runs `logos-private` and `logos-direct` on the averaging oracle too. `LOGOS_AVERAGE_WINDOW_MS` is
its window, 20,480,000 ms by default. The oracle takes an entry every window / 2,048 and refuses to publish when the
newest one is older than four of those steps, so the default takes one at every 15 s block and forgives two missed ones.

`SLACK_MS` (the config's clock slack, ADR-058) defaults to 60 s in the example; the in-process harness uses
6 s (`harness::world::SLACK_MS`). A 15 s-block sequencer needs at least 60 s, since a claim must lie within
`slack` of a clock that only moves once per block. `CLOCK_GRANULARITY_MS` (the step the engine reads the
clock at, ADR-083) defaults to 1 s in the examples and must lie in `1..=SLACK_MS + 1`; a claim is accepted
while the engine's rounded reading is at most `SLACK_MS - CLOCK_GRANULARITY_MS + 1` past it.

The example sends every transaction through the SDK (simulate, `gas_limit = ceil(1.2 × cycles)`,
`max_fee` at the next block's price ceiling, send, confirm by the block's `reverted` list) and prints
each hash, the simulated cycles, `gas_limit` and the fee actually charged (the payer's balance before
and after). It asserts the auction is `Settled` after the final bid and the auction vault is empty after
the leftover claim.

### Recorded run (2026-11-01, LEZ v0.4.0-rc1, `networks/local.json`, base fees 8 / 8)

Two runs (one in stages, one `e2e.sh` end to end, each on a fresh sequencer) gave identical cycles,
gas limits and fees. Engine instructions of the staged run below; the other 14 transactions are setup: 2 token
definitions, oracle init and 3 price publications, mock-host init and bind, and 2 × (fund owner, open position,
generate debt). Every transaction applied first time; the fee charged
matched `cycles × 8 + wire bytes × 8` in the recorded runs (the example asserts fee ≤ `max_fee`).

| Instruction | Block | Simulated cycles | CYCLES.md | gas_limit | Fee charged |
|---|---|---|---|---|---|
| Init | 63 | 178,715 | 178,715 | 214,458 | 1,439,688 |
| SetCollateral | 64 | 309,596 | 309,596 | 371,516 | 2,485,352 |
| Liquidate | 71 | 772,290 | 772,287 | 926,748 | 6,189,968 |
| Bid (partial) | 75 | 363,526 | 363,522 | 436,232 | 2,919,856 |
| Bid (final) | 76 | 498,376 | 498,372 | 598,052 | 3,998,656 |
| ClaimLeftover | 77 | 109,917 | 109,917 | 131,901 | 886,048 |

End state: auction `Settled`, debt raised 600,000, penalty 60,000, collateral sold 337,506, leftover
162,469 claimed by the owner, auction vault 0. The 3-4 extra cycles on the time-dependent instructions
come from the claimed time (epoch milliseconds on the sequencer, 1,000,000 in the harness), not from
storage. 20 transactions cost 22,262,464 in fees. `SettleEmpty` is covered in-process only.

### Recorded system run (2026-11-04, same setup, `e2e.sh all` on a fresh sequencer)

The slice ran first (20 transactions, `slice complete`; engine cycles within 21 of CYCLES.md's slice rows),
then `examples/system.rs`: 27 transactions, every one applied first time, `system complete`, 31,670,544 in
fees. Engine instructions below; the other 17 are setup: 2 token definitions, 2 oracle (init, price), 2
mock-host (init, bind), 3 × (fund owner, open position, generate debt) and the 2 donations to the buffer.

| Instruction | Block | Simulated cycles | CYCLES.md | gas_limit | Fee charged |
|---|---|---|---|---|---|
| Init (protocol token, genesis) | 75 | 242,292 | — (no token: 216,571) | 290,751 | 1,949,728 |
| SetCollateral | 76 | 325,819 | 325,765 | 390,983 | 2,615,136 |
| Liquidate (lot 3) | 81 | 841,174 | 839,357 | 1,009,409 | 6,741,544 |
| SettleEmpty | 82 | 210,141 | 208,291 | 252,170 | 1,686,432 |
| StartDebt (buffer holding absent, `Pda` evidence) | 86 | 217,757 | 217,756 | 261,309 | 1,749,224 |
| TakeDebt (whole lot, 500) | 87 | 263,328 | 271,617 | 315,994 | 2,116,216 |
| SettleDebt (`u128::MAX`, burns 9,500) | 92 | 210,647 | 206,767 (burns 100) | 252,777 | 1,690,800 |
| StartSurplus | 94 | 255,298 | 255,298 | 306,358 | 2,049,032 |
| TakeSurplus (whole lot, 500) | 95 | 236,967 | 243,063 / 245,296 (two takes of 250) | 284,361 | 1,905,840 |
| CheckSolvency (`Healthy`, no burn) | 96 | 177,785 | — (with a burn: 218,253) | 213,342 | 1,427,840 |

This run predates the final fix round, whose `protocol_def` check (refusing the config's own protocol
definition as stablecoin or collateral) adds about 1.8k cycles to `Init` and `SetCollateral`; the re-run after
it gave `Init` 244,095 and `SetCollateral` 327,635, every other engine row unchanged, 31,699,608 in fees.
`Init` has since gained the host-parameter read (ADR-065): in-process it costs 269,226 cycles in 9 executions
(was 216,571 in 7); the sequencer runs above predate it.

End state: shortfall `U` = 10,000 booked by the empty lot-3 auction; the debt take burned 500 stablecoin and
minted 325 protocol tokens (30 % growth after more than a second); 9,500 donated and settled, `unbacked_debt`
0; 1,500 donated, the surplus lot of 500 taken for 200 protocol tokens; both auctions `Ended`, host not frozen,
protocol supply 10,125 = genesis 10,000 + 325 − 200, all held by the taker. Rows whose scenario matches
CYCLES.md (`StartDebt`, `StartSurplus`) agree to the cycle. The others differ by scenario (likely causes, not
measured one by one: a config with the protocol token is larger to decode (`SetCollateral`, `Liquidate`,
`SettleEmpty`, about +1,850), a bigger burn (`SettleDebt`), one whole-lot take instead of a partial one
(`TakeSurplus`), and a taker whose holdings differ from the harness's (`TakeDebt`)). Every system transaction
stays under 3 % of the cap.

## What this slice proves

- The design note's conversation model carries the engine's liquidation path on LEZ 0.4: `Init`,
  `SetCollateral`, `Liquidate`, partial and final `Bid`, `SettleEmpty` and `ClaimLeftover` run as actor
  conversations against our token (the Logos token since PR #28), a minimal oracle and a mock CDP host, in-process and on a sequencer.
- Authorization holds by whole-actor `from` checks, with no authority PDAs (ADR-056, ADR-057); the ported
  security tests cover impostor programs, attacker-account engine actors, a rogue config, replies outside a
  pending phase and a host that never replies.
- Claimed time against the clock (ADR-058; on v0.4.1 checked against the clock's rounded reading,
  ADR-083), one bid message (ADR-059) and the host's `Seized` report
  (ADR-060) keep R6 and the reservation invariants after every step.
- Every instruction fits under the 10M gas cap (`Liquidate`, the largest: 948,895 cycles, 9.5 %, under the
  legacy preset, and 998,889, 9.99 %, at a price of 2,000,000 under the Tier 2 preset, on LEZ v0.4.1 after
  Plan 13; CYCLES.md), and simulate-then-send predicts what the sequencer charges (ADR-061).
  Plan 12 (merged on 2026-12-06): `Liquidate` at a price of 2,000,000 measures 1,005,517
  cycles (10.06 %), and up to 1,048,426 (10.48 %) while a shortfall is booked or a change is queued (measured
  again after the token's private holdings). The
  `Liquidate` budget was raised from 1,000,000 to 1,100,000 on 2026-12-04 and now also gates those states.
  The budget is a regression gate at 11 % of the gas cap, not a limit (CYCLES.md, "Plan 12: the `Liquidate`
  budget and the states it gates"). The full workspace test and the live end-to-end run passed for Plan 12
  on 2026-12-06.

## What Plan 6 proves

- **Junk tokens cannot block a debit.** A holding is one token actor per `(owner, definition)` (ADR-062), so
  junk credited to a host vault, an auction vault or the buffer leaves liquidation and bid costs unchanged,
  and no credit can pre-block a definition address.
- **The rest of the first milestone runs on 0.4** (design note §8): `set_engine_params`, `observe_feed`,
  `settle_debt`, surplus and debt auctions (start, take, close) and `check_solvency` with the host freeze, as
  conversations rooted at the config with one Read block at the accounting (ADR-063). The protocol token is
  the engine's PDA definition, created at `Init` with the config as minter; a debt take mints through it.
- **Invariants and security carry over.** R6, the reservation invariants and the new system-auction
  invariants hold after every step; impostor, rogue-config, forged-message and read-window tests cover the
  new internal message (`harness/tests/security_system.rs`, `security_surplus.rs`).
- **Keepers are not griefable cheaply.** SDK system plans declare the actors a run may touch (ruling R-8b),
  so a 1-unit buffer donation cannot revert a pending `CheckSolvency` or start; every system op fits under 3 %
  of the gas cap (CYCLES.md).
- **On a sequencer.** `examples/system.rs` runs `settle_debt`, one debt auction (started while the buffer
  holding's account is absent, with its `Pda` evidence), one surplus auction and `check_solvency` on the
  standalone sequencer (recorded run below).

## What Plan 11 adds

- **A health-aware discount cap** (ADR-077). At `Seized` the engine caps the auction's schedule by how far
  below the host's minimum ratio the seized part is, so a barely unsafe owner is sold at no more than
  `health_floor_bps` and a deeply under-water one keeps the full schedule. Computed once and written into the
  auction: a later `SetCollateral` does not change a live auction. Its pure rule is `risk_core::health`; the
  Kani harness for it (`health_cap_within_floor_and_schedule`) is written but has not been compiled or run
  (Kani is not installed), so the bounds property is checked by its proptest twin only.
- **Chunked liquidation and host interface v3** (ADR-078). With `max_liquidation_debt > 0` an oversized
  position is liquidated in room-fitted chunks under increasing nonces; `LiquidatePosition` carries `max_debt`
  and `min_remainder` (`max_debt = u128::MAX` is v2). The mock host's price convention is corrected to
  collateral per coin, and the harness's host ratio is now 200 % (`MIN_CR_RAY = 2 * RAY`).
- **A stairstep schedule preset** (ADR-079): `risk_core::presets::stairstep_private()`, a price that holds still between a deshield and the bid.
- **Migration.** Local 0.4 state does not decode after Plan 11: `RiskArgs` and the messages and states listed
  in `docs/v04-port-design.md` §3 gained appended fields. In particular an observation in flight
  (`PendingObserve`) from before the change does not decode. Recreate local state; tags are unchanged.
- **Evidence scope.** The `tier2` stage of `scripts/e2e.sh` printed `health_cap ok: 500` and
  `chunks ok: nonces 0,1` when run locally on 2026-11-24. There is no hosted CI run for Plan 11 yet, and the
  workspace test run for Plan 11 has not been recorded yet. Cycles are re-measured in `CYCLES.md` ("Plan 11
  re-measure"); every budget holds.

## What Plan 13 changes (LEZ v0.4.0-rc1 to v0.4.1)

- **Time** (ADR-083). rc1's clock `AssertTimestamp` is gone. The engine keeps the caller's claim `now_ms`,
  reads the clock's timestamp rounded down to the config's `clock_granularity_ms` (`ReadTimestamp`, a new
  `Init`/`SetSlack` parameter in `1..=slack_ms + 1`) and checks the claim against the reply itself; a claim
  outside the window is refused with 6078 (`ClockClaim`). At granularity 1 the window is rc1's.
- **Authority** (ADR-084). Grants are no longer handed down: the engine attaches a signer's grant only to
  the payer's token actor `(payer, T)` on the sends that debit it, and the SDK marks `Signer` only on the
  signer's engine proxy or, for a payer, its token actor.
- **The re-pin** (ADR-085): LEZ v0.4.1, risc0-zkvm 3.1.0 (r0vm 3.1.0), zone-bound signatures, the deploy
  limits checked in CI, and the `params/` twin of the frozen `auction_engine_params`.
- **Migration.** Local 0.4 state from rc1 does not decode: `ConfigState`, `ObserveCtx`, `SystemCtx` and
  `PendingObserve` gained appended fields. Recreate local state.
- **Evidence scope.** The e2e (`slice`, `system`, `tier2`) passed on a standalone v0.4.1 sequencer run locally
  on 2026-12-01 (no 6078 refusal at a 1 s granularity, 100 transactions, none reverted). The first hosted run
  on v0.4.1 came later (run 46934293721). Cycles are re-measured in `CYCLES.md` ("Plan 13 re-measure"): `SetPauseLevel`'s
  budget rose from 400,000 to 470,000, and the other budgets hold.

## What Plan 14 adds (the private bid)

Plan 14 built it on our own token. The engine has moved to upstream's token since (ADR-091), and the bid with it
(ADR-093, next section). The first two bullets below describe the first version.

- **Private holdings of the token** (ADR-086). `TokenMsg::TransferHeld` and `DebitAction::TransferTo` let a
  balance sit on the token program's private PDA bound to the existing holding seed. Two checks are wider (a
  debit from the owner a holding records, a credit at a receiver the holding seed authorises) and one guard is
  new (a holding refuses a payment to the owner it records). The engine's source is unchanged; its image and
  the mock host's moved because they compile the token's message types (`CYCLES.md`, "Private holdings of the
  token"; no budget moved).
- **The private bid** (ADR-087, closes D13-1). `sdk::private`: two deshields (native money for fees, then the
  stablecoin) from the bidder's private holdings to a one-time public account F, each paying its fee in its
  proof; the ordinary public bid, signed and paid by F; then reshields of everything F holds to fresh owner and
  holding aliases of the bidder's key set, with a receipt per holding. No proof reads the clock, so
  `recommended_clock_granularity` returns 1 and the stairstep preset is no longer tied to a proving time.
- **Evidence of that version.** `harness/tests/private_probe.rs`, `private_holdings.rs` and
  `private_holdings_guards.rs` still run, on our own token. Its whole flow ran locally and on hosted CI with
  dev-mode proofs (`v04-e2e` run 48506480214 on `main` at `0696bad`), and is replaced by the one below.

## The private bid on upstream's token (ADR-093)

- **Two private accounts, no change to the engine or the token.** P holds stablecoin and native money, Q the
  collateral. The stablecoin deshield registers an alias of Q, the bid names it, and the engine's payment waits on
  the chain until Q claims it. What F has left goes back to P. P pays for every proof inside the proof.
- **Evidence scope.** In-process with dev-mode proofs (`RISC0_DEV_MODE=1`: the circuit and the guests execute and
  settlement runs, no real proof is made): `harness/tests/private_upstream_token.rs`, `private_bid_engine.rs`,
  `sdk/tests/private_bid/` (the whole flow against a liquidated position, a stop at every step, and what a stranger
  can do to it). With no proof at all: `sdk/tests/private_plans/`. The stage ran on 2026-12-24 on a standalone sequencer on a Linux machine, with dev-mode proofs, and on hosted CI the same way (`v04-e2e` run 51681751622, 2026-12-24). On 2026-12-24 the whole private bid also ran with real proofs on a standalone sequencer with dev mode off (`E2E_PROOFS=real`), on a four-core Linux machine: nine proofs, three to set up and six of the flow, 10 to 20 minutes each, 2 h 12 min for the stage. What stays public, and what
  the bidder must keep secret: [`docs/PRIVACY.md`](../docs/PRIVACY.md).

## The private bid in one transaction (ADR-094)

- **One transaction, no one-time account.** The root is the engine's public `Bid`; the proof covers the payment out
  of P, names an alias of P as the bidder and binds an alias of Q for the payout. No change to the engine or the token.
- **Proved before its moment.** The bid's time claim is a moment picked ahead, so a slow prover does not make it late.
  `sdk::session::private::Prover::prove_at` makes the transaction, `Proved` keeps it, `send_proved` runs the bid once
  more on the live state without a proof and sends it only if it would do exactly what was proved.
- **One proof a bid.** The next bid's proof can claim earlier payouts, up to five.
- **Evidence scope.** In-process with dev-mode proofs: `harness/tests/private_direct_bid.rs`,
  `sdk/tests/private_bid/direct.rs`. With no proof: `sdk/tests/private_plans/direct.rs`. On a standalone sequencer:
  the `direct` stage, on 2026-12-24 with dev-mode proofs (two bids) and with real ones (one bid; its proof took 28 minutes). On hosted CI with dev-mode proofs (`v04-e2e` run 51681751622, 2026-12-24). Not on a public testnet.

## Deferred

- **The IDL.** SPEL v0.8.1 (2026-12-04) supports LEZ v0.4.1 and generates an IDL (version 2) from a program's core
  crate. The engine does not use it yet; tests pin its message variant indices meanwhile.
- **Native collateral.** Collateral is a `T` token; native collateral would need Read + exact `Transfer`
  instead of `Sweep` (design note §6).

## Time in-process

`V03State` has no block producer, so nothing ticks the clock program. `Chain::set_now_ms(ms)` does
what the sequencer's per-block tick leaves behind: it writes `ClockAccountData { block_id, timestamp: ms }`
into the clock program's actor state on the one clock account (`CLOCK_PROGRAM_ACCOUNT_ID`; rc1 had three),
and later sends run at timestamp `ms`. `Chain::clock()` is the clock actor the engine reads with
`ReadTimestamp` (ADR-083).
