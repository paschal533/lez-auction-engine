<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/hero-dark.svg">
    <img src="docs/assets/hero-light.svg" width="100%" alt="LEZ Auction Engine. Liquidations and auctions for an over-collateralised stablecoin on the Logos Execution Zone. A chart shows the discount of one auction rising from 2 % to 10 % over 45 minutes, with two partial bids and a final bid.">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/paschal533/lez-auction-engine/actions/workflows/v04.yml"><img alt="v04" src="https://github.com/paschal533/lez-auction-engine/actions/workflows/v04.yml/badge.svg?branch=main"></a>
  <a href="https://github.com/paschal533/lez-auction-engine/actions/workflows/v04-e2e.yml"><img alt="v04 end to end" src="https://github.com/paschal533/lez-auction-engine/actions/workflows/v04-e2e.yml/badge.svg?branch=main"></a>
  <a href="https://github.com/paschal533/lez-auction-engine/actions/workflows/core.yml"><img alt="core" src="https://github.com/paschal533/lez-auction-engine/actions/workflows/core.yml/badge.svg?branch=main"></a>
  <a href="https://github.com/paschal533/lez-auction-engine/actions/workflows/e2e.yml"><img alt="e2e" src="https://github.com/paschal533/lez-auction-engine/actions/workflows/e2e.yml/badge.svg?branch=main"></a>
  <a href="https://github.com/paschal533/lez-auction-engine/actions/workflows/real-proofs.yml"><img alt="real proofs" src="https://github.com/paschal533/lez-auction-engine/actions/workflows/real-proofs.yml/badge.svg?branch=main"></a>
  <img alt="LEZ v0.4.1" src="https://img.shields.io/badge/LEZ-v0.4.1-2dd4bf">
  <img alt="Licence, MIT or Apache-2.0" src="https://img.shields.io/badge/licence-MIT%20or%20Apache--2.0-blue">
</p>

# LEZ Auction Engine

