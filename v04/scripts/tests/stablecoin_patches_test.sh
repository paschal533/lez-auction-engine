#!/usr/bin/env bash
# Tests for v04/scripts/check-stablecoin-patches.sh. Plain Bash; run as
# `bash v04/scripts/tests/stablecoin_patches_test.sh`. No network: "upstream" is a small git
# repository made under /tmp, with the three program folders the series depends on.
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SCRIPT="$HERE/../check-stablecoin-patches.sh"
T="$(mktemp -d /tmp/stablecoin-patches-test.XXXXXX)"
trap 'rm -rf "$T"' EXIT
GIT=(git -c user.email=test@local -c user.name=test -c commit.gpgsign=false -c init.defaultBranch=main)

# new_case <name>: an upstream with one commit (the pin), an empty series and a pin file.
new_case() {
  CASE="$T/$1"; UP="$CASE/upstream"; SERIES="$CASE/series"
  mkdir -p "$UP/programs/stablecoin/src" "$UP/programs/token" "$UP/programs/twap_oracle" "$UP/apps" "$SERIES"
  printf 'fn a() {}\n' > "$UP/programs/stablecoin/src/lib.rs"
  printf 'token\n' > "$UP/programs/token/t.rs"
  printf 'oracle\n' > "$UP/programs/twap_oracle/o.rs"
  printf 'app\n' > "$UP/apps/a.txt"
  "${GIT[@]}" -C "$UP" init -q
  "${GIT[@]}" -C "$UP" add -A
  "${GIT[@]}" -C "$UP" commit -qm pin
  PIN="$("${GIT[@]}" -C "$UP" rev-parse HEAD)"
  write_pin "$PIN"
}

write_pin() {
  printf 'UPSTREAM_URL=https://example.invalid/lez-programs.git\nUPSTREAM_BRANCH=main\nUPSTREAM_COMMIT=%s\n' \
    "$1" > "$SERIES/UPSTREAM"
}

# add_patch <number> <new lib.rs content>: a patch made on a scratch branch of upstream, then
# upstream is put back on main at the pin.
add_patch() {
  "${GIT[@]}" -C "$UP" checkout -q -b "patch$1" "$PIN"
  printf '%s\n' "$2" > "$UP/programs/stablecoin/src/lib.rs"
  "${GIT[@]}" -C "$UP" commit -qam "patch $1"
  "${GIT[@]}" -C "$UP" format-patch -1 --start-number "$1" -o "$SERIES" --quiet
  "${GIT[@]}" -C "$UP" checkout -q main
}

# upstream_commit <file> <content>: upstream's main moves on after the pin.
upstream_commit() {
  printf '%s\n' "$2" > "$UP/$1"
  "${GIT[@]}" -C "$UP" add -A
  "${GIT[@]}" -C "$UP" commit -qm "upstream: $1"
}

run() { OUT="$(SERIES_DIR="$SERIES" bash "$SCRIPT" "$@" 2>&1)"; RC=$?; }
fail() { echo "  $*" >> "$FAILS"; }
expect_rc() { [[ "$RC" == "$1" ]] || fail "exit $RC, expected $1; output: $OUT"; }
expect_out() { grep -qF -- "$1" <<< "$OUT" || fail "output lacks '$1': $OUT"; }

an_empty_series_applies() {
  run "$UP"
  expect_rc 0
  expect_out "0 patch(es) apply to ${PIN:0:12}"
}

a_patch_that_applies_is_counted() {
  add_patch 1 'fn a() {} fn seize() {}'
  run "$UP"
  expect_rc 0
  expect_out "1 patch(es) apply to ${PIN:0:12}"
}

a_patch_that_does_not_apply_fails() {
  add_patch 1 'fn a() {} fn seize() {}'
  sed -i 's/^-fn a() {}$/-fn something_else() {}/' "$SERIES"/0001-*.patch
  run "$UP"
  expect_rc 1
  expect_out "does not apply"
}

a_clone_without_the_pinned_commit_fails() {
  write_pin 0000000000000000000000000000000000000001
  run "$UP"
  expect_rc 2
  expect_out "pinned commit"
}

a_pin_file_missing_a_key_fails() {
  printf 'UPSTREAM_BRANCH=main\n' > "$SERIES/UPSTREAM"
  run "$UP"
  expect_rc 2
  expect_out "UPSTREAM_COMMIT"
}

a_missing_clone_argument_is_a_usage_error() {
  run
  expect_rc 2
  expect_out "usage"
}

drift_is_silent_when_upstream_has_not_moved() {
  run --drift "$UP"
  expect_rc 0
  expect_out "no drift"
}

