# Privacy

What each engine makes public, and what the one private operation built so far, the private bid on the 0.4
engine, hides and does not hide. The full document, covering every operation and what happens when a user
bypasses the expected path (template S9), is milestone M6.

## Public by default

Every instruction of both engines is a public transaction (spec §8). Everything an auction does is public:
auction state, liquidation events and amounts, price feeds and position health, and which account liquidated,
bid, took or claimed.

What the design keeps possible for private use: every user action settles instantly; F4 and F5 are instant
Dutch auctions with no escrow and no refunds; the only pull claim is the position owner's leftover.
`liquidate` is not private-capable on LEZ v0.2.4 with its current chain shape (ADR-034). On the 0.4 engine a
private `Liquidate`, private settlement, private system auctions and private leftover claims are not built
(milestone M4).

## A private bid (0.4 engine; ADR-086, ADR-087)

Merged to `main` in PR #18. How far each part is shown:

Everything below was shown on the engine before PR #28, with our earlier token. The engine has since moved
to the Logos token (ADR-091), which has no private holdings, and the private bid has not been moved to it
yet. Until it is, the live `private` stage does not pass on `main`, the hosted `v04-e2e` job skips it, and
the five tests in `v04/sdk/tests/private_bid/` are marked ignored.

- **Shown in-process with dev-mode proofs** (`RISC0_DEV_MODE=1`: the privacy circuit and the guests execute
  and settlement runs, but no real proof is made or verified): the token's private holdings and the guards on
  them (`v04/harness/tests/private_holdings.rs`, `private_holdings_guards.rs`, `private_probe.rs`) and the
  whole flow against a liquidated position (`v04/sdk/tests/private_bid/`).
- **Shown by SDK tests that make no proof at all:** the plans and the state machine
  (`v04/sdk/tests/private_plans/`).
- **Run on a standalone sequencer, locally and on hosted CI, with dev-mode proofs only:** the live `private`
  stage (`v04/scripts/e2e.sh private`, example `private`; hosted `v04-e2e` run 48506480214 on `main` at
  `0696bad`). The example checks that the deshields and the native reshield each pay their fee inside their
  proof, that the token reshields declare a fee paid by `F`, that each of them has a receipt, that the bid's
  fee payer is `F` and its fee is within the bid's `max_fee`, that `F` ends empty, that each reshield receipt
  matches its note and the note's commitment is in state, and that a rescan of the wallet's key chain from
  genesis finds every reshielded note. The sequencer accepted each of these fee shapes; no refusal by its fee
  classifier is exercised. The example prints each receipt's tip and refund and checks neither.
- **Not yet shown:** a real proof of this flow, made or verified (`E2E_PROOFS=real` has not been run), and the
  amounts of tips and refunds on a sequencer. No proving time has been measured for this flow. Resume is shown
  for the state machine (SDK tests) and, in-process, for the bid; the live driver does not resume: its prover
  keeps the notes in memory only and it refuses the confirmation a resumed flow asks for, so a stopped live
  run cannot be continued. Its state file is a backup of `F`'s key and the receipts.

### The flow

A bidder holds stablecoin and native money privately (a holding of its key set, `docs/spikes/S11.md`). The
SDK (`sdk::private`) then:

1. **Deshields** to a one-time public account `F`, a freshly generated key: the native money for
   `F`'s fees, then the stablecoin for the bid. These are two transactions, one after the other, each paying
   its own fee inside its proof (ruling R14-2). One transaction carrying both settles in-process only by
   spending its fee transfer on `F`, which a sequencer's fee classifier refuses (from the LEZ source, not
   run); a second one-transaction route, an over-reserved in-proof fee refunded to `F`, is known from the
   source only and has not been tried.
2. **Bids** from `F`: an ordinary public `Bid`, signed and paid by `F`, with a fresh time claim. No proof
   reads the clock, so the engine's time rules apply to it as to any public bid.
3. **Reshields** everything `F` then holds (collateral won, stablecoin not spent, native money left) to the
   bidder's own key set, each holding under a fresh owner alias and a fresh holding alias (ruling R14-1). A
   public reshield target is refused with an explicit error (PRIV2). The flow is complete only when a read of
   `F` finds it empty; a refused bid still leads to the reshield and returns the funds.

### What is public and what is not

Public:

- **Every amount**: the deshields, the bid, the reshields. Nothing in this design hides an amount.
- **Every time**: when each transaction lands. An observer can match a deshield to a bid by amount and time.
- **`F` itself**: that `F` bid, what it paid and won, and that it reshielded. `F`'s bid is an ordinary public
  bid, and the engine's state is public.
- **The shields that fund a private holding**, with their amounts. A shield that names its target by aliases,
  as the reshields do, shows only those aliases; a shield without aliases names the private account and the
  holding it funds. The live example and the in-process test bench shield the bidder's funds without aliases.
  A deshield shows its sender only as a blinded alias of the holding (ADR-086).

Not visible: which private owner funded `F`, and who holds the collateral afterwards. This holds only among
the private holders who could have funded that amount. With few private holders of the stablecoin, an
observer can infer which of them funded `F` by elimination, from the public shield and deshield amounts.

So the bid's transactions do not name the bidder (the shields that funded its private holdings do, unless
aliased), but the bid is not private, and an observer who can match amounts and
times may link the deshield, the bid and the reshield to one another. What that does not reveal is the
private owner behind them.

