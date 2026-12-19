# The 0.4 stablecoin hook series (Plan 16)

Patches against upstream `lez-programs` at the commit in `UPSTREAM`, applied with `git am` at its root. They add
the auction engine's hooks to the upstream LEZ 0.4 stablecoin. The series is empty so far: spike S13
(`docs/spikes/S13.md`) measured a throwaway seizure, which is kept in `spikes/s13_upstream_stablecoin/` and is
not part of this series.

| File | What it is |
|---|---|
| `UPSTREAM` | The pin: repository, branch and full commit id. Read by the check, never sourced. |
| `NNNN-*.patch` | The series, in order. None yet. |

Check it against a local clone (the script reads the clone and uses no network):

```bash
git -C ~/lez-programs fetch origin refactor/lez-v0.4.x
v04/scripts/check-stablecoin-patches.sh --drift ~/lez-programs
```

Exit 1 means a patch no longer applies to the pin. Exit 3 means upstream has commits after the pin in
`programs/stablecoin`, `programs/token` or `programs/twap_oracle`: read them, then move the pin and re-export.
The v0.2.4 series is separate: `patches/stablecoin/`, checked by `scripts/check-hook-patches.sh`.
