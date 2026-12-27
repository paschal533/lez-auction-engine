# Architecture overview

How the pieces of the engine fit together, how a liquidation and a bid travel through the 0.4 engine, and which decision
is behind each protection. The [design note](../v04-port-design.md) has the full detail for every instruction, and
"ADR" numbers point to the [design log](../design-log.md).

## The parts

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="../assets/architecture-dark.svg">
    <img src="../assets/architecture-light.svg" width="100%" alt="Architecture. The 0.4 SDK and the command line tool drive the 0.4 engine. The Basecamp app drives the v0.2.4 engine. Both engines use the auction_core crate, and the 0.4 engine also uses risk_core. The engines talk to the stablecoin, the price oracle, the token program and the clock.">
  </picture>
</p>

| Crate | What it decides | Depends on LEZ |
|---|---|---|
| [`auction_core`](../../crates/auction_core) | Discount schedule, quotes, fills, rounding, the auction state machine. Shared by both engines. | No |
| [`risk_core`](../../v04/risk_core) | Average price, pause levels, grace period, health cap, liquidation in parts, mint limit, which admin changes wait. 0.4 only. | No |
| [`engine_core`](../../v04/engine_core) | Messages, actor addresses, stored state and the checks every handler starts with. 0.4 only. | Yes, for its types |

The v0.2.4 engine is one program with 17 instructions ([programs.md](programs.md)). The Logos stablecoin it works with
carries our hooks from [`patches/stablecoin`](../../patches/stablecoin) ([hooks.md](hooks.md)).

## The 0.4 engine

On 0.4 the engine is a set of actors that send each other messages. A transaction still declares every actor it may touch,
and the SDK does that.

```mermaid
flowchart LR
    SDK["0.4 SDK"] --> PROXY["Signer proxy"]
    SDK -- "bid" --> COLL
    PROXY -- "admin changes" --> CFG["Config"]
    PROXY -- "liquidate" --> COLL["Collateral actor<br/>price history, pause, grace"]
    COLL --> CFG
    CFG -- "open" --> AUC["Auction actors<br/>collateral, surplus, debt"]
    COLL -- "bid" --> AUC
    CFG -- "system auctions" --> ACCT["Accounting"]
    AUC -- "settled" --> ACCT
    ACCT --> AUC
    COLL -. reads .-> ORA["Oracle"]
    COLL -. reads .-> HOST["Stablecoin"]
    COLL -. reads .-> CLK["Clock"]
    CFG -- "liquidate, freeze" --> HOST
    AUC -- "burn, transfer" --> TOK["Token program"]
    CFG -- "mint" --> TOK
```

Each actor writes only its own state. The messages actors send each other are accepted only from the exact sender expected,
whose address the receiver works out from its own stored fields or from the message. One instruction is one transaction, so
any refusal reverts all of it.

A liquidation and the first bid look like this.

```mermaid
sequenceDiagram
    autonumber
    actor K as Keeper
    participant C as Collateral actor
    participant G as Config
    participant H as Host CDP
    participant A as Auction
    participant N as Accounting
    participant T as Token program
    actor B as Bidder

    K->>C: Liquidate (through the keeper's signer proxy)
    C->>C: Observe. Read the oracle, the host and the clock, and check the feed
    C->>G: liquidation context
    G->>A: Open
    G->>H: LiquidatePosition (chunk size, custody vault)
    H->>T: move collateral to the auction vault
    H->>A: Seized
    A->>T: pay the keeper reward from the vault
    Note over A: the auction is live

    B->>C: Bid
    C->>C: Observe again, so the price is live on every bid
    C->>A: bid context (price, time)
    A->>T: move the payment to the buffer, then burn the debt part there
    A->>T: send collateral to the bidder
    A->>N: on the final fill, report the settled auction
    A->>C: release the reserved room
    A->>G: release the reserved room
```

## Protections

Most of these are settings that the deployer chooses, and at zero they are off. The `legacy` preset has them off and the
`recommended` one turns most of them on ([f8-parameters.md](f8-parameters.md)). Pause levels, feed checks and the solvency
check are always there.

| Protection | What it does | Decision |
|---|---|---|
| Feed validation | Every reading is checked for age, zero price, confidence and sanity bounds. A bad feed pauses that collateral type, and there is no fallback feed. The Logos oracle reports no confidence, so that one check has nothing to work on there. | ADR-005 |
| [Average price and price-spike check](../../v04/risk_core/src/twap.rs) | Each collateral type keeps up to 8 validated readings. Liquidation is refused when the current price and their average differ by more than a set margin. It works on a host with a raw price feed, which today is our mock host. On the Logos stablecoin it is off, because that stablecoin is meant to use the Logos averaging oracle (ADR-089, ADR-092). What that average does and does not protect against is in ADR-096. | ADR-070, ADR-072 |
| [Pause levels](../../v04/risk_core/src/pause.rs) | Four levels, 0 to 3, for each collateral type and for the system. New liquidations can stop while bids and settlements go on. | ADR-073 |
| [Grace period](../../v04/risk_core/src/grace.rs) | After a feed outage liquidations wait, so that nobody is liquidated on the first reading back. | ADR-075 |
| [Bids on a stale feed](../../v04/risk_core/src/stale.rs) | Live auctions keep selling for a limited time at the last good average, never below a floor. Off on the Logos stablecoin. | ADR-074 |
| [Discount cap by health](../../v04/risk_core/src/health.rs) | The less unsafe a position is, the smaller the largest discount it can be sold at. | ADR-077 |
| [Liquidation in parts](../../v04/risk_core/src/chunk.rs) | A large position is sold in parts that fit the room left in the system. | ADR-078 |
| [Mint limit](../../v04/risk_core/src/bucket.rs) | A rolling allowance caps how many protocol tokens debt auctions can mint. | ADR-080 |
| [Tighten now, loosen later](../../v04/risk_core/src/loosen.rs) | An admin change that only makes the system safer applies at once. One that loosens anything waits for a delay the deployer sets, and can be cancelled. Other rules are below. | ADR-081 |
| [Solvency check](../../v04/engine_core/src/solvency.rs) | When debt that nothing can recover passes a threshold, the engine asks the stablecoin to stop issuing new debt. Anyone can run the check. The engine can freeze and can never unfreeze. | ADR-063 |

**More on "tighten now, loosen later".** If one field in a message loosens, the whole message waits. Settings with no clear
safe direction, such as the penalty, the smallest bid and the length of the average, wait on any change. So do the maximum
oracle age, the smallest number of readings in the average and the lower edge of the price band. The protocol token's
reference price is never delayed, because a delay would stop it from following the market. The full list is in
[f8-parameters.md](f8-parameters.md#tighten-now-loosen-after-a-delay-v04-e8-adr-081). When the stablecoin changes its oracle, the engine halts until its
own admin accepts the new one, and that acceptance applies at once (ADR-092).

**Waiting for depth.** A run on the public testnet showed that a block can be replaced after it is served. The 0.4 SDK
can therefore wait until a transaction is a set number of blocks deep before it counts it as final. The testnet script
sets 16. The default is 0, which suits a local sequencer (ADR-088).

## Private bids

Two ways to bid privately sit in the SDK, in [`sdk::private`](../../v04/sdk/src/private). ADR-093 describes the one with a
one-time account and ADR-094 the one in a single transaction. Neither changes the engine or the token.
[PRIVACY.md](../PRIVACY.md) says what each hides.
