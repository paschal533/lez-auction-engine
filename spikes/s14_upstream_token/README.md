# Spike S14: the auction's token moves on upstream's token

Throwaway spike code; the write-up is `docs/spikes/S14.md`. Upstream sources are not in this repo.

| File | What it is |
|---|---|
| `token-probe-throwaway.patch` | A probe guest (`auction_probe`) and one ignored cycle test (`spike_s14_auction_token_cycles`). Apply with `git apply` to a scratch clone of `lez-programs` at `1bcbaa2`, after `spikes/s13_upstream_stablecoin/seize-throwaway.patch`. |
