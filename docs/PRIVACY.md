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

## A private bid (0.4 engine; ADR-087, ADR-093, ADR-094)

First built on our earlier token (PR #18) and rebuilt on the Logos token, which the engine has run on since
PR #28 (ADR-091). How far each part is shown:

- **Shown in-process with dev-mode proofs** (`RISC0_DEV_MODE=1`: the privacy circuit and the guests execute
  and settlement runs, but no real proof is made or verified): the Logos token held, sent and claimed privately
  and what it refuses (`v04/harness/tests/private_upstream_token.rs`), the engine paying a private alias
  (`private_bid_engine.rs`), and the whole flow against a liquidated position, with stops at every step and
  what a stranger can do to it (`v04/sdk/tests/private_bid/`).
- **Shown by SDK tests that make no proof at all:** the plans and the state machine
  (`v04/sdk/tests/private_plans/`).
- **On a standalone sequencer:** run on 2026-12-24 on a Linux machine with dev-mode proofs (`v04/scripts/e2e.sh private`,
  example `private`). It also runs on hosted CI with dev-mode proofs, first green on `main` at `8af3a9c` (`v04-e2e` run 51681751622, started 2026-12-24). The example checks that every proof pays
  its fee inside itself, that the bid's fee payer is `F` and its fee is within the bid's `max_fee`, that `F` ends
  empty, that both private accounts hold what the bid left them, and that a rescan of the wallet's key chain from
  genesis finds both.
- **Real proofs:** On 2026-12-24 the whole private bid also ran with real proofs on a standalone sequencer with dev mode off (`E2E_PROOFS=real`), on a four-core Linux machine: nine proofs, three to set up and six of the flow, 10 to 20 minutes each, 2 h 12 min for the stage.
- **With the patched Logos stablecoin:** both private bids ran on a standalone sequencer on 2026-12-26 with dev-mode
  proofs (stages `logos-private` and `logos-direct`, ADR-095). What is public and what is hidden is the same, because the
  private side touches the Logos token only. The real-proof runs above used our mock host.
- **Not yet shown:** any of it on a public testnet. The
  live driver does not resume: its prover keeps the notes in memory only and it refuses the confirmation a
  resumed flow asks for, so a stopped live run cannot be continued. Its state file is a backup of `F`'s key and
  the receipts. Resume is shown for the state machine and, in-process, for every step of the flow.

### The flow

On the Logos token an account holds one token, so the bidder brings two private accounts: `P` holds its
stablecoin and native money, and `Q` is where the collateral goes. The SDK (`sdk::private`) then:

1. **Opens `Q`** as a collateral holding, if it is not one yet. The token wants this before anyone can pay the
   account. It shows the collateral's name and an alias of `Q`, so do it long before a bid. If `Q` holds another
   token the flow stops before anything moves: the engine cannot see that, and what it paid there could never
   be claimed.
2. **Deshields** to a one-time public account `F`, a freshly generated key: the native money for `F`'s fees,
   then the stablecoin for the bid. In between, `F` opens its own stablecoin holding. The stablecoin deshield
   also registers a fresh alias of `Q`, which is what lets a public transaction pay a private account.
3. **Bids** from `F`: an ordinary public `Bid`, signed and paid by `F`, with a fresh time claim. The engine pays
   the collateral to `Q`'s alias. It never sits on a public account. No proof reads the clock, so the engine's
   time rules apply to it as to any public bid. The auction can be chosen as late as this step
   (`FlowState::aim`), so the money can be in place before there is an auction. That matters because every
   proof before the bid takes minutes.
4. **Claims** the collateral into `Q`. The claim names neither the alias, nor `F`, nor the auction, and nothing
   on the chain makes it expire, so it can wait.
5. **Reshields** what `F` still holds (stablecoin not spent, native money left) to `P`, each under a fresh
   alias, in one transaction each.

A public target for the collateral is refused with an explicit error (PRIV2). The flow is complete only when a
read finds nothing left; a refused bid still returns the funds. Every proof pays its fee inside itself from `P`.

### The bid in one transaction (ADR-094)

The SDK can also bid with no one-time account (`sdk::private::direct`). One transaction carries the engine's
public `Bid`, and its proof covers only the payment out of `P`. The bid names an alias of `P` and an alias of
`Q`, both new for every bid, and it is proved ahead for a moment the bidder picks, so a slow prover does not
make it late. The collateral waits at `Q`'s alias and is claimed by a later proof, or by the next bid's.

Compared with the flow above:

- **Gone from public view:** `F`, the two deshields, the reshields, and with them the amounts and times an
  observer could match to the bid.
- **Still public:** the auction, what the bid pays and receives, its time, and the two aliases. The proof names
  an older state root, which tells roughly when it was made.
- **The proof fixes the payment.** If the auction would charge less when the moment comes, the bid is not sent
  and has to be proved again. The prover checks this just before it sends, so a bid that would fail costs
  nothing unless the auction changes in the very block that takes it in. Then it costs the fee.
- **A saved proved bid is a secret.** It holds no key, but it names `P` and `Q` next to the bid.
- **The node you ask can learn more than the chain shows.** To make a proof the prover asks a node where the
  notes of `P` and `Q` are in the state, and a node that logs such questions can tie the two accounts' notes to
  each other and to whoever asks. This holds for the flow above and for the Logos wallet as well. A bid proved
  ahead asks this once, long before it is sent, and never again before the send. Run your own node to avoid it.

The flow stays: it is the shape RFP-014 asks for, and its public bid takes whatever the auction still has.

### What is public and what is not

Public:

- **Every amount**: the deshields, the bid, the payout and the reshields. Nothing in this design hides an amount.
- **Every time**: when each transaction lands. An observer can match a deshield to a bid by amount and time.
- **`F` itself**: that `F` bid, what it paid, which alias was paid the collateral, and what `F` sent back. All of
  `F`'s transactions name it, so they link to one another.
- **The asset**: opening `Q` names the collateral, and the bid does too.
- **The shields that fund `P`**, with their amounts. A shield that names `P` by an alias shows only the alias.
  The live example and the in-process test bench shield without one.

Not visible: which private owner funded `F`, who holds the collateral afterwards, and when the collateral was
claimed by whom. The claim is a private transaction like any other, and the SDK's live prover pads its
transactions the way the Logos wallet does (seven private actions, notes of one length), so they do not stand
out by their size. This holds only among the private holders who could have funded that amount. With few
private holders of the stablecoin, an observer can infer which of them funded `F` by elimination, from the
public shield and deshield amounts.

So the bid's transactions do not name the bidder, but the bid is not private, and an observer who can match
amounts and times may link the deshield, the bid and the reshield to one another. What that does not reveal is
the private owner behind them.

**Advice (the SDK does not enforce it).** Open `Q` and deshield round amounts ahead of time, not seconds before
the bid. A deshield of exactly the bid's amount just before the bid is the easiest match. A claim right after
the bid is a weaker hint of the same kind, and it can wait. The flow does no I/O (`sdk::private::flow`): the
caller sends each action when it chooses, and `FlowState::aim` picks the auction when one appears. Meanwhile the deshielded funds sit on `F` in public. The bid's time
claim (`BidArgs.now_ms`) is stored in the saved state when the flow starts and the flow does not refresh it:
before sending the bid, the caller replaces `now_ms` with a fresh claim, as the in-process driver and the live
example do. Sent with the stored claim after more than the slack has passed, the bid is refused for its clock
claim (6078, `ClockClaim`; `the_bid_carries_a_fresh_time_claim`), and the funds come back.

### Secrets the bidder must keep

- **The saved flow state, the plans and the receipts link `F` to the bidder.** Keep them as secrets, like a
  key, and erase them when the flow is done. The saved state also holds `F`'s key, which a resumed flow signs with.
- **The key sets are enough to spend what came back.** Unlike on our earlier token, no receipt is needed.
  Losing the saved state after the bid does not lose the collateral either: it is found again from the chain
  with `Q`'s keys (`the_collateral_survives_the_loss_of_the_saved_state`). What still sits on `F` at that
  moment is lost with `F`'s key.
- **A one-time account is used once.** Reusing `F` for a second bid links the two bids. The SDK refuses to
  plan a one-time account twice (`a_one_time_account_is_never_planned_twice`), but it can check only against
  the saved flows the caller passes it.

### Operating the flow

- **A transaction before the bid that is reported as not landed is sent again.** An in-proof transaction that
  is included but reverts still pays its fee, so every resend that is included costs a fee.
- **`Abandon`**: send it only once the deshield in flight is known not to land (it was reported not landed
  and its resend was not sent). The flow then returns whatever reached `F`.
- **A bid reported as not landed that lands later** is corrected: the next read finds the payout, the outcome
  becomes filled, and the collateral is claimed (`a_bid_that_lands_after_it_was_given_up_is_still_claimed`).
- **Anyone can send dust to `F`** while the flow runs. `P` pays for the reshields, not `F`, so the dust can
  always be swept, at the cost of one more in-proof fee (`dust_on_the_one_time_account_is_swept`). The live
  example stops after four rounds in any case.
- **Anyone can pay `Q`'s alias** once it is public. The flow claims only the auction's own payment and leaves the
  rest for `Q`'s owner (`a_strangers_payment_to_the_alias_does_not_disturb_the_flow`).
- **Fees paid inside a proof keep their surplus as a tip.** The plans set no refund target, so whatever the
  in-proof fee pays above what the block charges is not returned. The live driver measures the plan and prices it
  at the next block's ceiling with the SDK's margin. The amount is fixed before the proof is made, so base fees
  that rise while a slow proof is made can leave it too low. The sequencer then refuses the transaction and
  nothing has moved. `F`'s own transactions declare their fee and are refunded the unused part.
- **Spends of one private account are sequenced.** Every proof spends `P`'s current note, so two of them
  cannot be in flight together, and the SDK makes a second flow from the same accounts wait.

### Proofs in the end-to-end run

By default `v04/scripts/e2e.sh` runs with `E2E_PROOFS=dev`: the private stage proves in risc0 dev mode and
the sequencer is started with `RISC0_DEV_MODE=1`, so no real proof is made or checked, in that stage or any
other. `E2E_PROOFS=real` is the real-proof mode; it ran once, on 2026-12-24.

## The RFP's client rules and where they stand

| Rule | 0.4 private bid |
|---|---|
| Fresh ephemeral account per operation (PRIV3, PA3) | One-time account per bid; never planned twice |
| Reshield not skippable (PRIV1) | The collateral is paid straight to a private account; the flow reports complete only when nothing is left; a stopped reshield is reported pending with `F` and what is left |
| Reshield target private, explicit error otherwise (PRIV2) | A public target is refused (`ReshieldTargetPublic`) |
| Atomic token-and-gas deshield (PA2) | Not met as worded: two deshields, sequenced, with `F` opening its holding between them (R14-2, ADR-093). The bid in one transaction has no deshield: one proof pays the stablecoin and the fee (ADR-094) |

Evidence and status per requirement: `REQUIREMENTS.md`, rows PRIV1 to PRIV3 and PA1 to PA4.
