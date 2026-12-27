# auction-cli for the 0.4 engine

The command line tool on top of the `auction_engine` core module. Each command is one or more calls to the module through
`logosctl`, the Logos program that runs modules without an app. The tool holds no key, reads no chain and has no formula
of its own. What the module can do is described in [client-v04.md](../../docs/architecture/client-v04.md).

## Set up

```bash
cd v04
cargo build -p auction_cli                          # target/debug/auction-cli
nix build ./module#install                          # the core module
```

`logosctl` needs a running daemon with the module and the Logos wallet module (`lez_core`) loaded. Take `lez_core` from the commit that
[`v04/module/flake.nix`](../module/flake.nix) pins, because earlier builds of the same version send without a signature.

```bash
printf 'modules_dirs:\n  - %s\n  - %s\n' AUCTION_ENGINE/modules LEZ_CORE/modules > daemon.yaml
logosctl daemon config set daemon.yaml
logosctl daemon start --detach
logosctl module load auction_engine
```

The deployment file says where the engine is and which code it must run. The daemon opens the wallet with the password in
`LEE_WALLET_PASSWORD`. The tool passes the password through a pipe and never puts it on a command line.

## Options

| Option | Default | Meaning |
|---|---|---|
| `--logosctl PATH` | `logosctl`, or `$LOGOSCTL` | the program that talks to the daemon |
| `--session DIR` | logosctl's own | which daemon, if you run more than one |
| `--deployment PATH` | `deployment.json` | the deployment file |
| `--config ID` | the file's | another engine config |
| `--wallet-home DIR` | `$LEE_WALLET_HOME_DIR` | the wallet to sign with. A daemon opens one and keeps it, so a later command cannot change it |
| `--state-dir DIR` | `.auction-cli` | what the scan found, and the locks |
| `--payer ACCOUNT` | the account that acts | who pays the fees |
| `--drop-after-blocks N` | 5 | blocks after which a transaction in no block is given up |
| `--json` | off | the module's replies as they came, one a line |

An account is a base58 id or its name in the wallet.

## Read

    auction-cli config                         # the engine, its host and price, its books, the system auctions
    auction-cli accounts
    auction-cli list-auctions [--all]
    auction-cli list-at-risk [--all]
    auction-cli rescan
    auction-cli watch [--interval-ms 15000] [--iterations N] [--observe-with ACCOUNT]
    auction-cli quote-liquidation --position ID
    auction-cli quote-bid --auction ID --coin-in-max N
    auction-cli quote-take-surplus --amount N
    auction-cli quote-take-debt --amount N
    auction-cli follow TX                      # after an interrupted command

## Send

    auction-cli liquidate --position ID --keeper ACCOUNT
    auction-cli bid --auction ID --coin-in-max N --bidder-stable ACCOUNT --bidder-collateral ACCOUNT [--min-out N]
    auction-cli claim-leftover --owner ACCOUNT --auction ID [--owner-holding ACCOUNT]
    auction-cli settle-empty --auction ID --caller ACCOUNT
    auction-cli observe-feed --caller ACCOUNT
    auction-cli settle-debt --caller ACCOUNT [--amount N]
    auction-cli check-solvency --caller ACCOUNT
    auction-cli start-surplus | close-surplus | start-debt | close-debt --caller ACCOUNT
    auction-cli take-surplus | take-debt --payer-account ACCOUNT --receiver ACCOUNT --amount N
    auction-cli dev token-transfer | oracle-publish | disable-protocol-token      # local networks only

`bid` and both takes work from a fresh quote and allow it to get `--slippage-bps` worse (50 is half a percent). A command
returns once its transaction is in a block. It never sends anything twice.

Commands that use one daemon take turns, each until it has read or sent what it was asked to, so two at once do not mix
their options. Other programs do not wait for them. Give a program that uses the module through `logosctl` its own daemon
(`--session`).

## Exit codes

| Code | Meaning |
|---|---|
| 0 | done |
| 1 | a wrong option, no daemon, or a refusal before anything was planned |
| 2 | the chain does not run what the deployment file says |
| 3 | nothing was applied |
| 4 | the wallet |
| 5 | in a block and charged, but the engine refused the action |
| 6 | not known. Look at the chain before sending again |

## What the v0.2.4 tool has and this one does not

The `admin` and `host` commands, which set up an engine and a test host. On 0.4 the SDK's examples do that
(`v04/scripts/e2e.sh clients` leaves a network this tool can be used on).
