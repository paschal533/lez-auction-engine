# Development

Day-to-day build and test commands. The CI job list, with the local equivalent of each job, is in
[architecture/ci.md](architecture/ci.md).

## 0.4 engine (`v04/`)

The 0.4 engine is its own cargo workspace. It needs Rust 1.98.1 (pinned in `v04/rust-toolchain.toml`) and the
risc0 toolchain with r0vm 3.1.0. Prerequisites and the end-to-end script are in [v04/README.md](../v04/README.md).

```bash
cd v04
cargo test --workspace
cargo test -p sdk --features session
RISC0_SKIP_BUILD=1 cargo clippy --workspace --all-targets -- -D warnings
```

On a machine short of memory, set `CARGO_BUILD_JOBS=1` or `2`. The first build compiles LEZ and takes 15 to 20
minutes with two jobs.

## v0.2.4 engine (root workspace)

Rust 1.94.0 (pinned by `rust-toolchain.toml`) and Python 3 are enough for the core checks. Format is checked
only on our crates with `-p`, because the vendored code keeps its upstream formatting. From the repository root,
on Linux or inside WSL:

```bash
scripts/wsl-cargo.sh fmt -p auction_core -p auction_engine_core -p auction_engine_program -p engine_integration_tests -p auction_sdk -p auction_cli -- --check
scripts/wsl-cargo.sh clippy --locked -p auction_core --all-targets -- -D warnings
PROPTEST_CASES=5000 scripts/wsl-cargo.sh test --locked -p auction_core
scripts/wsl-cargo.sh run --locked -q -p auction_core --example vectors > /tmp/vectors.json && python3 tools/differential/check.py /tmp/vectors.json
```

The last line is the differential check: the example prints test vectors from the Rust core, and
`tools/differential/check.py` replays them against an independent Python model.

CI additionally runs `PROPTEST_CASES=2000 cargo test --locked -p auction_core --test invariants --test s5_pause_onset`,
and builds the guests with the pinned risc0 toolchain to run the program, SDK, CLI and vendored suites, the IDL
drift check and the hook patch-series check.

### The on-chain programs

The programs build only on Linux or inside WSL, with the risc0 toolchain. Run every cargo command through
`scripts/wsl-cargo.sh`: it keeps the target directory on the Linux disk and sets `RISC0_DEV_MODE=1`.

```bash
scripts/wsl-cargo.sh test -p engine_integration_tests
```

## Working from Windows

Git Bash on Windows cannot resolve the LEZ and risc0 git dependencies (`programs/UPSTREAM.md`, ADR-025), so
cargo runs inside WSL. From Git Bash, wrap a command like this, with the path of your own checkout:

```bash
MSYS_NO_PATHCONV=1 wsl -d Ubuntu-20.04 -e bash -lc 'cd /mnt/c/path/to/lez-auction-engine && scripts/wsl-cargo.sh test -p engine_integration_tests'
```

`MSYS_NO_PATHCONV=1` stops Git Bash from rewriting `/mnt/...` paths. The repository stores text with LF line
endings (`.gitattributes`).

## Spikes

The spikes under `spikes/` need the risc0 toolchain and are not part of either workspace. Each one has its own
document in [spikes/](spikes/) with the exact commands.