drift_ignores_commits_outside_the_three_programs() {
  upstream_commit apps/a.txt 'app, changed'
  run --drift "$UP"
  expect_rc 0
  expect_out "no drift"
  expect_out "1 commit(s) after the pin"
}

drift_fails_when_a_program_the_series_depends_on_changed() {
  upstream_commit apps/a.txt 'app, changed'
  upstream_commit programs/token/t.rs 'token, changed'
  run --drift "$UP"
  expect_rc 3
  expect_out "upstream: programs/token/t.rs"
  expect_out "1 of 2 commit(s) after the pin touch"
}

drift_still_checks_that_the_series_applies() {
  add_patch 1 'fn a() {} fn seize() {}'
  sed -i 's/^-fn a() {}$/-fn something_else() {}/' "$SERIES"/0001-*.patch
  run --drift "$UP"
  expect_rc 1
}

the_series_is_applied_to_the_pin_not_to_the_clone_head() {
  add_patch 1 'fn a() {} fn seize() {}'
  upstream_commit programs/stablecoin/src/lib.rs 'fn rewritten_upstream() {}'
  run "$UP"
  expect_rc 0
  expect_out "1 patch(es) apply to ${PIN:0:12}"
}

a_failing_patch_shows_the_reason_git_gave() {
  add_patch 1 'fn a() {} fn seize() {}'
  sed -i 's/^-fn a() {}$/-fn something_else() {}/' "$SERIES"/0001-*.patch
  run "$UP"
  expect_rc 1
  expect_out "patch failed"
}

a_pin_file_with_crlf_and_trailing_spaces_is_read() {
  printf 'UPSTREAM_BRANCH=main  \r\nUPSTREAM_COMMIT=%s \r\n' "$PIN" > "$SERIES/UPSTREAM"
  run --drift "$UP"
  expect_rc 0
  expect_out "no drift"
}

a_missing_pin_file_is_named() {
  rm "$SERIES/UPSTREAM"
  run "$UP"
  expect_rc 2
  expect_out "no pin file"
}

drift_names_each_program_the_series_depends_on() {
  local path
  for path in programs/stablecoin/src/lib.rs programs/twap_oracle/o.rs; do
    upstream_commit "$path" "changed $path"
    run --drift "$UP"
    expect_rc 3
    expect_out "upstream: $path"
  done
}

drift_refuses_a_branch_that_does_not_contain_the_pin() {
  upstream_commit apps/a.txt 'app, changed'
  write_pin "$("${GIT[@]}" -C "$UP" rev-parse HEAD)"
  "${GIT[@]}" -C "$UP" reset -q --hard HEAD~1
  run --drift "$UP"
  expect_rc 2
  expect_out "does not contain the pinned commit"
}

drift_prefers_the_remote_branch_over_a_stale_local_one() {
  "${GIT[@]}" clone -q "$UP" "$CASE/clone"
  upstream_commit programs/token/t.rs 'token, changed'
  "${GIT[@]}" -C "$CASE/clone" fetch -q origin
  run --drift "$CASE/clone"
  expect_rc 3
  expect_out "drift on origin/main"
}

TESTS=(
  the_series_is_applied_to_the_pin_not_to_the_clone_head
  a_failing_patch_shows_the_reason_git_gave
  a_pin_file_with_crlf_and_trailing_spaces_is_read
  a_missing_pin_file_is_named
  drift_names_each_program_the_series_depends_on
  drift_refuses_a_branch_that_does_not_contain_the_pin
  drift_prefers_the_remote_branch_over_a_stale_local_one
  an_empty_series_applies
  a_patch_that_applies_is_counted
  a_patch_that_does_not_apply_fails
  a_clone_without_the_pinned_commit_fails
  a_pin_file_missing_a_key_fails
  a_missing_clone_argument_is_a_usage_error
  drift_is_silent_when_upstream_has_not_moved
  drift_ignores_commits_outside_the_three_programs
  drift_fails_when_a_program_the_series_depends_on_changed
  drift_still_checks_that_the_series_applies
)

passed=0; failed=0
for t in "${TESTS[@]}"; do
  new_case "$t"
  FAILS="$T/$t.fails"; : > "$FAILS"
  "$t"
  if [[ -s "$FAILS" ]]; then
    echo "FAIL $t"; cat "$FAILS"; failed=$((failed + 1))
  else
    echo "ok   $t"; passed=$((passed + 1))
  fi
done
echo "$passed passed, $failed failed"
[[ "$failed" -eq 0 ]]
