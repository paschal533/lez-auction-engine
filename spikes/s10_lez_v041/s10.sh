#!/usr/bin/env bash
# S10 driver (run inside WSL): copy this spike to ~/lez-spikes/s10 (building on /mnt/c is slow)
# and run its in-process tests on LEZ v0.4.1 with risc0 3.1.0's r0vm, leaving the rzup default
# (3.0.5, used by the other branches) alone.
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WORK="$HOME/lez-spikes/s10"
source "$HOME/lez-spikes/s1/env.sh"
export CARGO_TARGET_DIR="$HOME/lez-target/s10" CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=1
# `lee` executes guests through `default_executor()` (risc0-zkvm `client`), i.e. an r0vm binary.
export RISC0_SERVER_PATH="$HOME/.risc0/extensions/v3.1.0-cargo-risczero-x86_64-unknown-linux-gnu/r0vm"

mkdir -p "$WORK"
rsync -a --delete --exclude target --exclude Cargo.lock --exclude guest/Cargo.lock "$HERE/" "$WORK/"
# Reuse the committed lock files when present.
[ -f "$HERE/Cargo.lock" ] && cp "$HERE/Cargo.lock" "$WORK/Cargo.lock"
[ -f "$HERE/guest/Cargo.lock" ] && cp "$HERE/guest/Cargo.lock" "$WORK/guest/Cargo.lock"
cd "$WORK"
case "${1:-test}" in
  build) cargo test --no-run ;;
  test)  cargo test -- --nocapture --test-threads=1 ;;
  *) echo "usage: s10.sh [build|test]"; exit 2 ;;
esac
