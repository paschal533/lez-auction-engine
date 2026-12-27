#!/usr/bin/env bash
# Runs every cargo-fuzz target for SECONDS each (spec §10) and fails at the end if any of them crashed.
# Needs `rustup toolchain install nightly` and cargo-fuzz. Builds go to $CARGO_TARGET_DIR/fuzz (WSL:
# $HOME/lez-target/plan2/fuzz, deleted after use).
#   scripts/fuzz-smoke.sh [SECONDS=60]
set -euo pipefail
secs="${1:-60}"
repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
tdir="${CARGO_TARGET_DIR:-$repo/target}/fuzz"
cd "$repo"
# A prebuilt cargo-fuzz (the CI one) is a musl binary and builds for musl unless told otherwise; the sanitizer
# needs the host's own glibc target.
host="$(rustc +nightly -vV | sed -n 's/^host: //p')"
targets="$(cargo +nightly fuzz list)"
# A crash in one target does not hide the others: every target runs, then the script fails.
failed=()
for t in $targets; do
  echo "== fuzz $t for $secs s"
  cargo +nightly fuzz run --target "$host" --target-dir "$tdir" "$t" -- -max_total_time="$secs" -rss_limit_mb=4096 \
    || failed+=("$t")
done
if ((${#failed[@]})); then
  echo "fuzz-smoke: failed: ${failed[*]}" >&2
  exit 1
fi
echo "fuzz-smoke: every target ran $secs s without a crash"
