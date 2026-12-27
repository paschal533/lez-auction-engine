# Where the engine stands against RFP-014 (text of 22 December 2026)

This page follows the numbering of the [current RFP-014 text](https://github.com/logos-co/rfp/blob/a7c9bed/RFPs/RFP-014-liquidation-auction-engine.md).
It says what is done, what is partly done and what has not been started. [REQUIREMENTS.md](../REQUIREMENTS.md) maps the
older October text to tests and stays as the evidence index.

"0.4" is the engine on LEZ v0.4.1 (`v04/`). "v0.2.4" is the earlier engine that the CLI and the Basecamp app still use.

## Technical request

| Item | Status | Where it stands |
|---|---|---|
| 01 Anyone can liquidate, with an incentive | Done | Both engines. On 0.4 with a mock host on a sequencer and on the public testnet, and with the patched Logos stablecoin on a local sequencer (2026-12-26, ADR-095). |
| 02 Discount auctions, partial bids, early end | Done | Both engines. |
| 03 Debt and surplus auctions | Partly | Built on both engines. On 0.4 they have run on standalone sequencers with the mock host and with the patched Logos stablecoin (ADR-095), not on the public testnet. Stability fees stay in the stablecoin's own surplus holding, and nothing moves them to the engine yet. |
| 04 Host interface, configuration at init | Partly | Two hosts implement it on 0.4, the mock host and the patched Logos stablecoin (ADR-092). On 0.4 the engine creates its own protocol token at init and can't take an existing one yet, which the RFP asks for (ADR-063). v0.2.4 can. |
| 05 One-way atomic states, invariants | Partly | Invariants are checked after every harness step. Re-entry rests on the actor model and refusal tests, with one test still missing. |
| 06 Averaged or confidence-adjusted prices, stale feeds pause one type | Partly | On the mock host the engine keeps its own average. On the Logos stablecoin it uses that stablecoin's averaged oracle and its own average is off (ADR-089). A collateral auction has run on the real averaging oracle, in tests and on a local sequencer (2026-12-26, ADR-096), with a key as its source. Most other tests and local runs there use a small test oracle. The average is late, by hours on 15 s blocks, and it looks fresh when its source has stopped. The engine handles neither. That stablecoin judges safety from its redemption price only, so after a collateral crash a position can be under water at the market price and still not be liquidatable. The engine does not handle that yet. One 0.4 instance holds one collateral type, so isolation between types means separate instances. |
| 07 One block, many auctions | Partly | Every 0.4 instruction fits the gas cap ([v04/CYCLES.md](../v04/CYCLES.md)). The load test with several auctions exists on v0.2.4 only. |
| 08 Mini-app for liquidators and bidders | Partly | The Basecamp app covers this on v0.2.4. It has not moved to 0.4. |
| 09 Each operation from a public or private account | Partly | The bid has a private path on the Logos token (ADR-093), and a second one that bids in one transaction proved ahead (ADR-094). Each has run with development-mode proofs and once with real ones on a local sequencer. With the patched Logos stablecoin both have run with development-mode proofs only (ADR-095). Liquidation and settlement have none. Positions stay on public owner accounts, as RFP-013 decides, so liquidation can always reach them. |
| 10 A test for every item | Partly | Every item marked done above has tests. |
| 11 Independent audit | Not started | The [October review](security/redteam-2026-10.md) was internal and covered v0.2.4. |
| 12 Liquidator bot on the core module | Not started | The 0.4 SDK can find auctions, but not positions at risk. |

## Standard deliverables

| Item | Status | Where it stands |
|---|---|---|
| 01 Core module | Partly | Exists for v0.2.4 (`modules/auction_engine`). |
| 02 Mini-app as a ui module | Partly | Exists for v0.2.4 (`apps/auctions`), installs from `.lgx` packages. |
| 03 Published in a catalogue | Not started | |
| 04 CLI on the core module | Partly | `auction-cli` exists for v0.2.4 and uses the SDK, not the core module. |
| 05 SPEL IDL | Partly | v0.2.4 has one. 0.4 does not. |
| 06 Compute use documented | Done | [v04/CYCLES.md](../v04/CYCLES.md), [CYCLES.md](../CYCLES.md) |
| 07 Deployed and tested on the current testnet | Partly | One collateral auction settled on 19 December 2026, with our own token and oracle and a mock host, before the engine moved to the Logos token ([record](architecture/testnet-v04.md)). |
| 08 Other components on the current release | Partly | The engine is on LEZ v0.4.1. The app and module still use `lez_core` 0.4.1. |
| 09 End-to-end tests with `RISC0_DEV_MODE=0` in CI | Partly | The public stages run that way on the Logos token with the mock host (first in `v04-e2e` run 51304387624). Public transactions carry no proof, so those stages make none. Both private bids ran once with real proofs on a local sequencer (2026-12-24), not in CI. CI runs the stages of both private bids on a second sequencer in dev mode (`v04-e2e` run 51681751622). A second CI job for the patched Logos stablecoin is written and has not run on a hosted runner yet (ADR-095). |
| 10 CI green on the default branch | See the badges | |
| 11 README with addresses and steps | Partly | The program addresses of the 0.4 testnet run are not published yet. |
| 12 Core module docs | Partly | For v0.2.4. |
| 13 CLI docs | Partly | For v0.2.4 ([cli/README.md](../cli/README.md)). |
| 14 Figma designs or equivalent | Partly | HTML mock-ups of the app's screens ([docs/design/ui](design/ui)). |
| 15 Privacy document | Partly | [PRIVACY.md](PRIVACY.md) covers the public default and both private bids. |
| 16 Design decision log | Done | [design-log.md](design-log.md) |
