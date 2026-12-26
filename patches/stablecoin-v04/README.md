# The 0.4 stablecoin hook series (Plan 16)

Patches against upstream `lez-programs` at the commit in `UPSTREAM`, applied with `git am` at its root. They add
the auction engine's hooks to the upstream LEZ 0.4 stablecoin (ADR-089). Spike S13's throwaway seizure
(`spikes/s13_upstream_stablecoin/`) is not part of this series.

| File | What it is |
|---|---|
| `UPSTREAM` | The pin: repository, branch and full commit id. Read by the check, never sourced. |
| `0001-*.patch` | Hook 1: `SetLiquidationEngine`. The admin binds the one actor allowed to seize, stored as the last field of `Engine`. An actor of the stablecoin's own program is refused. |
| `0002-*.patch` | Hook 2: `LiquidatePosition { custody, reply_to_account_id, reply_to_program_id, max_debt, min_remainder }`, sent to the position's actor by the bound actor. The position asks the engine; the engine checks the caller, reads the clock, accrues, refuses a position that is still collateralized at the projected redemption price, and orders the part; the position transfers the collateral to `custody` and sends the report (index 5, then position, owner, collateral, normalized debt, nominal debt rounded up). `max_debt` and `min_remainder` are debt with the fees included, converted at the accrued accumulator (`normalized_limits`), like the amounts of repay and generate. A remainder under `minimum_debt_amount` is taken too. Allowed while frozen. |
| `0003-*.patch` | Hook 3: `LiquidationEngineFreeze`, sent to the engine actor by the bound actor. Sets `is_frozen`; only the freeze authority unfreezes. |
| `0004-*.patch` | Hook 4: `ReadState` at any stablecoin actor replies LEZ's `StateReply` to the sender. |

Check it against a local clone (the script reads the clone and uses no network):

```bash
git -C ~/lez-programs fetch origin refactor/lez-v0.4.x
v04/scripts/check-stablecoin-patches.sh --drift ~/lez-programs
```

Exit 1 means a patch no longer applies to the pin. Exit 3 means upstream has commits after the pin in
`programs/stablecoin`, `programs/token` or `programs/twap_oracle`: read them, then move the pin and re-export.
The v0.2.4 series is separate: `patches/stablecoin/`, checked by `scripts/check-hook-patches.sh`.

What the series does not do: nothing on chain makes the liquidation engine pay for the debt a seizure removes.
`total_normalized_debt` falls and the collateral moves on the strength of the admin's binding alone, so a wrongly
bound or faulty liquidation engine can take collateral and erase debt. The accrual uses the 128-bit accumulator,
as upstream's repay and generate do; a liquidation would fail where they fail.

Until 2026-12-23 the two limits of hook 2 were normalized debt and the engine converted them. The message bytes did
not change, so an engine and a stablecoin from different sides of that date do not fail, they use the wrong unit.
Build both from one checkout (ADR-092, decision D3).

Run on 2026-12-26 on a standalone LEZ v0.4.1 sequencer: the patched stablecoin deployed and initialised, all four hooks
used by the auction engine through a collateral auction, a freeze, a debt auction, a surplus auction and two private
bids (ADR-095 in `docs/design-log.md`, `v04/scripts/e2e.sh logos` and the three stages after it).

Run on 2026-12-23 after that change, on the refolded series (dev mode, in-process): `stablecoin_core` 102 and
`stablecoin_program` 334 unit tests, the 8 liquidation integration tests on the real guests, and the engine's own crate
against it (`v04/upstream_host_tests`, 77 tests). The rest below was run on the series before the change.

Run on 2026-12-20, in a scratch clone at the pin with all four applied (dev mode, in-process, no chain):

- unit tests: `stablecoin_core` 99, `stablecoin_program` 332, `stablecoin_ffi` 47 and 1;
- upstream's stablecoin integration suite on the real guests: 51 passed, 8 of them new (refused before a
  binding, refused from another actor, refused on a healthy position, a part then the rest seized and reported,
  fees accrued first, allowed while frozen, the freeze, the state read);
- clippy with `-D warnings` on those crates, on `integration_tests` and on the stablecoin guest; `make idl`
  (the regenerated `artifacts/stablecoin-idl.json` is in the patches);
- cycles: `LiquidatePosition` 297,845 (part) and 297,828 (whole), each six days after the last accrual with a
  surplus mint; upstream's own rows rose by 173 to 2,400 cycles against the unpatched pin.

The integration suite, the cycle rows and the guest lint were run once, at the end state of the series; patches
0002 to 0004 were each checked with unit tests and clippy only. One independent review of 0002 found no critical
or high issue; its low findings are fixed in the series. Not run: upstream's other test targets, the wallet
module's C++, a real proof. Upstream's `docs/stablecoin/README.md` is not updated.