**Advice (the SDK does not enforce it).** Deshield round amounts, ahead of time, not seconds before the bid.
A deshield of exactly the bid's amount just before the bid is the easiest match. The flow does no I/O
(`sdk::private::flow`): once the deshields have landed it returns the bid as the next action, and the caller
sends it when it chooses, so the bid can be delayed after the deshields land. Meanwhile the deshielded funds
sit on `F` in public. The bid's time claim (`BidArgs.now_ms`) is stored in the saved state when the flow
starts and the flow does not refresh it: before sending the bid, the caller replaces `now_ms` with a fresh
claim, as the in-process driver does (the harness clock) and the live example does (`Live::claim_ms`, the
clock account's time rounded down to the config's granularity). Sent with the stored claim after more than
the slack has passed, the bid is refused for its clock claim (6078, `ClockClaim`;
`the_bid_carries_a_fresh_time_claim`). A refused bid still leads to the reshield, which returns the funds.

### Secrets the bidder must keep

- **The saved flow state, the plans and the receipts link `F` to the bidder.** Keep them as secrets, like a
  key. The saved state also holds `F`'s key, which a resumed flow signs with.
- **A receipt is needed to spend a reshielded holding.** The flow returns one per reshielded holding (the
  owner alias, the holding and the amount). The owner alias is drawn at random and exists only in the
  receipt and the saved state; a rescan of the wallet finds the note but not the alias (from the
  SDK's plans and the LEZ source; not run). Without the receipt,
  or a saved state holding the aliases, the holding cannot be spent: the funds are stuck. Keep the receipt
  with the key set. The live example deletes its state file and drops its receipts when it succeeds.
- **A one-time account is used once.** Reusing `F` for a second bid links the two bids. The SDK refuses to
  plan a one-time account twice (`a_one_time_account_is_never_planned_twice`), but it can check only against
  the saved flows the caller passes it.

### Operating the flow

- **A deshield reported as not landed is sent again.** An in-proof transaction that is included but reverts
  still pays its fee (from the LEZ source; the SDK records the note the fee leaves), so every resend that is
  included costs a fee.
- **`Abandon`**: send it only once the deshield in flight is known not to land (it was reported not landed
  and its resend was not sent). The flow then reshields whatever reached `F`.
- **A reshield reported as not landed that lands later** gets its receipt at the next read of `F` only if
  `F`'s balance of that asset then reads zero. Anything sent to `F` at that moment, even dust, makes that read
  drop the reshield from the flow state without a receipt and draw new aliases for what `F` holds. The
  aliases are still in the state saved before that read: its `round` holds the reshield as sent, and
  `sdk::private::receipt(state.token, &state.target, &reshield)` rebuilds the receipt from it. Such a receipt
  is valid only if that reshield did land: confirm that its note is on chain before relying on it. So keep
  every saved state of a flow until its receipts are confirmed. Without the receipt, or a saved state holding
  those aliases, the holding cannot be spent: the funds are stuck. Do not send to a one-time account. The same
  rule misfires the other way when a bid reported as not landed lands later and spends all of `F`'s
  stablecoin: the next read finds no stablecoin, so the flow records a receipt for a stablecoin reshield that
  never landed, and the outcome stays refused although the bid filled (read from the state machine's code; no
  test runs it).
- **Anyone can keep a flow from completing by sending to `F`** (read from the state machine's code; no test
  runs it). After the native reshield `F` holds no native
  money. One unit of stablecoin sent to `F` then makes the next read non-empty: the flow draws a token
  reshield that `F` cannot pay for, never reaches complete, and `release` refuses. One unit of native money
  instead costs the bidder another in-proof fee to reshield it. Nothing is lost beyond fees. The caller stops
  the flow and keeps the receipts already in the saved state; the live example stops at a reshield that does
  not land, and after four reshield rounds in any case. A result that completes with a residue below the cost
  of moving it is future work.
- **Fees paid inside a proof keep their surplus as a tip.** The plans set no refund target, so whatever the
  in-proof fee pays above what the block charges is not returned (from the LEZ source, not run). Price the fee
  tightly: the live driver (run with dev-mode proofs only) measures the plan and prices it at the next block's ceiling
  with the SDK's margin.
  `F`'s own public transactions declare their fee and are refunded the unused part within the same
  transaction (from the LEZ source, not run).
- **Spends of one private account are sequenced.** A proof spends the account's current note, so two spends
  of it cannot be in flight together; the SDK makes a second flow wait.

### Limits of the token

- The token refuses a transfer between two holdings recorded to the same owner id (`token: SelfTransfer`,
  ADR-086). This follows from the guard in the token's source, which refuses any transfer to the owner the
  holding records; the test `transfer_held_to_its_own_holding_is_refused` covers the same-holding case. The
  flow never needs one: each reshield records a fresh owner alias.
- A third party cannot pay a private holding (S11, R14-4, from the LEZ source); only the holder can prove a
  credit into it.

### Proofs in the end-to-end run

By default `v04/scripts/e2e.sh` runs with `E2E_PROOFS=dev`: the private stage proves in risc0 dev mode and
the sequencer is started with `RISC0_DEV_MODE=1`, so no real proof is made or checked, in that stage or any
other. `E2E_PROOFS=real` is the real-proof mode; it has not been run or timed.

## The RFP's client rules and where they stand

| Rule | 0.4 private bid |
|---|---|
| Fresh ephemeral account per operation (PRIV3, PA3) | One-time account per bid; never planned twice |
| Reshield not skippable (PRIV1) | The flow reports complete only when `F` reads empty; a stopped reshield is reported pending with `F` and what it holds |
| Reshield target private, explicit error otherwise (PRIV2) | A public target is refused (`ReshieldTargetPublic`) |
| Atomic token-and-gas deshield (PA2) | Not met as worded: two deshield transactions, sequenced (R14-2) |

Evidence and status per requirement: `REQUIREMENTS.md`, rows PRIV1 to PRIV3 and PA1 to PA4.
