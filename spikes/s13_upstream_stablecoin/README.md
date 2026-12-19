# Spike S13: the upstream 0.4 stablecoin as the auction engine's host

Throwaway spike code. The upstream sources are NOT in this repo: they were cloned and built in the WSL-native
filesystem at `~/lez-spikes/s13/lez-programs` (`logos-blockchain/lez-programs`, branch `refactor/lez-v0.4.x`,
commit `1bcbaa2c3e58be66fc38f98f601664aa01a3d481`). The write-up is `docs/spikes/S13.md`.

| File | What it is |
|---|---|
| `seize-throwaway.patch` | The smallest seizure asked by another program, plus one ignored cycle test (`spike_s13_seizure_cycles`). Apply with `git apply` to a scratch clone at the pinned commit. It is not the port: the caller check, the missing clock read and the missing health check are stand-ins, listed in the write-up. |

Run it as the write-up's Method section shows. Use `setsid` when the session has no terminal that is being read:
risc0's build script writes to `/dev/tty` and blocks otherwise.