When a borrower's collateral falls below the minimum for their stablecoin debt, it has to be sold fairly and quickly.
This engine does that on the [Logos Execution Zone](https://github.com/logos-blockchain/logos-execution-zone) (LEZ). It
follows [RFP-014](https://github.com/logos-co/rfp/blob/master/RFPs/RFP-014-liquidation-auction-engine.md) and runs three
kinds of auction.

- **Collateral auctions** sell the collateral of an unsafe position at a discount that grows with time.
- **Surplus auctions** sell coin the engine has collected for protocol tokens, which are burned.
- **Debt auctions** mint protocol tokens to pay for debt that no collateral covers.

It is a working engine under development and has not been audited. Don't use it with real funds.

## Where it stands

There are two engines in this repository. The 0.4 engine is the main one and runs on LEZ v0.4.1. The earlier v0.2.4
engine is kept because the Basecamp app still uses it. This table shows the furthest each part
has run.

| | 0.4 engine, our test stablecoin | 0.4 engine, Logos stablecoin | v0.2.4 engine, Logos stablecoin |
|---|---|---|---|
| **Collateral auction** | [Public testnet](docs/architecture/testnet-v04.md) | [Local sequencer](docs/evidence/README.md#the-04-engine-with-the-logos-stablecoin-on-a-local-sequencer) | [Public legacy testnet](docs/architecture/testnet-legacy.md) |
| **Surplus and debt auctions** | Local sequencer in CI | Local sequencer | Public legacy testnet |
| **Freeze on new debt** | Tests in CI | Local sequencer | Public legacy testnet |
| **Private bids** | Local sequencer, once with real proofs | Local sequencer, with test proofs | Not built |
| **Command line tool** | Local sequencer | Not run yet | Public legacy testnet |
| **Basecamp app** | Not moved yet | Not moved yet | Local test network |

Four things to know when reading it.

- **The Logos stablecoin has no liquidation instruction yet.** We test it with hooks we wrote, kept as patches in
  [`patches/stablecoin-v04`](patches/stablecoin-v04) and [`patches/stablecoin`](patches/stablecoin). We have not
  submitted them to Logos yet.
- **The 0.4 runs with the Logos stablecoin are local.** They used a sequencer on one machine and prices we made up. One
  collateral auction and one kind of private bid ran on Logos's own price average, the other runs on a small test price
  source. The [evidence page](docs/evidence/README.md) has the figures and what the runs do not show.
- **The 0.4 testnet run is one collateral auction**, with our own token and oracle programs. It settled on 19 December
  2026, after the network had replaced the block with our final bid four days earlier and we had to bid again. The engine
  has moved to the Logos token since, and that version has not run on the public testnet.
- **The legacy testnet run is one full demo** from 17 October 2026. A node outage interrupted it during the surplus
  auction, and that step was finished by hand.

The [status page](docs/rfp-014-status.md) goes through the RFP item by item.

## How a liquidation works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/lifecycle-dark.svg">
    <img src="docs/assets/lifecycle-light.svg" width="100%" alt="Life of a liquidation. A position becomes unsafe, anyone liquidates it, an auction opens, bidders fill it and it settles. The penalty goes to a buffer that surplus auctions sell. If the auction fell short, the buffer pays first and a debt auction covers the rest. If nothing can cover it, the engine asks the stablecoin to stop new debt.">
  </picture>
</p>

A bidder who pays `coin` receives `floor(coin × P / (1 − d))` collateral. `P` is the current feed price, held within a
band around the stablecoin's redemption price. `d` is the discount at that moment, which only rises and can never pass
30 %. The price is read again on every bid, so the auction follows the market instead of an old quote. An auction
that nobody fills keeps its largest discount and stays open.

The 0.4 engine adds protection on both sides. Most of it is settings that the deployer chooses, and a setting left
at zero is off.

| Protection | What it does |
|---|---|
| [Discount cap by health](v04/risk_core/src/health.rs) | The less unsafe a position is, the smaller the largest discount it can be sold at. |
| [Liquidation in parts](v04/risk_core/src/chunk.rs) | A large position can be sold in parts that the system has room for. |
| [Price-spike check](v04/risk_core/src/twap.rs) | Liquidation is refused when the price strays too far from the engine's own average. It is off on the Logos stablecoin, whose price is already an average when it comes from the Logos price oracle. |
| [Pause levels](v04/risk_core/src/pause.rs) and [grace period](v04/risk_core/src/grace.rs) | New liquidations can stop while bids go on, and they wait after a feed outage. |
| [Bids on a stale feed](v04/risk_core/src/stale.rs) | Live auctions keep selling for a limited time at the last good average, never below a floor. Also off on the Logos stablecoin. |
| [Tighten now, loosen later](v04/risk_core/src/loosen.rs) | An admin change that weakens a limit waits and can be cancelled. One that only tightens limits applies at once. Some settings [follow other rules](docs/architecture/overview.md#protections). |
| [Mint limit](v04/risk_core/src/bucket.rs) | Caps how many protocol tokens debt auctions can mint in a period. |
| [Solvency check](v04/engine_core/src/solvency.rs) | Anyone can run it. It can stop new debt at the stablecoin, and the engine can never lift that stop. |

The [pricing model](docs/architecture/pricing-model.md) has the arithmetic, and the
[architecture overview](docs/architecture/overview.md) has the message flow and the decision behind each protection.

## Private bids

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/private-bids-dark.svg">
    <img src="docs/assets/private-bids-light.svg" width="100%" alt="Two ways to bid privately. In the first, a private account funds a one-time public account, which bids. The engine pays the collateral to a second private account and what was not spent goes back. In the second, one transaction pays from the private account and bids, with its proof made ahead of time.">
  </picture>
</p>

The 0.4 SDK can bid without showing which private account paid or which one holds the collateral afterwards. Amounts
and times stay public, so with few private holders an observer may still guess who bid. [PRIVACY.md](docs/PRIVACY.md) says
exactly what is hidden and what is not.

Both ways use the Logos token and need no change to the engine or the token. Each has run once with real proofs on a
local sequencer, where one proof took 10 to about 30 minutes on four cores. That was with our test stablecoin. With the
patched Logos stablecoin both have run on a local sequencer with development-mode proofs, which test the steps and prove
nothing. Neither has run on the public testnet. Liquidating or settling from a private account is not built yet.

## The Basecamp app

![The running app on its live auctions screen, with the current discount, the discount schedule, the amount raised and a form that shows what a bid would receive.](docs/assets/app-live-auction.png)

*The running app in Logos Basecamp, on a local test network with the v0.2.4 engine.*

The app has screens for live auctions, positions at risk, settled auctions, system auctions and developer tools. It sits
on its own [core module](modules/auction_engine) and installs from `.lgx` packages. A
[scripted run](apps/auctions/tests/story.mjs) takes it through 172 steps, from a liquidation to a debt auction and the
freeze, and compares its figures with the v0.2.4 command line tool ([record](docs/architecture/basecamp-app.md)).

<details>
<summary>Positions at risk</summary>

![The positions at risk screen, with a position's collateral ratio against the minimum and a quote for liquidating it.](docs/assets/app-position-at-risk.png)

*The running app in Logos Basecamp, on a local test network with the v0.2.4 engine.*

</details>

## Architecture

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/architecture-dark.svg">
    <img src="docs/assets/architecture-light.svg" width="100%" alt="Architecture. The 0.4 SDK and the command line tool drive the 0.4 engine. The Basecamp app drives the v0.2.4 engine. Both engines use the auction_core crate, and the 0.4 engine also uses risk_core. The engines talk to the stablecoin, the price oracle, the token program and the clock.">
  </picture>
</p>

Pricing, fills, rounding and the state of each auction live in `auction_core`, a Rust crate with no dependencies that
knows nothing about LEZ. Both engines share it. On 0.4 the engine is a set of actors, and each one writes only its own
state. One instruction is one transaction, so a refusal undoes all of it.

- [Architecture overview](docs/architecture/overview.md), with the message flow of a liquidation and a bid
- [Design of the 0.4 engine](docs/v04-port-design.md)
- [Design log](docs/design-log.md), with every decision and the reason for it

## What is missing

- **An independent audit.** The [October review](docs/security/redteam-2026-10.md) was internal and covered v0.2.4 only.
- **The Basecamp app on 0.4.** It still runs on the v0.2.4 engine. The [core module](docs/architecture/client-v04.md) it
  will use has moved, and the command line tool runs on that module.
- **More of the 0.4 engine on the public testnet.** Only one collateral auction has run there. The surplus and debt
  auctions, the freeze on new debt, the protections above and private bids have not, and the program addresses are not
  published yet.
- **The Logos 0.4 stablecoin on a public testnet.** The engine has run with it on a local sequencer only.
- **Real proofs of a private bid with the Logos stablecoin.** Those runs used development-mode proofs.
- **A late price.** The Logos average reacts slowly, over eight and a half hours or more on 15-second blocks. After a fast
  crash an auction can wait hours for a bidder, and after a recovery it can sell too cheaply. The average also looks fresh
  when its source has stopped reporting, and it needs a keeper that records the price at every step. The
  [evidence page](docs/evidence/README.md#the-logos-price-average) explains all three.
- **The Logos price average fed by a trading pool.** We ran it with a key reporting the prices.
- **Crashes on the Logos stablecoin.** It judges safety from its redemption price. After a crash a position can be under
  water at the market price and still not be open to liquidation, and the engine does not handle that yet.
- **Private liquidation and settlement.** Only bids have a private path.
- **An existing protocol token on 0.4.** The 0.4 engine creates its own, and the RFP asks for both.
- **A liquidator bot.** The 0.4 core module lists positions at risk on our test stablecoin, and can't yet judge the ones
  of the Logos stablecoin.
- **Several collateral types and many auctions at once on 0.4.** Both are tested on v0.2.4 only.
- **A way to replace the admin** of the 0.4 engine.
- **Formal verification.** Eight Kani proofs are written and none has been run.

### Next steps

1. Offer the liquidation hooks to Logos, so that its stablecoin needs no patches from us.
2. Test the Logos price average with a trading pool as its source, and choose settings that keep auctions selling when
   the price is late.
3. Run the surplus auction, the debt auction and the protections on the public testnet, and publish the program
   addresses.
4. Move the app to 0.4.
5. Build private liquidation and settlement, and make the proofs faster.
6. Test two collateral types and many auctions at once on 0.4.
7. Build the liquidator bot and support an existing protocol token.
8. Publish the core module and the app in a module catalogue.
9. Run the Kani proofs, freeze the code and have it audited.

## Quick start

Run these from the repository root, on Linux or WSL Ubuntu, with Rust from `rustup` and the risc0 toolchain from
`rzup`. The two engines need different versions of risc0. [v04/README.md](v04/README.md) has the setup for 0.4 and
[DEMO.md](DEMO.md) the one for v0.2.4.

**Test the 0.4 engine**

```bash
(cd v04 && RISC0_DEV_MODE=1 cargo test --workspace)
```

**Run the 0.4 engine end to end on a local sequencer**

```bash
v04/scripts/e2e.sh
```

It builds LEZ v0.4.1, deploys the programs and runs every auction and both private bids, first with our test stablecoin
and then with the patched Logos one. Allow about three hours, and keep port 3040 free. Private bids use development-mode
proofs unless you set `E2E_PROOFS=real`. [v04/README.md](v04/README.md) shows how to run one part at a time.

**Run the v0.2.4 demo**

```bash
scripts/bootstrap-lez.sh && scripts/demo.sh
```

It also needs port 3040 free, and about 20 GB of disk.

**Run the Basecamp app through its scripted demo**

```bash
scripts/bootstrap-lez.sh   # once, if you skipped the demo
scripts/basecamp/install-lgx.sh /tmp/auctions-profile --setup --test apps/auctions/tests/story.mjs
```

It needs Linux and [Nix](https://nixos.org/download) with flakes. Without `--test`, Basecamp stays open for you to
explore. Day-to-day commands are in [docs/development.md](docs/development.md).

## Tests and evidence

The table is counted from the source, and CI fails if it goes out of date.

<!-- test-counts:begin -->
| Area | Tests |
|---|---:|
| 0.4 engine (v04/) | 1126 |
| v0.2.4 programs | 851 |
| Shared crates | 353 |
| CLI | 87 |
| Fuzz + Kani proofs | 8 |
| Basecamp QML | 165 |
| Core module C++ | 105 |
| Python tooling | 118 |
| **Total** | 2813 |
<!-- test-counts:end -->

424 of the v0.2.4 tests are Logos's own and came with the programs we vendored. The eight Kani proofs are counted here
but have never been run.

| Claim | Where to check it |
|---|---|
| Each requirement of the October RFP text points to a test, a document or a CI job, or is marked as open | [REQUIREMENTS.md](REQUIREMENTS.md), checked by CI |
| The pricing code matches an independent Python model | [tools/differential](tools/differential/model.py), replayed in CI |
| The engine runs end to end on a sequencer | [CI runs and records](docs/evidence/README.md) |
| All 42 executions of the v0.2.4 instruction suite were proved and verified | [Record](docs/evidence/real-proofs-2026-10.md) |
| Known risks and what the engine trusts | [THREAT_MODEL.md](THREAT_MODEL.md) |

**Cost.** LEZ allows 10,000,000 cycles in one transaction. The costliest liquidation measured with our test stablecoin
used 10.5 % of that. With the patched Logos stablecoin, a liquidation after a day of fees used 11.1 %, and the costliest
case we could build used 18.5 %. Every row is in [v04/CYCLES.md](v04/CYCLES.md).

## Dependencies

| | 0.4 engine and command line tool | v0.2.4 engine and app |
|---|---|---|
| **LEZ** | `v0.4.1` | `v0.2.4` |
| **Rust** | 1.98.1 | 1.94.0 |
| **risc0** | 3.1.0 | 3.0.5 |
| **Logos programs** (`lez-programs`) | `1bcbaa2`, token and patched stablecoin | `64c01210`, vendored |
| **SPEL** | `v0.8.1`, for the [interface description](v04/idl_gen/README.md) | `1ef0500f` |
| **`lez_core`** | 0.8.1 with its signing fix (`5abb440`), for the core module. The SDK signs with LEZ's own wallet crate | 0.4.1 |

The [dependencies page](docs/dependencies.md) says what happens if one of them is late or changes, and where each
interface is isolated.

## Repository map

| Path | What it holds |
|---|---|
| [`v04/`](v04) | The 0.4 engine, with its decision code, programs, tests, SDK, core module and command line tool |
| [`crates/auction_core`](crates/auction_core) | The decision code that both engines share |
| [`crates/`](crates) | Also the v0.2.4 SDK, the engine parameters and the library the app's module links |
| [`programs/`](programs) | The v0.2.4 engine, the vendored Logos programs and their tests |
| [`patches/`](patches) | The liquidation hooks for the Logos stablecoin, one series for each version |
| [`apps/auctions`](apps/auctions), [`modules/auction_engine`](modules/auction_engine) | The Basecamp app and its core module |
| [`cli/`](cli) | The v0.2.4 command line tool, which the v0.2.4 demo runs on |
| [`fuzz/`](fuzz), [`tools/`](tools) | Fuzz targets, the Python model and the interface generator |
| [`scripts/`](scripts) | The demo, the CI helpers and the checkers |
| [`spikes/`](spikes) | Small experiments that settled platform questions before the code was written |

## Documentation

- **Design.** [Overview](docs/architecture/overview.md), [pricing model](docs/architecture/pricing-model.md),
  [state machine](docs/architecture/core.md), [arithmetic](docs/architecture/math.md),
  [stablecoin hooks](docs/architecture/hooks.md), [parameters](docs/architecture/f8-parameters.md),
  [refusal codes](docs/architecture/refusal-codes.md), [design log](docs/design-log.md)
- **Clients.** [0.4 SDK](v04/README.md), [0.4 core module](docs/architecture/client-v04.md),
  [0.4 interface description](v04/idl_gen/README.md), [v0.2.4 SDK](docs/architecture/sdk.md),
  [command line tool](v04/cli/README.md), [Basecamp app](docs/architecture/basecamp-app.md)
- **Running it.** [Demo](DEMO.md), [local network](docs/architecture/localnet.md),
  [0.4 testnet](docs/architecture/testnet-v04.md), [legacy testnet](docs/architecture/testnet-legacy.md),
  [deployments](DEPLOYMENTS.md), [CI](docs/architecture/ci.md)
- **Security and privacy.** [Threat model](THREAT_MODEL.md), [October review](docs/security/redteam-2026-10.md),
  [security checklist](docs/architecture/security-checklist.md), [privacy](docs/PRIVACY.md)
- **Background.** [Specifications](docs/specs), [research](docs/research), [spikes](docs/spikes),
  [UI designs](docs/design/ui), [October submission index](SUBMISSION.md)
- **Contributing.** [Development](docs/development.md), [keeping the documents current](docs/maintaining-docs.md)

## Licence

Licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Vendored Logos code keeps
its own licence ([programs/LICENSE-lez-programs](programs/LICENSE-lez-programs)).
