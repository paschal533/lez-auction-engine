#!/usr/bin/env bash
# Tests for v04/scripts/fetch-patched-stablecoin.sh, and that its result passes the clone check of
# v04/scripts/upstream-host-tests.sh. Plain Bash; run as
# `bash v04/scripts/tests/stablecoin_fetch_test.sh`. No network: "upstream" is a small git
# repository made under /tmp and named in the pin file by its path.
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SCRIPT="$HERE/../fetch-patched-stablecoin.sh"
HOST_TESTS="$HERE/../upstream-host-tests.sh"
T="$(mktemp -d /tmp/stablecoin-fetch-test.XXXXXX)"
trap 'rm -rf "$T"' EXIT
GIT=(git -c user.email=test@local -c user.name=test -c commit.gpgsign=false -c init.defaultBranch=main)

# new_case <name>: an upstream whose main has moved one commit past the pin, a series of one
# patch made at the pin, and a pin file naming the upstream by path.
new_case() {
  CASE="$T/$1"; UP="$CASE/upstream"; SERIES="$CASE/series"; DEST="$CASE/clone"
  mkdir -p "$UP/programs/stablecoin/src" "$SERIES"
  printf 'fn a() {}\n' > "$UP/programs/stablecoin/src/lib.rs"
  "${GIT[@]}" -C "$UP" init -q
  # A hosted upstream serves any commit by its id; a local one must be told to.
  "${GIT[@]}" -C "$UP" config uploadpack.allowAnySHA1InWant true
  "${GIT[@]}" -C "$UP" add -A
  "${GIT[@]}" -C "$UP" commit -qm pin
  PIN="$("${GIT[@]}" -C "$UP" rev-parse HEAD)"
  "${GIT[@]}" -C "$UP" checkout -q -b patch1 "$PIN"
  printf 'fn a() {} fn seize() {}\n' > "$UP/programs/stablecoin/src/lib.rs"
  "${GIT[@]}" -C "$UP" commit -qam "patch 1"
  "${GIT[@]}" -C "$UP" format-patch -1 --start-number 1 -o "$SERIES" --quiet
  "${GIT[@]}" -C "$UP" checkout -q main
  printf 'later\n' > "$UP/later.txt"
  "${GIT[@]}" -C "$UP" add -A
  "${GIT[@]}" -C "$UP" commit -qm "upstream moves on"
  write_pin "$UP" "$PIN"
}

write_pin() {
  printf 'UPSTREAM_URL=%s\nUPSTREAM_BRANCH=main\nUPSTREAM_COMMIT=%s\n' "$1" "$2" > "$SERIES/UPSTREAM"
}

run() { OUT="$(SERIES_DIR="$SERIES" bash "$SCRIPT" "$@" 2>&1)"; RC=$?; }
fail() { echo "  $*" >> "$FAILS"; }
expect_rc() { [[ "$RC" == "$1" ]] || fail "exit $RC, expected $1; output: $OUT"; }
expect_out() { grep -qF -- "$1" <<< "$OUT" || fail "output lacks '$1': $OUT"; }

the_clone_is_the_pin_plus_the_series() {
  run "$DEST"
  expect_rc 0
  expect_out "${PIN:0:12} plus 1 patch(es)"
  [[ "$(git -C "$DEST" rev-parse HEAD~1)" == "$PIN" ]] || fail "the patch does not sit on the pin"
  grep -q 'fn seize' "$DEST/programs/stablecoin/src/lib.rs" || fail "the patch is not applied"
  [[ ! -e "$DEST/later.txt" ]] || fail "the clone holds a commit after the pin"
}

the_host_tests_script_accepts_the_clone() {
  run "$DEST"
  expect_rc 0
  OUT="$(SERIES_DIR="$SERIES" bash "$HOST_TESTS" --check-only "$DEST" 2>&1)"; RC=$?
  expect_rc 0
  expect_out "${PIN:0:12} plus 1 patch(es)"
  # The clone is shallow; the check must read it without git complaining.
  ! grep -qi "warning" <<< "$OUT" || fail "the check warns on the shallow clone: $OUT"
}

a_patch_that_does_not_apply_fails() {
  sed -i 's/^-fn a() {}$/-fn something_else() {}/' "$SERIES"/0001-*.patch
  run "$DEST"
  expect_rc 1
  expect_out "does not apply"
}

a_commit_the_upstream_does_not_have_fails() {
  write_pin "$UP" 0000000000000000000000000000000000000001
  run "$DEST"
  expect_rc 1
  expect_out "could not fetch"
}

an_empty_series_is_refused() {
  rm "$SERIES"/*.patch
  run "$DEST"
  expect_rc 2
  expect_out "no patches"
}

a_directory_that_is_not_empty_is_refused() {
  mkdir -p "$DEST"; printf 'mine\n' > "$DEST/keep.txt"
  run "$DEST"
  expect_rc 2
  expect_out "not an empty directory"
  [[ "$(cat "$DEST/keep.txt")" == "mine" ]] || fail "the directory was touched"
}

a_pin_file_missing_the_url_fails() {
  printf 'UPSTREAM_BRANCH=main\nUPSTREAM_COMMIT=%s\n' "$PIN" > "$SERIES/UPSTREAM"
  run "$DEST"
  expect_rc 2
  expect_out "UPSTREAM_URL"
}

a_missing_argument_is_a_usage_error() {
  run
  expect_rc 2
  expect_out "usage"
}

failed=0; passed=0
for t in the_clone_is_the_pin_plus_the_series the_host_tests_script_accepts_the_clone \
  a_patch_that_does_not_apply_fails a_commit_the_upstream_does_not_have_fails \
  an_empty_series_is_refused a_directory_that_is_not_empty_is_refused \
  a_pin_file_missing_the_url_fails a_missing_argument_is_a_usage_error; do
  FAILS="$T/fails.$t"; : > "$FAILS"
  new_case "$t"
  "$t"
  if [[ -s "$FAILS" ]]; then echo "FAIL $t"; cat "$FAILS"; failed=$((failed + 1))
  else echo "ok   $t"; passed=$((passed + 1)); fi
done
echo "$passed passed, $failed failed"
[[ "$failed" == 0 ]]
