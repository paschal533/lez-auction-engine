# Public testnet run (LEZ v0.4)

`v04/scripts/testnet.sh` deploys the five v0.4 guests to a public LEZ v0.4 testnet, `https://testnet.lez.logos.co`,
and runs the `slice`, `system` and `tier2` examples against them, as one run that can be interrupted and resumed. It
is the public-network counterpart of [`v04/scripts/e2e.sh`](../../v04/scripts/e2e.sh), which does the same on a local
sequencer ([localnet.md](localnet.md), [ci.md](ci.md)).

**Where the public run stands (2026-12-19).** One collateral auction of the `slice` stage has settled on the public
testnet. The run began on 2026-12-14. On 2026-12-15 the network replaced a block that held our final bid, which left the
auction open, and on 2026-12-19 a price update, a final bid and the leftover claim settled it (blocks 22813, 22831 and
22848; the figures are under [Rulings](#rulings), "Finishing an open auction"). It ran against our own token and oracle
programs and a mock host, not the Logos stablecoin. The `system` and `tier2` stages have not run on the public testnet.

Before that, the whole procedure was rehearsed on a local standalone sequencer (LEZ v0.4.1, 15 s blocks,
`RISC0_DEV_MODE=1`) on 2026-12-10 and 2026-12-12, described under [The rehearsal](#the-rehearsal). Statements that come
from reading source and were not run say so. The owner runs the public run, in the owner's terminal, with the decision
recorded under [Block gaps and the clock slack](#block-gaps-and-the-clock-slack-the-decision).

**Not updated for the Logos token.** Since PR #28 the engine uses the Logos token program, and `testnet.sh` still deploys
our earlier one. Do not use `--send` until it is ported. This page describes the December run.

## What the script does

```bash
# Inside Linux or WSL, from anywhere
v04/scripts/testnet.sh --preflight-only       # read-only checks; sends nothing
v04/scripts/testnet.sh --send                 # deploy the five guests, then run the stages
v04/scripts/testnet.sh --resume RUN_DIR       # continue an interrupted --send
v04/scripts/testnet.sh --verify RUN_DIR       # read-only: on-chain image ids equal the local guests'
```

Options: `--stages deploy,slice,system,tier2` (any subset, always run in that order), `--state-dir DIR`, `--url URL`,
`--allow-slow-blocks`. The header of the script lists every environment variable.

1. **Preflight** (every mode but `--verify`). The tools exist; the five built guests exist and their sizes give the
   segment counts; the state directory is not under `/mnt` and is one this script made; the wallet home holds a
   wallet and its `wallet_config.json` names the node and carries the three poll values; the probe reads the node;
   block 1 of the node is the expected one; the largest block gap in the probe's sample is at most 240,000 ms (unless
   `--allow-slow-blocks`); the payer holds at least `MIN_NATIVE` (default 620,000,000). A probe fact that reads
   `unknown` fails the preflight (exit 7). `--preflight-only` stops here. The preflight sends nothing: in the
   rehearsal of 2026-12-10 the sequencer log was read after a preflight and showed only the two clock transactions
   every block carries (that reading was not repeated on 2026-12-12).
2. **A run directory** `<state dir>/run-<UTC time>` (mode 700, files 600), under `$HOME/lez-target/testnet-v04` by
   default. It holds `session.secret` (32 random bytes as hex, made once), `run.env` (node, block 1, tag, slack and the
   tier2 timing; no secret), `programs.env`, `pending.env`, `deploy.log`, one log per stage, `done.<stage>` markers,
   `balances.tsv` (the payer's balance before and after each stage), `build.log` and `summary.md`. Nothing is deleted.
3. **Deploy** of token, oracle, mock_host, relay and engine, in that order, with `wallet program-loader deploy`: a
   header account and one segment account per 96 KiB of ELF (20 segments for our five guests), made with
   `wallet account new public`. Before each send the header id is written to `pending.env`; when the wallet exits 0
   the id moves to `programs.env`. Only the wallet's own output goes to `deploy.log`.
4. **The stages.** Each runs its example with the node URL, `PAYER`, the five program ids, a run tag,
   `SESSION_SECRET_FILE` (the path, never the secret), `INCLUSION_TIMEOUT_S=900`, `CONFIRM_DEPTH` (16 unless set), `SLACK_MS`,
   `CLOCK_GRANULARITY_MS=1000`, `RISC0_DEV_MODE=1` (these stages send public transactions and make no proof) and, for
   tier2, the `TIER2_*` values. It requires the completion lines `e2e.sh` requires (`slice complete`;
   `system complete` and `scan ok:`; `tier2 complete`, `health_cap ok:`, `chunks ok:`, `delay ok:`) and then writes
   `done.<stage>`.
5. **After every stage** the script scans the run directory for the session secret and fails if it finds it anywhere
   but `session.secret`. On every exit after the stages have started it rewrites `summary.md` (programs, per-stage block range, transaction
   count and fees, balances).

The private-bid stage is not part of the run (R15-1, below).

## The owner's procedure

All of it from inside WSL or Linux, never from a Windows path: the run directory holds keys and the script refuses a
state directory under `/mnt`.

1. **Build** the guests and the examples once: `cargo build -p methods` and the examples in `v04/` (as `e2e.sh up`
   does), with the target directory the script expects (`$HOME/lez-target/v041`, or set `GUESTS_DIR`). Have the LEZ
   v0.4.1 `wallet` on `PATH` (or set `WALLET_BIN`).
2. **A wallet home that already holds the owner's testnet wallet** (`LEE_WALLET_HOME_DIR`; `LEE_WALLET_PASSWORD` if it
   has one). The script never creates a wallet and refuses a home without `storage.json`: creating a wallet prints its
   recovery phrase. Create the wallet by hand, in a terminal that is not logged, and keep the phrase offline.
3. **Wallet settings.** `wallet_config.json` in that home must carry the node and these three poll values, other keys
   unchanged. The script checks them and prints the JSON to set if they differ; it never edits the file:

   ```json
   {
       "sequencer": { "sequencer_addr": "https://testnet.lez.logos.co" },
       "seq_poll_timeout": "30s",
       "seq_tx_poll_max_blocks": 121,
       "seq_poll_max_retries": 10
   }
   ```

   The rehearsal's wallet config (v0.4.1's debug config, copied by `e2e.sh up`) had the layout above: the address at
   `sequencer.sequencer_addr`, the three poll keys at the top level, and, as shipped, `"30s"`, `15` and `10`. The
   rehearsal changed exactly those three values to `"12s"`, `20` and `50` and nothing else.

   The values above replaced the rehearsal's after the first public attempts. The wallet's poller is time-based
   (`lez/wallet/src/poller.rs`): `seq_tx_poll_max_blocks - 1` rounds, each of `seq_poll_max_retries + 1` lookups and
   one sleep of `seq_poll_timeout`. With `"12s"`, `20` and `50` the wallet gave up about 7 minutes after sending (observed). On the public
   testnet a program segment was included 6 min 50 s after it was sent (2026-12-14) and another about 28 minutes
   after (2026-12-15, read from the node afterwards), and each time the wallet had given up and the deploy stopped. Six 1-unit transfers on
   2026-12-15 were included 12 to 58 s after sending. Why segments wait longer was not established. `"30s"`, `121`
   and `10` give 120 rounds of 11 lookups and 30 s, a little over an hour. A run with these values has not been
   done yet.
4. **Fund the payer.** Choose or create one public account in that wallet, fund it by whatever means the
   testnet offers (not examined here), and export it as `PAYER=Public/<account id>`. The estimate for the whole run at base
   fee 8 is 619,738,283 native (S12, answer b); `MIN_NATIVE` defaults to 620,000,000. The rehearsal's measured use is
   under [Measured figures](#measured-figures). The preflight refuses a payer below `MIN_NATIVE`; on a resume, lower
   `MIN_NATIVE` to what the remaining stages need.
5. **Preflight:** `v04/scripts/testnet.sh --preflight-only`. Read what it prints: the median and largest block gap,
   the slack and tier2 timing it will use, the payer's balance. Exit 9 means the largest gap in the sample is above
   240,000 ms (see the decision on block gaps).
6. **Settings for the network.** Set the slack and the tier2 timing explicitly for the network's measured block time
   (about 60 s, four times the local 15 s) instead of relying on the derived values:

   ```bash
   export SLACK_MS=300000                     # the engine's maximum
   export TIER2_SPACING_MS=160000 TIER2_MAX_AGE_MS=720000 TIER2_GRACE_MS=120000 \
          TIER2_GRACE_MIN_GAP_MS=120000 TIER2_TWAP_WINDOW_MS=1200000 \
          TIER2_STALE_BID_MAX_AGE_MS=2400000 TIER2_WAIT_LIMIT_S=3600
   ```

   With no `TIER2_*` set the script derives these same values from the probe's median gap (k = ceil(median / 15,000);
   spacing 40,000 x k, TWAP window 300,000 x k, stale-bid window 600,000 x k and so on, the wait limit capped at
   3,600 s). `SLACK_MS` is validated (a whole number from 1,000
   to 300,000), recorded in `run.env` and reused unchanged by `--resume`. Unset, it is the probe's largest gap plus
   60,000, capped at 300,000.
7. **Send:** `v04/scripts/testnet.sh --send --allow-slow-blocks` (the decision on block gaps). Run it where it will not be interrupted by the terminal closing (the
   local rehearsal took 62 minutes, 43 of them the tier2 stage; on 60 s blocks expect longer: an estimate is under
   [Measured figures](#measured-figures)).
   It prints the run directory first.
8. **If it stops** (a crash, a closed terminal, Ctrl-C, a stage failure): do not start a new `--send`. Run
   `--resume RUN_DIR`. Its rules are under [Resuming](#resuming).
9. **Verify:** `v04/scripts/testnet.sh --verify RUN_DIR`. It needs no wallet and sends nothing (see [Verifying the
   deploy](#verifying-the-deploy)).
10. **Back up** the run directory (see [What to back up](#what-to-back-up)).

## Resuming

`--resume RUN_DIR` opens an existing run, takes its locks, checks that the node, block 1 and payer are the run's own,
and then:

- **A deploy that was sent but not recorded** (`pending.env`): the probe reads the header account. A program image
  there means the deploy landed: the id is recorded and nothing is sent again. `missing` means the transaction may
  still be in flight: exit 10, with a message to wait some blocks and resume again; `--stages` naming `deploy` sends
  it again to fresh accounts (the interrupted accounts are unusable, and the fee already paid is lost). `unknown`
  is exit 10.
- **A recorded program** the node no longer holds, or that the probe cannot read: exit 10, or 7.
- **A stage with a log and no `done` marker** may have landed some transactions: a plain resume refuses (exit 10) and
  says so. Check the chain, then `--resume RUN_DIR --stages <stage>` runs it again under the next tag (`<tag>-r2`,
  `-r3`), which gives it fresh keys and a fresh engine instance on the same programs.
- A stage already done is skipped; naming a done stage in `--stages` is exit 10.
- Another process holding the run or the state directory (one payer, one sender) is exit 10.

## Verifying the deploy

`--verify RUN_DIR` runs the probe once, with the run's recorded program ids and `PRINT_LOCAL_IMAGE_IDS=1`, and for
each of token, oracle, mock_host, relay and engine compares the image id the node reports for the recorded header
account with the image id of the guest built here. Both are printed as the hex of the eight 32-bit words of the id,
each little-endian; the local ones come from the `methods` crate's `*_ID` constants through `harness::image_ids`. It
takes no lock, needs no wallet or `PAYER`, and sends nothing. It prints one line per guest (`match`, `MISMATCH`,
`MISSING`, `UNREADABLE` or `NOT RECORDED`) and exits 0 only if all five match, 11 when a guest does not match, and 2, 4, 7 or 8 as in the table of exit codes.

What was run: S12 read the image ids back from a local chain and the five hex values equal the `methods` crate's. The
rehearsal's `--verify` of the final run's directory (2026-12-12) reported `match` for all five and exit 0. Not
recorded: `--verify` on the public testnet.

## Block gaps and the clock slack: the decision

S12 sampled the public network three times (the last 40 blocks each time, 2026-12-10). The median gap was 60,000 ms in
every sample; the largest gaps were 120,000 ms, 239,835 ms and 413,939 ms, that is two, four and about seven block
intervals.

The engine's clock slack is bounded: `MAX_SLACK_MS` in `v04/engine_core/src/check.rs` is 300,000 ms (read from the
source, not run here). A claim made at the head must still cover the clock of the block that includes it, so a claim
whose including block follows a gap longer than the slack is refused by the clock check (also from reading the source; a refusal at such a gap was not
exercised), and no `SLACK_MS` setting covers a gap of 413,939 ms. How often that happens to a given transaction was not measured.

The preflight (R15-4) exits 9 when the largest gap in its sample is above 240,000 ms, unless
`--allow-slow-blocks` is given. An explicit `SLACK_MS` does not lift that refusal, and one below the largest gap plus
60,000 (capped at 300,000) is accepted with a warning. The second S12 sample, 239,835 ms, passes by 165 ms; the third, 413,939 ms,
does not.

**Decided by the owner on 2026-12-12: run with `--allow-slow-blocks` and `SLACK_MS=300000`.** A stage can then fail
on a refused claim: the fee of the refused transaction is spent, and the stage is run again under a new tag with
`--resume RUN_DIR --stages <stage>`. The choices not taken were to wait for steadier blocks and sample again with
`--preflight-only`, and to raise the engine's slack ceiling, which is a change to a guest and moves the guest image
ids, outside Plan 15's constraint. `--allow-slow-blocks` is needed only when the preflight's own sample holds a gap
above 240,000 ms; the public run passes it on `--send` and on every `--resume`.

## What to back up

Secret: `session.secret` in each run directory (it, with the run tag, derives every key the examples use on the
network; losing it means the run's accounts cannot be driven again), and the wallet home (`storage.json` is its key
storage; the recovery phrase is written down offline, never in a file). Back both up to storage that is not
shared and not synced to anything public.

Not secret but needed to continue: the rest of the run directory (`run.env`, `programs.env`, `pending.env`, the logs,
`balances.tsv`, `summary.md`). The logs and the summary contain account ids, transaction hashes and fees only; the
script checks that they do not contain the session secret.

Run directories are never committed and never put under `/mnt`. Evidence for the repository is made by hand from
`summary.md` and the stage logs, after reading them, and without `session.secret`, `storage.json` or the recovery
phrase.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | done (preflight ok, run complete, or `--verify` matched all five) |
| 1 | a stage or the examples' build failed, or the session secret was found outside `session.secret` |
| 2 | usage, environment, wallet settings or state directory; a timing set the tier2 example or the engine would refuse (on a resume too, when tier2 is still to run); `SLACK_MS` out of range |
| 4 | tools, guests or the wallet files missing |
| 5 | payer below `MIN_NATIVE` |
| 7 | node unreachable, or a fact the preflight needs was not established (`unknown`) |
| 8 | another chain: block 1 differs (on a resume this is 10) |
| 9 | blocks too slow: the largest gap is above 240,000 ms |
| 10 | a resume would risk sending a step twice: the run or state directory is in use, another node or chain, a stage or deploy that may have landed, a recorded program the node lacks |
| 11 | `--verify`: a program is missing, unreadable, not recorded, or its image id differs from the local guest's |

## Rulings

From the plan (Plan 15):

- **R15-1 (scope).** Public stages only: deploy, slice, system, tier2. The private stage waits for a measured
  real-proof run, because the public sequencer does not run in dev mode.
- **R15-2 (keys).** On a non-loopback sequencer the session refuses to derive keys from the tag alone. A 32-byte secret
  read from the file named by `SESSION_SECRET_FILE` is mixed in: `sha256(secret || "{tag}/{label}")`. Loopback keeps
  the earlier derivation, so local e2e and its recorded account ids do not change. (The rehearsal passed
  `SESSION_SECRET_FILE` on loopback too.)
- **R15-3 (timeouts).** `INCLUSION_TIMEOUT_S` sets the session's inclusion timeout (default 180); the script sets 900.
  A timeout stops the stage; nothing is re-sent automatically.
- **Confirmation depth (added after the 2026-12-15 run).** On that day the public endpoint served block 18432 with our
  final bid applied; the block was later replaced by an empty one and the bid was included again in block 18441, where
  it reverted (its clock claim was by then older than the slack), and the `ClaimLeftover` sent on the strength of the
  first sighting reverted with it. A transaction therefore counts as landed only when its block is `CONFIRM_DEPTH`
  blocks behind the head and a fresh read still shows the same block, block hash and outcome (`sdk::depth`,
  `sdk::confirm`); a block that is replaced starts the wait again. (One read is enough only for a transaction first
  seen when its block is already that deep.) During such a wait a failed read, or an index that names a block the
  node does not return, is a look that showed nothing, not an error. The session default is 0 (a standalone sequencer
  never replaces a block, so local e2e is unchanged); the script sets 16, above the longest stretch of empty blocks
  seen that day (13), and a `--resume` may set another value. Here `INCLUSION_TIMEOUT_S` bounds each wait without
  progress (the transaction appearing, then the head advancing), not the whole wait. Depth itself does not retry anything.
- **Resending a timed instruction (added with the depth).** A `Liquidate` or `Bid` of the slice stage that settles as
  reverted is sent again with a fresh time claim only when the claim explains the revert: the block before the one
  that reverted it is stamped at a time the engine's clock check refuses for that claim (`sdk::resend`, the engine's
  own `check_claim`). A receipt carries no revert reason, so this is worked out from the block times; a revert the
  claim does not explain ends the stage as before. The script sets `TIMED_RESENDS=2` (session default 0, at most 4).
  Each resend is simulated first, is a new transaction with its own fee, and the reverted one was charged its whole
  gas limit. The summary lists reverted transactions with their fees, so its total is what the payer was charged.
  The system and tier2 stages and the private example's setup resend the same way (`Live::run_timed`, which returns
  the claim of the send that applied, for a caller that reasons from it). Not resent, each because a later fresh claim
  would change what the step proves: tier2's live partial bid, `ApplyPending` at its eta, every simulate-only refusal,
  and the private bid's own send path. The loop is unit-tested against a scripted chain (`session/timed.rs`).
  The rule rests on a transaction in block B reading the clock that block B-1 wrote. Checked on the public testnet on
  2026-12-19 (`scripts/clock-check.py`, read-only): the clock account holds the head block's id and header timestamp,
  and in blocks 18430 and 18441 the clock write is the last transaction, after our own.
- **Finishing an open auction.** `scripts/finish-auction.sh RUN_DIR SLICE_TAG [--send]` (`examples/finish.rs`) works on
  the accounts of an earlier slice stage: it publishes the slice's price again if the bid would be refused on a stale
  feed (the oracle's maximum age is one hour), bids for the rest of the auction and claims any leftover. Without
  `--send` it simulates each step at the head and sends nothing. With `--send` it needs `PAYER_FLOOR`: a send whose
  `max_fee` could take the payer below that balance is refused before it is sent (`send_signed_within`), and
  `TIMED_RESENDS` defaults to 0.
  Run on the public testnet on 2026-12-19 against the slice auction the 2026-12-15 replacement had left open
  (`debt_raised` 100,000, collateral left 448,299). The dry run showed the bid refused with `PriceFeedStale` (the price
  was four days old), which cost nothing. Sent with `CONFIRM_DEPTH=16` and a floor of 620,000,000: `oracle: price 0.5`
  `ecf2c089…` block 22813 fee 180,464; `engine: Bid (final)` `33a20314…` block 22831 fee 5,276,784; `engine:
  ClaimLeftover` `6197dc78…` block 22848 fee 1,213,368; total 6,670,616. End state: `Settled`, `debt_raised` 600,000,
  leftover 137,188 claimed by the owner, auction vault 0. Payer 630,500,139 before, 623,829,523 after. No transaction
  reverted and no block under them was replaced, so neither the resend nor a restarted depth wait was exercised.
- **Watching for replacements.** `scripts/replacement-watch.py LOG` (read-only) logs every block that changes after it
  was served, with its depth, and marks one at depth 10 or more as `ALERT`.
- **R15-4 (slack and timing).** `SLACK_MS` is the largest block gap in the probe's sample plus 60,000, capped at
  300,000; the script refuses to send if that largest gap is above 240,000 (override `--allow-slow-blocks`). Tier 2
  timing comes from the environment, with the example's local values as defaults.
- **R15-5 (resume).** A program deploy is recorded in `programs.env` as soon as it lands; a resume never redeploys a
  recorded program. A scenario stage that failed is run again under a new tag (`<tag>-r2`, `-r3`), which creates a
  fresh engine instance on the same programs. An interrupted program deploy is abandoned (its accounts are unusable)
  and deployed again to fresh accounts; the wasted fee is recorded.
- **R15-6 (budget).** The preflight refuses to send when the payer holds less than `MIN_NATIVE`: the deploy estimate
  plus three times the scenario estimate at the testnet's base fee (S12: 619,738,283 native at base fee 8; the default
  is 620,000,000).
- **R15-7 (sending).** Nothing is sent to the public testnet by anyone but the owner. The public run is the
  owner's, in the owner's terminal, after the owner says go.

Later rulings that changed what the script does:

- **R15-4a (withdrawn).** R15-4 refuses on the gap being above 240,000, not on the slack. The second S12 sample
  (239,835 ms) passes by 165 ms and gives a slack of 299,835, under the cap. A gap of five intervals needs
  `--allow-slow-blocks` and a slack pinned at the engine's maximum.
- **R1-1.** The probe prints `unknown` for a fact it could not establish and declares every line form in its header and
  in S12; the script treats any `unknown` it needs as a failed preflight (R4-3).
- **R4-1.** Each `TIER2_*` is taken from the environment when set; otherwise the example's defaults are scaled by
  k = ceil(median gap / 15,000), at least 1 (15 s is the local block time the defaults were tuned on; k = 4 on the
  testnet: spacing 160,000, max age 720,000, grace 120,000, grace minimum gap 120,000), and the wait limit is
  min(3,600, 900 x k). The values are written to `run.env`. Proportional scaling keeps every ratio the example was
  tested with.
- **R4-2.** Defaults: `MIN_NATIVE` 620,000,000 (S12's 619,738,283 rounded up) and `TESTNET_BLOCK1` the block 1 hash S12
  recorded for the public network, `ecf7242b99f61c56286c0007d13189dca873f142f46487a3c45f7dfeff37096e`; both can be set
  in the environment, with a warning.
- **R4-3.** A probe line the preflight needs that reads `unknown` (block 1, gaps, base fee) fails the preflight, exit 7.
- **R4-4.** Before sending a deploy the script records `PENDING_<NAME>=<header id>` in the run directory; on a resume
  each pending header is read through the probe: image present, record it and do not redeploy; `unknown`, exit 10;
  `missing`, exit 10 on a plain resume (the transaction may still be in flight), and a redeploy only with `--stages`
  naming `deploy`.
- **R4-5.** The preflight applies the tier2 example's three timing checks to the derived or explicit values when tier2
  is among the stages: the 300,000 ms TWAP window is at most 8 spacings; max age is above the spacing; the wait limit
  (ms) exceeds max age + grace + 4 spacings. A bad set is exit 2, naming the variable, before the run directory exists.
  (The constants are copied into the script from the example; keep them in step.)
- **Task 5 (timing).** The rehearsal's first tier2 attempt with the spacing and max age scaled by 4 and the TWAP
  window left at 300,000 ms was refused by the example before anything was sent (the stage's `RiskArgs` failed its
  own check at `twap_min_obs`): three samples 160,000 ms apart do not fit a 300,000 ms window. The TWAP window and
  the stale-bid window are therefore settings too (`TIER2_TWAP_WINDOW_MS`, `TIER2_STALE_BID_MAX_AGE_MS`), scaled by
  the same k (1,200,000 and 2,400,000 at k = 4). The timing checks, in the example and copied in the preflight, are
  now: the window is from 60,000 to 86,400,000, the spacing at least 1,000, the stale-bid window, the grace
  and the grace minimum gap at most 86,400,000 each, and a grace above 0 needs a minimum gap above 0 (the engine's
  own ranges, added after review: without them a value outside a range passed the preflight
  and was refused by the example only after deploy, slice and system had spent their fees); the window is at most 8
  spacings and at least 3; max age is above the spacing; the window is above max age
  plus one spacing; the stale-bid window is above max age; the wait limit (ms) exceeds max age + grace + 4 spacings.
  This replaces the fixed 300,000 ms window in R4-1 and R4-5 above.
- **Task 5.** `SLACK_MS` can be set in the environment (validated, recorded, reused on resume), because the derived
  value on a fast local chain (about 80,000 ms) is not the value the public network needs. `--verify` and exit 11 were
  added, with `PRINT_LOCAL_IMAGE_IDS=1` on the probe.

## The rehearsal

All of it ran against a local standalone sequencer (LEZ v0.4.1, 15 s blocks, `RISC0_DEV_MODE=1`), with the wallet
`e2e.sh up` creates and its poll settings changed to `"12s"`, `20` and `50` (see step 3). Two sessions: 2026-12-10 (one chain) and 2026-12-12 (a
fresh chain). `SLACK_MS=300000` was set in every send.

2026-12-10:

- **Preflight.** `--preflight-only` exit 0.
- **Interrupted engine deploy.** A `--send --stages deploy,system` was killed 12 s after the engine's pending entry
  was written. A plain `--resume` exited 10 (the deploy was sent and the node holds no program there yet). `--resume
  --stages deploy,system` skipped the four recorded programs and deployed the engine again, to a new account.
- **Interrupted stage.** That resume was killed after three transactions of `system`. `--resume RUN_DIR --stages system` ran `system` again
  under the tag suffix `-r2` and ended `system complete`, exit 0 (27 transactions, 39,455,560 native).
- **A full send with the spacing, max age and graces scaled by 4 and the TWAP window at 300,000 ms.** Deploy, slice
  and system completed; tier2 stopped before sending anything (see the Task 5 timing ruling). The two window settings
  and their checks were added after this.
- **A second full send with the windows scaled too** failed in tier2 at `Liquidate P1` with `TwapUnavailable`. The
  host machine had slept during the stage: the chain shows one block gap of 3,647,782 ms, longer than the 1,200,000 ms
  window. A `--preflight-only` on that chain afterwards exited 9 on that gap. The re-run of the stage was cut off when
  the session ended. Neither is counted as a pass or as a finding about the settings.

2026-12-12, one uninterrupted run on a fresh chain, with the settings of step 6:

- `--preflight-only`: exit 0 (median gap 15,004 ms, largest 15,012 ms).
- `--send`: `done.deploy`, `done.slice`, `done.system`, `done.tier2`; `slice complete`, `system complete`,
  `tier2 complete`; a complete `summary.md`; exit 0.
- `--verify RUN_DIR`: `match` for token, oracle, mock_host, relay and engine; exit 0.

After the 2026-12-12 run, review added the range checks above, the same checks on a resume that brings tier2 in (made before the
preflight), the rule that a setting is a decimal number of at most 12 digits with no leading zero, the warning for a low `SLACK_MS`, and moved the example's timing into `v04/sdk/examples/tier2/timing.rs`. The script's
stub tests and the example's timing tests were run on that state; the live stages were not run again on it.

The script's stub tests (`v04/scripts/tests/testnet_test.sh`) run without a sequencer.

## Measured figures

From the 2026-12-12 run (local chain, base fee 8, 15 s blocks, slow-chain settings). Fees are the payer's balance
difference around each stage; the minutes are wall time.

| Stage | Transactions | Fees (native) | Blocks | Minutes |
|---|---|---|---|---|
| deploy | 25 (20 segments + 5 headers; from the guests' sizes, not counted by the script) | 37,040,760 | to 33 | 6.3 |
| slice | 20 | 29,775,088 | 34 to 53 | 5.2 |
| system | 27 | 39,455,464 | 54 to 80 | 6.9 |
| tier2 | 57 | 104,121,288 | 81 to 249 | 43.0 |
| total | 129 | 210,392,600 | | 61.6 (send start to end, with the build) |

The total is about a third of `MIN_NATIVE` (620,000,000), which allows three times the scenario estimate. `summary.md`
shows 0 transactions and 0 fees in its deploy row (the script does not count them; `balances.tsv` has the balances).
An estimate for 60 s blocks, not run: the waits tier2 makes for the head clock (max age, graces, spacings) are set
by the timing values, which were already the ones for that network, so they should stay about as long as here; the
wait for each transaction's inclusion should grow about four times.

## What was not run

- On the public testnet: the `system` and `tier2` stages, and a recorded `--verify`. The addresses of the public deploy
  are not in this repository yet.
- The private-bid stage (R15-1).
- The script with a password-protected wallet, and with a wallet created by hand on the public network.
- Blocks 60 s apart: the rehearsal's chain had 15 s blocks. The slow-chain settings were exercised for their waiting
  rules, not for a chain that is actually slow, and the claim-refusal behaviour at a 300,000 ms gap was not exercised.
- `shellcheck` on the scripts (it is not installed in the WSL used; `bash -n` was run).
