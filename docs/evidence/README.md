# Evidence

Where each claim about the engine can be checked. Dates are when the run happened. Run numbers are GitHub Actions runs
of this repository, and each opens at
`https://github.com/paschal533/lez-auction-engine/actions/runs/<number>`.

## Runs on a public testnet

| Run | What happened | Record |
|---|---|---|
| 0.4 testnet, 2026-12-14 to 2026-12-19 | One collateral auction raised its whole target of 600,000 and settled. The network replaced the block with our final bid on 15 December, which left the auction open at 100,000. On 19 December a second script published the price again, sent the final bid and claimed the leftover collateral (blocks 22813, 22831 and 22848). It used our own token and oracle programs and a mock host. The program addresses are not published yet. | [testnet-v04.md](../architecture/testnet-v04.md) |
| Legacy testnet, 2026-10-17 | The v0.2.4 engine ran its full demo against the Logos stablecoin with our hooks. A node outage interrupted the surplus auction, and that step was finished by hand. | [testnet-legacy.md](../architecture/testnet-legacy.md), [raw files](testnet-legacy-2026-10-17) |

## The 0.4 engine in CI

| What | Run | Notes |
|---|---|---|
| Latest full run on `main` | `v04` [51681751631](https://github.com/paschal533/lez-auction-engine/actions/runs/51681751631) and `v04-e2e` [51681751622](https://github.com/paschal533/lez-auction-engine/actions/runs/51681751622), both at `8af3a9c`, started 2026-12-24 | The public stages run on a sequencer at `RISC0_DEV_MODE=0`. Both private bids then run on a second sequencer in development mode. |
| The engine with the patched Logos stablecoin | the `upstream-host` job of the same `v04` run, first green in [51177148284](https://github.com/paschal533/lez-auction-engine/actions/runs/51177148284) | In-process tests in development mode. The section below has its runs on a sequencer. |
| Public stages on the Logos token | `v04-e2e` [51304387624](https://github.com/paschal533/lez-auction-engine/actions/runs/51304387624), 2026-12-23 | With the mock host |
| First run on LEZ v0.4.1 | `v04` [46934293572](https://github.com/paschal533/lez-auction-engine/actions/runs/46934293572) and `v04-e2e` [46934293721](https://github.com/paschal533/lez-auction-engine/actions/runs/46934293721), at `e2923e3` | 82 minutes end to end |

Public transactions on LEZ carry no proof, so `RISC0_DEV_MODE=0` on the public stages means that the sequencer accepts
no development-mode proof. It does not mean that those stages made one.

## The 0.4 engine with the Logos stablecoin, on a local sequencer

One Linux machine with four cores, a standalone LEZ v0.4.1 sequencer at its usual 15-second blocks, 2026-12-26. The
stablecoin is Logos's own at `1bcbaa2` with [our four patches](../../patches/stablecoin-v04). The commands are the last
four stages of `v04/scripts/e2e.sh`, the first two after `E2E_PROOFS=real v04/scripts/e2e.sh up` and the private ones
after a plain `up`. [ADR-095](../design-log.md) has the detail.

| Stage | Result | Proofs |
|---|---|---|
| `logos` | A healthy position was refused. An unsafe one was liquidated, and a partial and a final bid raised its whole debt of 3,000,009 and a penalty of 300,001 for 3,369,950 of collateral. The keeper got its reward of 50 and the owner claimed the other 5,630,000. Then a lot raised 19,604 less than its debt, the engine froze new debt at the stablecoin, a borrower was refused, and the stablecoin's own authority lifted the freeze. | None needed. The sequencer ran with `RISC0_DEV_MODE=0`. |
| `logos-system` | A liquidation left a shortfall of 19,606. A debt auction covered 500 of it and the penalty of a second liquidation paid the other 19,106. A surplus auction then sold 500 of the buffer, and the protocol tokens paid were burned. | None, as above |
| `logos-private` | From a one-time account, the bid paid 100,000 and 102,087 of collateral was claimed privately. | Development mode |
| `logos-direct` | In one transaction proved 90 seconds ahead, twice. Each bid paid 100,000. They received 102,365 and 102,692. | Development mode |

These runs have three limits.

- The price source is a test program that repeats what its signer stored. It does not average anything.
- The positions became unsafe because the stablecoin's admin raised the minimum ratio. A fall in the market price alone
  does not open a position on this stablecoin.
- They ran on one machine. A job for hosted CI is written and had not run on 2026-12-26.

## Private bids

| What | Result | Record |
|---|---|---|
| With a one-time account, real proofs, 2026-12-24 | Nine proofs, three to set up and six for the bid, 10 to 20 minutes each. The bid paid 100,000 and 51,043 of collateral was claimed privately. | ADR-093 in the [design log](../design-log.md) |
| In one transaction, real proofs, 2026-12-24 | The bid was proved in 28 minutes for a moment 35 minutes ahead. It paid 100,000 and received 54,505. | ADR-094 in the [design log](../design-log.md) |
| Both in CI | Development-mode proofs, `v04-e2e` 51681751622 | [ci.md](../architecture/ci.md) |

Both real-proof runs were on a local sequencer, on a machine with four cores. The first one ran before the engine changes of
2026-12-23 (ADR-092). Both used the mock host. With the Logos stablecoin both ways have run with development-mode proofs
only, as the section above says. Neither way has run on a public testnet.

## The v0.2.4 engine, the app and the command line tool

| What | Result | Record |
|---|---|---|
| Hosted CI | Program tests, interface drift, hook patches, and cycle and coverage gates. The end-to-end demo and a real proof of `settle_debt` run on every push to `main`. The programs are rebuilt byte for byte weekly and when their source changes. | [ci.md](../architecture/ci.md) |
| Real proofs of the instruction suite, 2026-10-16 | All 42 executions proved and verified in one local run | [real-proofs-2026-10.md](real-proofs-2026-10.md) |
| The app's scripted run | 172 steps, passed in Basecamp `e09962f5` and in master `c154375` (2026-11-06), with its figures checked against `auction-cli`. It runs locally and is not a CI job. | [basecamp-app.md](../architecture/basecamp-app.md) |

## Security and cost

| What | Result | Record |
|---|---|---|
| Internal review, October 2026 | v0.2.4 only. No critical, high or medium finding, 6 low (all outside the chain) and 6 informational | [redteam-2026-10.md](../security/redteam-2026-10.md) |
| Refusal codes | Each code with the tests that prove it. One of them, 6032, has no test. | [refusal-codes.md](../architecture/refusal-codes.md) |
| Kani proofs | Eight are written, two in `auction_core` and six in `risk_core`. None has been run, and no CI job runs them. | [Design log](../design-log.md), ADR-015 |
| Cycles of the 0.4 engine | See below | [v04/CYCLES.md](../../v04/CYCLES.md) |
| Cycles of the v0.2.4 engine | With a 10 % regression gate | [CYCLES.md](../../CYCLES.md) |

The gas cap is 10,000,000 cycles for one transaction.

| Transaction on the 0.4 engine | Cycles | Share of the cap |
|---|---:|---:|
| Costliest `Liquidate` measured with the mock host | 1,047,085 | 10.5 % |
| `Liquidate` with the patched Logos stablecoin, after a day of fees | 1,106,929 | 11.1 % |
| Costliest `Liquidate` built with the patched Logos stablecoin | 1,847,624 | 18.5 % |
| Final `Bid` with the patched Logos stablecoin | 641,985 | 6.4 % |
