#!/usr/bin/env bash
# The --verify cases of testnet_test.sh, which sources this file after its stubs and helpers; not run
# on its own.

# A finished run (all five programs recorded) for the --verify tests.
verify_fixture() {
  run_ts --send --stages deploy
  expect_rc 0
  RUN="$(run_dir)"
  stub_reset
}

verify_passes_when_all_five_match() {
  verify_fixture
  run_raw --verify "$RUN"
  expect_rc 0
  expect_out "verify ok: 5 programs"
  expect_log "^probe url=$STUB_URL programs=.* local=1$"
  expect_no_log "^wallet "
  expect_no_log "^example (slice|system|tier2)"
}

verify_needs_no_wallet_payer_or_guests() {
  verify_fixture
  rm -rf "$CASE/wallet" "$CASE/guests"
  env -i PATH="$BIN:/usr/local/bin:/usr/bin:/bin" HOME="$CASE/home" ENV_SH=/nonexistent STUB_DIR="$STUB" STUB_LOG="$STUB/log" bash "$SCRIPT" --verify "$RUN" > "$OUT" 2>&1 < /dev/null
  RC=$?
  expect_rc 0
  expect_out "verify ok: 5 programs"
}

verify_reports_a_mismatch() {
  verify_fixture
  printf 'engine
token
' > "$STUB/local_mismatch"
  run_raw --verify "$RUN"
  expect_rc 11
  expect_out "MISMATCH engine"
  expect_out "MISMATCH token"
  expect_out "match oracle"
  expect_out "3 of 5"
}

verify_reports_a_missing_or_unreadable_program() {
  local oracle
  verify_fixture
  oracle="$(sed -n 's/^ORACLE_PROGRAM=//p' "$RUN/programs.env")"
  echo "$oracle" > "$STUB/missing_program"
  run_raw --verify "$RUN"
  expect_rc 11
  expect_out "MISSING oracle"
  rm "$STUB/missing_program"
  echo "$oracle" > "$STUB/unknown_program"
  run_raw --verify "$RUN"
  expect_rc 11
  expect_out "UNREADABLE oracle"
}

verify_refuses_an_incomplete_run_and_a_wrong_chain() {
  verify_fixture
  sed -i '/^ENGINE_PROGRAM=/d' "$RUN/programs.env"
  run_raw --verify "$RUN"
  expect_rc 11
  expect_out "NOT RECORDED engine"
  run_raw --verify "$CASE/nowhere"
  expect_rc 2
  write_probe "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" 60000 120000
  run_raw --verify "$RUN"
  expect_rc 8
  expect_out "another chain"
  echo 1 > "$STUB/probe.rc"
  run_raw --verify "$RUN"
  expect_rc 7
}

# Each guest has its own image id; the comparison must pair each name with its own program.
verify_pairs_each_name_with_its_own_program() {
  local pair name var id hex token oracle
  verify_fixture
  : > "$STUB/image_by_id"; : > "$STUB/local_by_name"
  for pair in token:TOKEN:11 oracle:ORACLE:22 mock_host:HOST:33 relay:RELAY:44 engine:ENGINE:55; do
    IFS=: read -r name var hex <<< "$pair"
    id="$(sed -n "s/^${var}_PROGRAM=//p" "$RUN/programs.env" | tail -n 1)"
    [[ -n "$id" ]] || fail "the fixture recorded no ${var}_PROGRAM"
    hex="$(printf "$hex%.0s" {1..32})"
    echo "$id $hex" >> "$STUB/image_by_id"
    echo "$name $hex" >> "$STUB/local_by_name"
  done
  run_raw --verify "$RUN"
  expect_rc 0
  expect_out "verify ok: 5 programs"
  token="$(sed -n 's/^TOKEN_PROGRAM=//p' "$RUN/programs.env" | tail -n 1)"
  oracle="$(sed -n 's/^ORACLE_PROGRAM=//p' "$RUN/programs.env" | tail -n 1)"
  sed -i -e "s/^TOKEN_PROGRAM=.*/TOKEN_PROGRAM=$oracle/" -e "s/^ORACLE_PROGRAM=.*/ORACLE_PROGRAM=$token/" "$RUN/programs.env"
  run_raw --verify "$RUN"
  expect_rc 11
  expect_out "MISMATCH token"
  expect_out "MISMATCH oracle"
  expect_out "match engine"
  expect_out "3 of 5"
}

verify_fails_when_the_probe_prints_no_local_id() {
  verify_fixture
  echo engine > "$STUB/local_omit"
  run_raw --verify "$RUN"
  expect_rc 7
  expect_out "no local image id for engine"
}
