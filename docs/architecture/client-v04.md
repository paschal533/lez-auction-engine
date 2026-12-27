# The 0.4 clients: `auction_ffi`, the core module and `auction-cli`

How a program outside the engine reads it and sends to it on LEZ 0.4. Three parts, all in this repository. The Basecamp
app still uses the v0.2.4 versions of the first two ([basecamp-app.md](basecamp-app.md)).

| Part | What it is |
|---|---|
| [`v04/auction_ffi`](../../v04/auction_ffi) | A Rust library behind a C interface. It reads the chain, works out quotes and builds transactions. It never signs and never sees a key. |
| [`v04/module`](../../v04/module) | A Logos core module in C++. It asks the library for a plan, has the Logos wallet module (`lez_core` 0.8.1 with its signing fix) sign and send it, and follows it until it is in a block or lost. |
| [`v04/cli`](../../v04/cli/README.md) | The command line tool. Every command is a call to the module through `logosctl`. It has no formula of its own. |

The library and the module keep the names, functions and replies of the v0.2.4 pair, so that the app can move by reading
the new fields. Decision: ADR-098 in the [design log](../design-log.md).

## What it can do

- **Read.** The overview, live and settled auctions, one auction, positions at risk, the surplus and debt auctions, the
  caps, the price, the accounts in the wallet, and the state of the scan.
- **Quote.** A liquidation, a bid, and a take in either system auction.
- **Plan.** Liquidate, bid, claim what is left, settle an empty auction, record the price, settle debt, check solvency,
  and start, take and close both system auctions. On a local test network also move tokens, publish a price and switch
  the protocol token off.

A plan is one or two transactions. On 0.4 an account holds one token and has to be opened for it, so paying a new
account takes a first transaction that opens it, signed by that account.

## Positions at risk

The library finds positions by reading blocks for the messages that open them, then reads each position as it is now. It
judges them with the engine's own code, at the price the engine would use. Positions on our test host are covered. On the
Logos stablecoin the library reads the engine's settings and auctions, and refuses to judge a position, because it does
not work out that program's accrued fee yet.

The scan is paged, and what it found is saved beside the wallet, so a client never reads the chain from the start twice.
It starts again by itself when the chain underneath is another one.

## What it checks before it plans anything

On 0.4 a program is an account, and its owner can replace its code. An address alone proves nothing, so the deployment
file can hold the image id of the engine, the host and the token. Before each quote or plan the library checks

- that the config belongs to that engine and names that host, that token and that admin,
- that the code behind every program with an image id is that code,
- for the test-network actions, that the network is a local one and that the second block of the chain is the one the
  file recorded.

The library refuses what the engine or the host would refuse, with their reason, before anything is signed.

```json
{
  "network": "localnet",
  "sequencer_url": "http://127.0.0.1:3040",
  "engine": { "account": "…", "image_id": "…" },
  "host": { "account": "…", "image_id": "…" },
  "token": { "account": "…", "image_id": "…" },
  "config": "…",
  "engine_admin": "…",
  "chain_anchor": "…"
}
```

## Sending

1. The module asks for a plan and takes a lock file for the account that pays, so that two programs on one machine cannot
   send from it at once.
2. `lez_core` simulates the transaction, sets its fee, signs it and sends it. If it says the transaction would be refused,
   or that there is not enough money or no key, nothing was sent. The module releases the lock and returns the reason.
3. The caller polls. A transaction ends as `included`, `reverted` (in a block and charged, but without its action) or
   `dropped` (in no block after a number of blocks, five by default).
4. If the wallet call failed in a way that leaves the sending open, the result is `unknown`. The module then names what to
   read to find out. It never sends again by itself.

`lez_core` cannot add the caller's own price evidence to a transaction. The engine therefore needs a price that is already
published and recent, as in our other public runs.

Calls between Logos modules end after 20 seconds, so each call here has 15 in all and stops reading in time.

## Build and test

```bash
cd v04
RISC0_DEV_MODE=1 cargo test -p auction_ffi          # the library against the real programs, in process
nix build ./module#unit-tests -L                    # the module, with a stand-in library and wallet
nix build ./module#install                          # the module as Basecamp and logoscore load it
```

On a local network, driven through `logosctl` as another program would drive it:

```bash
v04/scripts/e2e.sh up && v04/scripts/e2e.sh deploy && v04/scripts/e2e.sh clients
v04/module/tests/live.py --logosctl BIN --modules AUCTION_ENGINE/modules --modules LEZ_CORE/modules
```

The `clients` stage leaves three positions, accounts with money and a deployment file. The script takes them through a
debt auction, a collateral auction with two bids and a claim, and a surplus auction, and compares what the chain holds
with what each quote said.

After a change to an exported function, write the header again with
`UPDATE_HEADER=1 cargo test -p auction_ffi --test abi`.
