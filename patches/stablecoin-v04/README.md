# The 0.4 stablecoin hook series (Plan 16)

Patches against upstream `lez-programs` at the commit in `UPSTREAM`, applied with `git am` at its root. They add
the auction engine's hooks to the upstream LEZ 0.4 stablecoin (ADR-089). Spike S13's throwaway seizure
(`spikes/s13_upstream_stablecoin/`) is not part of this series.

| File | What it is |
|---|---|
| `UPSTREAM` | The pin: repository, branch and full commit id. Read by the check, never sourced. |
| `0001-*.patch` | Hook 1: `SetLiquidationEngine`. The admin binds the one actor allowed to seize; stored as the last field of `Engine`. Nothing reads it until hook 2. |

Check it against a local clone (the script reads the clone and uses no network):

```bash
git -C ~/lez-programs fetch origin refactor/lez-v0.4.x
v04/scripts/check-stablecoin-patches.sh --drift ~/lez-programs
```

Exit 1 means a patch no longer applies to the pin. Exit 3 means upstream has commits after the pin in
`programs/stablecoin`, `programs/token` or `programs/twap_oracle`: read them, then move the pin and re-export.
The v0.2.4 series is separate: `patches/stablecoin/`, checked by `scripts/check-hook-patches.sh`.

Run for 0001 on 2026-12-20, in a scratch clone at the pin: upstream's unit tests for `stablecoin_core` (90),
`stablecoin_program` (291, five of them new) and `stablecoin_ffi` (47 and 1), clippy on those three with
`-D warnings`, and `make idl PROGRAM=stablecoin` (the regenerated `artifacts/stablecoin-idl.json` is in the
patch). Not run: the guests' build, upstream's integration tests, `make clippy-guest`. Upstream's own
`docs/stablecoin/README.md` and the wallet module's C++ are not updated by the patch.
