#!/usr/bin/env bash
# Tests for v04/scripts/testnet.sh. Plain Bash; run as `bash v04/scripts/tests/testnet_test.sh`.
# No network, no toolchain: `wallet` and `cargo` are stubs on PATH that log their arguments and follow
# the outcome files in the case's stub directory (probe.out, balance, fail.<example>,
# nocomplete.<example>, deploy_fail_at, missing_program, leak). Every script run gets a clean
# environment (env -i), a throwaway HOME and a state dir under /tmp, never under /mnt. The stubs'
# URL is https://stub.invalid: nothing here can reach a real node.
set -uo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SCRIPT="$HERE/../testnet.sh"
T="$(mktemp -d /tmp/testnet-test.XXXXXX)"
trap 'rm -rf "$T"' EXIT
BIN="$T/bin"
STUB_URL="https://stub.invalid"
BLOCK1="ecf7242b99f61c56286c0007d13189dca873f142f46487a3c45f7dfeff37096e"
mkdir -p "$BIN"

cat > "$BIN/wallet" <<'EOF'
#!/usr/bin/env bash
echo "wallet $*" >> "$STUB_LOG"
bump() { local n; n=$(( $(cat "$STUB_DIR/$1" 2>/dev/null || echo 0) + 1 )); echo "$n" > "$STUB_DIR/$1"; echo "$n"; }
case "${1:-} ${2:-} ${3:-}" in
  "account new public")
    printf 'Generated new account with account_id Public/Acc%s\n' "$(printf '%04d' "$(bump n_account)" | tr 0 z)" ;;
  "account get --account-id")
    printf 'Balance %s, nonce 1\n' "$(cat "$STUB_DIR/balance")" ;;
  "program-loader deploy "*)
    n="$(bump n_deploy)"
    if [[ "$n" == "$(cat "$STUB_DIR/deploy_fail_at" 2>/dev/null || echo 0)" ]]; then echo "deploy refused" >&2; exit 1; fi
    echo "deployed" ;;
  *) echo "unexpected wallet command: $*" >&2; exit 3 ;;
esac
EOF

cat > "$BIN/cargo" <<'EOF'
#!/usr/bin/env bash
echo "cargo $* pw=${LEE_WALLET_PASSWORD-unset}" >> "$STUB_LOG"
[[ "${1:-}" == run ]] || exit 0
ex=""; prev=""
for a in "$@"; do [[ "$prev" == --example ]] && ex="$a"; prev="$a"; done
if [[ "$ex" == probe ]]; then
  echo "probe url=${SEQUENCER_URL:-} programs=${PROGRAMS:-} local=${PRINT_LOCAL_IMAGE_IDS:-}" >> "$STUB_LOG"
  if [[ -f "$STUB_DIR/probe.rc" ]]; then echo "node unreachable" >&2; exit "$(cat "$STUB_DIR/probe.rc")"; fi
  cat "$STUB_DIR/probe.out"
  IFS=, read -r -a ids <<< "${PROGRAMS:-}"
  for id in "${ids[@]}"; do
    [[ -n "$id" ]] || continue
    # missing_program / unknown_program: empty file = every id, else the ids listed (one per line).
    if [[ -f "$STUB_DIR/missing_program" ]] && { [[ ! -s "$STUB_DIR/missing_program" ]] || grep -qxF "$id" "$STUB_DIR/missing_program"; }; then
      echo "program $id image missing"
    elif [[ -f "$STUB_DIR/unknown_program" ]] && grep -qxF "$id" "$STUB_DIR/unknown_program"; then
      echo "program $id image unknown"
    elif [[ -f "$STUB_DIR/image_by_id" ]] && grep -q "^$id " "$STUB_DIR/image_by_id"; then
      # image_by_id: lines `<id> <hex>`, the node's image for that id.
      echo "program $id image $(sed -n "s/^$id //p" "$STUB_DIR/image_by_id" | head -n 1)"
    else
      echo "program $id image $(printf 'ab%.0s' {1..32})"
    fi
  done
  if [[ "${PRINT_LOCAL_IMAGE_IDS:-}" == 1 ]]; then
    # local_mismatch: names (one per line) whose local image id differs from the stub node's `abab...`.
    for g in token oracle mock_host relay engine; do
      # local_omit: names (one per line) the probe prints no local line for.
      if [[ -f "$STUB_DIR/local_omit" ]] && grep -qxF "$g" "$STUB_DIR/local_omit"; then continue; fi
      if [[ -f "$STUB_DIR/local_mismatch" ]] && grep -qxF "$g" "$STUB_DIR/local_mismatch"; then
        echo "local $g image $(printf 'cd%.0s' {1..32})"
      elif [[ -f "$STUB_DIR/local_by_name" ]] && grep -q "^$g " "$STUB_DIR/local_by_name"; then
        # local_by_name: lines `<name> <hex>`, the local guest's image id.
        echo "local $g image $(sed -n "s/^$g //p" "$STUB_DIR/local_by_name" | head -n 1)"
      else
        echo "local $g image $(printf 'ab%.0s' {1..32})"
      fi
    done
  fi
  exit 0
fi
echo "example $ex RUN_TAG=${RUN_TAG:-} SLACK_MS=${SLACK_MS:-} GRAN=${CLOCK_GRANULARITY_MS:-} TIMEOUT=${INCLUSION_TIMEOUT_S:-} DEPTH=${CONFIRM_DEPTH:-} RESENDS=${TIMED_RESENDS:-} DEV=${RISC0_DEV_MODE:-} URL=${SEQUENCER_URL:-} SECRET_FILE=${SESSION_SECRET_FILE:-} PAYER=${PAYER:-} TOKEN=${TOKEN_PROGRAM:-} ORACLE=${ORACLE_PROGRAM:-} HOST=${HOST_PROGRAM:-} RELAY=${RELAY_PROGRAM:-} ENGINE=${ENGINE_PROGRAM:-} LEAD=${DIRECT_LEAD_S:-} SECOND=${DIRECT_SECOND_BID:-} T2=${TIER2_MAX_AGE_MS:-}/${TIER2_SPACING_MS:-}/${TIER2_GRACE_MS:-}/${TIER2_GRACE_MIN_GAP_MS:-}/${TIER2_WAIT_LIMIT_S:-} W=${TIER2_TWAP_WINDOW_MS:-} S=${TIER2_STALE_BID_MAX_AGE_MS:-}" >> "$STUB_LOG"
[[ -f "$STUB_DIR/leak" ]] && cat "${SESSION_SECRET_FILE:-/dev/null}"
n="$(( $(cat "$STUB_DIR/n_block" 2>/dev/null || echo 100) + 1 ))"; echo "$n" > "$STUB_DIR/n_block"
echo "first step                 tx aa$n block $n cycles 1 gas_limit 1 max_fee 9 fee        10"
echo "second step                tx bb$n block $((n + 1)) cycles 1 gas_limit 1 max_fee 9 fee        10"
if [[ -f "$STUB_DIR/fail.$ex" ]]; then echo "boom" >&2; exit 1; fi
case "$ex" in
  system) echo "scan ok: 2 auctions" ;;
  tier2) echo "health_cap ok: 1"; echo "chunks ok: 1"; echo "delay ok: 1" ;;
  direct) [[ -f "$STUB_DIR/direct_public" ]] || echo "public ok: x"; echo "direct ok: bid a claim b" ;;
esac
[[ -f "$STUB_DIR/nocomplete.$ex" ]] || echo "$ex complete"
EOF
chmod +x "$BIN/wallet" "$BIN/cargo"

# ---- fixtures and helpers -------------------------------------------------------------------

new_case() {
  local g
  CASE="$T/$1"; STUB="$CASE/stub"; STATE="$CASE/state"; OUT="$CASE/out"
  mkdir -p "$STUB" "$CASE/home" "$CASE/wallet" "$CASE/guests" "$CASE/token-guests"
  : > "$STUB/log"
  echo 1000000000 > "$STUB/balance"
  write_probe "$BLOCK1" 60000 120000
  write_wallet_config "$STUB_URL" 30s 121 10
  echo '{}' > "$CASE/wallet/storage.json"
  for g in token oracle mock_host relay engine; do
    head -c "$([[ "$g" == engine ]] && echo 200000 || echo 1000)" /dev/zero > "$CASE/guests/$g"
    cp "$CASE/guests/$g" "$CASE/guests/$g.bin"
  done
  # The Logos token's guest is the one to deploy; our earlier token's, still built beside the others, never is.
  head -c 150000 /dev/zero > "$CASE/token-guests/token"
  cp "$CASE/token-guests/token" "$CASE/token-guests/token.bin"
  CASE_ENV=()
}

# write_probe <block1> <p50> <max>
write_probe() {
  cat > "$STUB/probe.out" <<EOF
head 12461
zone abcd
block1 $1
gaps n=40 min=59921 p50=$2 max=$3
base_fee 1
clock Clock111
EOF
}

# probe_unknown <key>: that line reads `<key> unknown`.
probe_unknown() { sed -i "s/^$1 .*/$1 unknown/" "$STUB/probe.out"; }

# write_wallet_config <addr> <timeout> <blocks> <retries>
write_wallet_config() {
  printf '{\n  "sequencer": { "sequencer_addr": "%s" },\n  "seq_poll_timeout": "%s",\n  "seq_tx_poll_max_blocks": %s,\n  "seq_poll_max_retries": %s,\n  "seq_block_poll_max_amount": 100\n}\n' \
    "$1" "$2" "$3" "$4" > "$CASE/wallet/wallet_config.json"
}

# run_raw ARGS...: the script in a clean environment, output to $OUT, status to $RC.
run_raw() {
  env -i PATH="$BIN:/usr/local/bin:/usr/bin:/bin" HOME="$CASE/home" ENV_SH=/nonexistent \
    STUB_DIR="$STUB" STUB_LOG="$STUB/log" LEE_WALLET_HOME_DIR="$CASE/wallet" PAYER=Public/PayerAccount1 \
    GUESTS_DIR="$CASE/guests" TOKEN_GUESTS_DIR="$CASE/token-guests" ${CASE_ENV[@]+"${CASE_ENV[@]}"} bash "$SCRIPT" "$@" > "$OUT" 2>&1 < /dev/null
  RC=$?
}
# run_ts ARGS...: run_raw with the stub URL and this case's state dir.
run_ts() { run_raw "$@" --url "$STUB_URL" --state-dir "$STATE"; }

pending_id() { sed -n "s/^PENDING_$2=//p" "$1/pending.env" | tail -n 1; }
run_dir() { find "$STATE" -maxdepth 1 -type d -name 'run-*' | sort | tail -n 1; }
stub_reset() { : > "$STUB/log"; }

fail() { echo "    $*" >> "$FAILS"; }
expect_rc() { [[ "$RC" -eq "$1" ]] || fail "exit $RC, expected $1: $(tail -n 3 "$OUT" | tr '\n' '|')"; }
expect_out() { grep -qF -- "$1" "$OUT" || fail "output lacks '$1': $(tail -n 3 "$OUT" | tr '\n' '|')"; }
expect_log() { grep -qE -- "$1" "$STUB/log" || fail "stub log lacks /$1/"; }
expect_no_log() { ! grep -qE -- "$1" "$STUB/log" || fail "stub log has /$1/"; }
expect_file_has() { grep -qF -- "$2" "$1" || fail "$1 lacks '$2'"; }
expect_eq() { [[ "$1" == "$2" ]] || fail "$3: got '$1', expected '$2'"; }

# ---- tests ----------------------------------------------------------------------------------

preflight_only_sends_nothing() {
  run_ts --preflight-only
  expect_rc 0
  expect_out "preflight ok"
  expect_log "account get"
  expect_no_log "deploy"
  expect_no_log "account new"
  expect_no_log "^example "
  [[ ! -e "$STATE" ]] || fail "the state dir was created by a preflight"
}

a_state_dir_under_mnt_is_refused() {
  run_raw --preflight-only --url "$STUB_URL" --state-dir /mnt/c/testnet-test-never-created/state
  expect_rc 2
  expect_out "under /mnt"
  [[ ! -e /mnt/c/testnet-test-never-created ]] || fail "a path under /mnt was created"
  expect_no_log "wallet"
}

a_foreign_state_dir_is_refused() {
  mkdir -p "$STATE"; echo x > "$STATE/something"
  run_ts --send
  expect_rc 2
  expect_out "not a testnet.sh state directory"
  expect_no_log "account new"
}

another_chain_is_refused() {
  write_probe "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" 60000 120000
  run_ts --send
  expect_rc 8
  expect_out "another chain"
  expect_no_log "deploy"
  [[ ! -e "$STATE" ]] || fail "a run directory was created for another chain"
}

slow_blocks_are_refused() {
  write_probe "$BLOCK1" 60000 250000
  run_ts --preflight-only
  expect_rc 9
  expect_out "--allow-slow-blocks"
  run_ts --preflight-only --allow-slow-blocks
  expect_rc 0
}

the_240000_boundary_passes() {
  write_probe "$BLOCK1" 60000 240000
  run_ts --preflight-only
  expect_rc 0
  write_probe "$BLOCK1" 60000 240001
  run_ts --preflight-only
  expect_rc 9
}

a_poor_payer_is_refused() {
  echo 619999999 > "$STUB/balance"
  run_ts --preflight-only
  expect_rc 5
  expect_out "MIN_NATIVE 620000000"
  echo 620000000 > "$STUB/balance"
  run_ts --preflight-only
  expect_rc 0
}

an_unknown_probe_fact_is_refused() {
  local fact
  for fact in block1 gaps base_fee; do
    write_probe "$BLOCK1" 60000 120000
    probe_unknown "$fact"
    run_ts --send
    expect_rc 7
    expect_out "did not establish $fact"
  done
  expect_no_log "account new"
  echo 3 > "$STUB/probe.rc"
  run_ts --send
  expect_rc 7
  expect_out "node unreachable"
}

the_session_secret_is_private_and_never_logged() {
  local run bad
  run_ts --send
  expect_rc 0
  run="$(run_dir)"
  [[ -n "$run" ]] || { fail "no run directory"; return; }
  expect_eq "$(stat -c %a "$run/session.secret")" 600 "secret mode"
  grep -Eq '^[0-9a-f]{64}$' "$run/session.secret" || fail "the secret is not 64 hex characters"
  bad="$(grep -rlF -f "$run/session.secret" --exclude=session.secret "$CASE" || true)"
  [[ -z "$bad" ]] || fail "the secret appears in: $bad"
  bad="$(find "$run" -type f ! -perm 600)"; [[ -z "$bad" ]] || fail "files not 600: $bad"
  bad="$(find "$run" -type d ! -perm 700)"; [[ -z "$bad" ]] || fail "directories not 700: $bad"
  expect_eq "$(stat -c %a "$STATE")" 700 "state dir mode"
  expect_log "SECRET_FILE=$run/session.secret"
  expect_log "DEV=1"
}

resume_skips_recorded_programs() {
  local run
  echo 3 > "$STUB/deploy_fail_at"
  run_ts --send
  expect_rc 1
  run="$(run_dir)"
  expect_eq "$(grep -c '_PROGRAM=' "$run/programs.env")" 2 "ids recorded after the failure"
  # The refused deploy never landed: the node holds nothing at the pending header, and --stages
  # names deploy, so the guest is sent again.
  rm "$STUB/deploy_fail_at"; pending_id "$run" HOST_PROGRAM > "$STUB/missing_program"; stub_reset
  run_ts --resume "$run" --stages deploy
  expect_rc 0
  expect_log "deploy --elf .*/mock_host.bin"
  expect_log "deploy --elf .*/relay.bin"
  expect_log "deploy --elf .*/engine.bin"
  expect_no_log "deploy --elf .*/token.bin"
  expect_no_log "deploy --elf .*/oracle.bin"
  expect_eq "$(grep -c '_PROGRAM=' "$run/programs.env")" 5 "ids recorded after the resume"
  [[ -f "$run/done.deploy" ]] || fail "no done.deploy after the resume"
}

a_failed_stage_resumes_under_a_new_tag() {
  local run tag
  touch "$STUB/fail.slice"
  run_ts --send
  expect_rc 1
  run="$(run_dir)"
  tag="$(sed -n 's/^RUN_TAG=//p' "$run/run.env")"
  rm "$STUB/fail.slice"; stub_reset
  run_ts --resume "$run"
  expect_rc 10
  expect_out "may have landed"
  expect_no_log "^example "
  run_ts --resume "$run" --stages slice
  expect_rc 0
  expect_log "^example slice RUN_TAG=$tag-r2 "
  expect_file_has "$run/run.env" "RUN_TAG_SLICE=$tag-r2"
  stub_reset
  run_ts --resume "$run"
  expect_rc 0
  expect_log "^example system RUN_TAG=$tag "
  expect_no_log "^example slice "
}

slack_follows_the_measured_gap() {
  write_probe "$BLOCK1" 60000 130000
  run_ts --send --stages deploy,slice,system,tier2
  expect_rc 0
  expect_log "^example slice .*SLACK_MS=190000 GRAN=1000 TIMEOUT=900 "
  new_case slack_b
  write_probe "$BLOCK1" 60000 260000
  run_ts --send
  expect_rc 9
  run_ts --send --allow-slow-blocks
  expect_rc 0
  expect_log "^example slice .*SLACK_MS=300000 "
}

a_slack_override_is_used_checked_and_kept_on_resume() {
  local run v
  CASE_ENV=(SLACK_MS=300000)
  touch "$STUB/fail.slice"
  run_ts --send
  expect_rc 1
  expect_out "clock slack from SLACK_MS: 300000"
  expect_log "^example slice .*SLACK_MS=300000 "
  run="$(run_dir)"
  expect_file_has "$run/run.env" "SLACK_MS=300000"
  rm "$STUB/fail.slice"; stub_reset
  CASE_ENV=(SLACK_MS=5000)
  run_ts --resume "$run" --stages slice
  expect_rc 0
  expect_log "^example slice .*SLACK_MS=300000 "
  for v in 999 300001 abc 60.5 " 70000" 0070000 -5; do
    CASE_ENV=("SLACK_MS=$v"); stub_reset
    run_ts --send
    expect_rc 2
    expect_out "SLACK_MS must be a whole number from 1000 to 300000"
    expect_no_log "account new"
  done
  CASE_ENV=(SLACK_MS=0070000)
  run_ts --preflight-only
  expect_rc 2
  CASE_ENV=(SLACK_MS=1000)
  run_ts --preflight-only
  expect_rc 0
  expect_out "SLACK_MS=1000 "
}

# The confirmation depth: a default, an environment value that is checked, and (unlike the slack,
# which is on chain) one a resume may change, since it only sets how long this side waits.
the_confirm_depth_defaults_is_checked_and_may_change_on_resume() {
  local run v
  touch "$STUB/fail.slice"
  run_ts --send
  expect_rc 1
  expect_out "CONFIRM_DEPTH=16"
  expect_log "^example slice .* DEPTH=16 "
  expect_log "^example slice .* RESENDS=2 "
  run="$(run_dir)"
  expect_file_has "$run/run.env" "CONFIRM_DEPTH=16"
  rm "$STUB/fail.slice"; stub_reset
  CASE_ENV=(CONFIRM_DEPTH=24)
  run_ts --resume "$run" --stages slice
  expect_rc 0
  expect_out "confirmation depth from CONFIRM_DEPTH: 24"
  expect_log "^example slice .* DEPTH=24 "
  expect_file_has "$run/run.env" "CONFIRM_DEPTH=24"
  for v in 65 abc 1.5 " 5" -1 007; do
    CASE_ENV=("CONFIRM_DEPTH=$v"); stub_reset
    run_ts --send
    expect_rc 2
    expect_out "CONFIRM_DEPTH must be a whole number from 0 to 64"
    expect_no_log "account new"
  done
  CASE_ENV=(CONFIRM_DEPTH=0)
  run_ts --preflight-only
  expect_rc 0
  expect_out "CONFIRM_DEPTH=0"
}

# A run directory made before the setting existed has no CONFIRM_DEPTH line: a resume records the
# default there and uses it.
a_run_from_before_the_depth_setting_resumes_at_the_default() {
  local run
  touch "$STUB/fail.slice"
  run_ts --send
  expect_rc 1
  run="$(run_dir)"
  sed -i '/^CONFIRM_DEPTH=/d' "$run/run.env"
  rm "$STUB/fail.slice"; stub_reset
  run_ts --resume "$run" --stages slice
  expect_rc 0
  expect_log "^example slice .* DEPTH=16 "
  expect_file_has "$run/run.env" "CONFIRM_DEPTH=16"
  # A recorded value that is not a block count is refused before the stage is built.
  echo "CONFIRM_DEPTH=0100" >> "$run/run.env"; stub_reset
  run_ts --resume "$run" --stages slice
  expect_rc 2
  expect_out "CONFIRM_DEPTH must be a whole number from 0 to 64 (got '0100' from run.env)"
  expect_no_log "^example "
}

wrong_wallet_settings_are_refused() {
  local before after variant
  for variant in "http://other.invalid 30s 121 10" "$STUB_URL 12s 121 10" "$STUB_URL 30s 20 10" "$STUB_URL 30s 121 50"; do
    # shellcheck disable=SC2086
    write_wallet_config $variant
    before="$(find "$CASE/wallet" -printf '%p %T@ %s\n' | sort; find "$CASE/wallet" -type f -exec cksum {} + | sort)"
    stub_reset
    run_ts --send
    expect_rc 2
    expect_out '"seq_poll_timeout": "30s"'
    expect_out '"seq_tx_poll_max_blocks": 121'
    expect_out '"seq_poll_max_retries": 10'
    expect_out "\"sequencer_addr\": \"$STUB_URL\""
    after="$(find "$CASE/wallet" -printf '%p %T@ %s\n' | sort; find "$CASE/wallet" -type f -exec cksum {} + | sort)"
    expect_eq "$after" "$before" "wallet home for '$variant'"
    [[ ! -s "$STUB/log" ]] || fail "something ran before the refusal for '$variant'"
  done
  printf '{"sequencer_addr": "%s/", "seq_poll_timeout": "30s", "seq_tx_poll_max_blocks": 121, "seq_poll_max_retries": 10}\n' \
    "$STUB_URL" > "$CASE/wallet/wallet_config.json"
  run_ts --preflight-only
  expect_rc 0
}

tier2_timing_scales_with_the_median_gap() {
  local run
  write_probe "$BLOCK1" 60000 120000
  run_ts --send
  expect_rc 0
  run="$(run_dir)"
  for kv in TIER2_MAX_AGE_MS=720000 TIER2_SPACING_MS=160000 TIER2_GRACE_MS=120000 TIER2_GRACE_MIN_GAP_MS=120000 TIER2_WAIT_LIMIT_S=3600 TIER2_TWAP_WINDOW_MS=1200000 TIER2_STALE_BID_MAX_AGE_MS=2400000; do
    expect_file_has "$run/run.env" "$kv"
  done
  expect_log "^example tier2 .*T2=720000/160000/120000/120000/3600 W=1200000 S=2400000$"
  new_case timing_k1; write_probe "$BLOCK1" 15000 20000
  run_ts --send
  expect_log "^example tier2 .*T2=180000/40000/30000/30000/900 W=300000 S=600000$"
  new_case timing_k2; write_probe "$BLOCK1" 15001 20000
  run_ts --send
  expect_log "^example tier2 .*T2=360000/80000/60000/60000/1800 W=600000 S=1200000$"
}

an_explicit_tier2_value_wins() {
  local run
  CASE_ENV=(TIER2_SPACING_MS=150000 TIER2_STALE_BID_MAX_AGE_MS=1000000)
  touch "$STUB/fail.tier2"
  run_ts --send
  expect_rc 1
  run="$(run_dir)"
  expect_file_has "$run/run.env" "TIER2_SPACING_MS=150000"
  expect_file_has "$run/run.env" "TIER2_MAX_AGE_MS=720000"
  expect_log "^example tier2 .*T2=720000/150000/120000/120000/3600 W=1200000 S=1000000$"
  rm "$STUB/fail.tier2"; stub_reset
  CASE_ENV=(TIER2_SPACING_MS=1)
  run_ts --resume "$run" --stages tier2
  expect_rc 0
  expect_log "^example tier2 .*T2=720000/150000/120000/120000/3600 W=1200000 S=1000000$"
}

a_full_run_completes_and_summarises() {
  local run segs
  run_ts --send
  expect_rc 0
  run="$(run_dir)"
  for s in deploy slice system tier2; do [[ -f "$run/done.$s" ]] || fail "no done.$s"; done
  segs="$(grep 'deploy --elf .*/engine.bin' "$STUB/log" | sed 's/.*--segments \(.*\) --payer.*/\1/' | wc -w)"
  expect_eq "$segs" 3 "segments of the 200000-byte engine"
  expect_log "^example slice RUN_TAG=tn[0-9TZ]+ .*PAYER=Public/PayerAccount1 TOKEN=Acc[A-Za-z0-9]+ ORACLE=Acc[A-Za-z0-9]+ HOST=Acc[A-Za-z0-9]+ RELAY=Acc[A-Za-z0-9]+ ENGINE=Acc[A-Za-z0-9]+ "
  expect_file_has "$run/summary.md" "| engine | Acc"
  expect_file_has "$run/summary.md" "| 200000 | 3 |"
  expect_file_has "$run/summary.md" "| tier2 | tn"
  expect_file_has "$run/summary.md" "| done | 101 | 102 | 2 | 20 |"
  expect_eq "$(grep -c . "$run/balances.tsv")" 9 "balance rows (header + before and after for four stages)"
  expect_no_log "account new .*Private"
  expect_no_log "^example direct "
  [[ -f "$run/deploy.log" ]] || fail "no deploy.log"
  grep -q "wallet" "$run/slice.log" && fail "wallet output outside deploy.log"
  return 0
}

a_missing_completion_line_fails_the_stage() {
  local run
  touch "$STUB/nocomplete.system"
  run_ts --send
  expect_rc 1
  expect_out "no 'system complete'"
  run="$(run_dir)"
  [[ ! -f "$run/done.system" ]] || fail "done.system written without the completion line"
  expect_no_log "^example tier2 "
}

resume_refuses_while_the_run_is_locked() {
  local run holder
  touch "$STUB/fail.slice"
  run_ts --send
  run="$(run_dir)"
  rm "$STUB/fail.slice"
  ( exec 9> "$run/.lock"; flock 9; : > "$CASE/held"; exec sleep 30 ) &
  holder=$!
  for _ in $(seq 1 50); do [[ -f "$CASE/held" ]] && break; sleep 0.1; done
  run_ts --resume "$run" --stages slice
  expect_rc 10
  expect_out "in use"
  kill "$holder"; wait "$holder" 2> /dev/null
  run_ts --resume "$run" --stages slice
  expect_rc 0
}

resume_refuses_another_node_or_chain() {
  local run
  run_ts --send
  run="$(run_dir)"
  run_raw --resume "$run" --url "https://other.invalid"
  expect_rc 10
  expect_out "another node"
  CASE_ENV=(TESTNET_BLOCK1=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa)
  run_raw --resume "$run"
  expect_rc 10
  CASE_ENV=()
  run_raw --resume "$run" --url "$STUB_URL"
  expect_rc 0
  expect_out "nothing to do"
}

resume_refuses_a_recorded_program_the_node_lacks() {
  local run
  echo 3 > "$STUB/deploy_fail_at"
  run_ts --send
  run="$(run_dir)"
  rm "$STUB/deploy_fail_at"; touch "$STUB/missing_program"; stub_reset
  run_ts --resume "$run"
  expect_rc 10
  expect_out "holds no program"
  expect_no_log "deploy"
}

usage_errors_exit_2() {
  run_raw
  expect_rc 2; expect_out "usage:"
  run_raw --bogus
  expect_rc 2; expect_out "usage:"
  run_raw --send --preflight-only
  expect_rc 2
  run_raw --resume
  expect_rc 2
  run_ts --send --stages slice,bogus
  expect_rc 2; expect_out "unknown stage 'bogus'"
  run_ts --send --stages ""
  expect_rc 2
  run_ts --send --stages slice
  expect_rc 2; expect_out "needs the five programs"
  CASE_ENV=(PAYER=)
  run_ts --preflight-only
  expect_rc 2; expect_out "PAYER is not set"
  CASE_ENV=()
  run_ts --resume "$CASE/home"
  expect_rc 2; expect_out "not a testnet.sh run directory"
  expect_no_log "wallet"
  [[ ! -e "$STATE" ]] || fail "a usage error created the state dir"
}

missing_pieces_exit_4() {
  rm "$CASE/guests/relay.bin"
  run_ts --preflight-only
  expect_rc 4; expect_out "relay"
  cp "$CASE/guests/relay" "$CASE/guests/relay.bin"
  rm "$CASE/wallet/storage.json"
  run_ts --preflight-only
  expect_rc 4; expect_out "never creates a wallet"
  expect_no_log "wallet"
}

the_logos_token_is_deployed_and_ours_never() {
  local segs
  run_ts --send --stages deploy
  expect_rc 0
  expect_log "deploy --elf .*/token-guests/token.bin"
  expect_no_log "deploy --elf .*[^-]guests/token.bin"
  segs="$(grep 'deploy --elf .*/token.bin' "$STUB/log" | sed 's/.*--segments \(.*\) --payer.*/\1/' | wc -w)"
  [[ "$segs" == 2 ]] || fail "the 150000-byte token needs 2 segments, got $segs"
}

a_missing_logos_token_guest_exits_4() {
  rm "$CASE/token-guests/token.bin"
  run_ts --preflight-only
  expect_rc 4; expect_out "token-guests/token"
}

with_prover() { printf '#!/bin/sh\n' > "$CASE/r0vm"; chmod +x "$CASE/r0vm"; CASE_ENV+=("RISC0_SERVER_PATH=$CASE/r0vm"); }

# The private bid runs only when it is named, proves for real, and has the other stages' settings.
the_direct_stage_proves_for_real_and_only_when_named() {
  with_prover
  run_ts --send --stages deploy,slice,direct
  expect_rc 0
  expect_log "^example slice .* DEV=1 .* LEAD= SECOND= "
  expect_log "^example direct RUN_TAG=tn[0-9TZ]+ .* DEV=0 .*SECRET_FILE=.*/session.secret .* LEAD=3600 SECOND=1 "
  [[ -f "$(run_dir)/done.direct" ]] || fail "no done.direct"
}

the_direct_stage_takes_its_settings_and_needs_its_checks() {
  with_prover
  CASE_ENV+=(DIRECT_LEAD_S=5400 DIRECT_SECOND_BID=0)
  touch "$STUB/direct_public"
  run_ts --send --stages deploy,direct
  expect_rc 1
  expect_log "^example direct .* LEAD=5400 SECOND=0 "
  expect_out "no 'public ok: '"
  [[ ! -f "$(run_dir)/done.direct" ]] || fail "done.direct without its check"
}

the_direct_stage_without_a_prover_exits_4() {
  run_ts --send --stages deploy,direct
  expect_rc 4; expect_out "r0vm"
  expect_no_log "deploy"
}

a_leaked_secret_is_detected() {
  touch "$STUB/leak"
  run_ts --send
  expect_rc 1
  expect_out "session secret appears in"
}

# A run whose third deploy (mock_host) was sent and refused/timed out: two programs recorded, one pending.
failed_third_deploy() {
  echo 3 > "$STUB/deploy_fail_at"
  run_ts --send
  expect_rc 1
  RUN="$(run_dir)"
  rm "$STUB/deploy_fail_at"; stub_reset
  [[ -n "$(pending_id "$RUN" HOST_PROGRAM)" ]] || fail "no pending id recorded for the deploy that was sent"
}

a_deploy_that_landed_unrecorded_is_recorded_not_resent() {
  failed_third_deploy
  run_ts --resume "$RUN"
  expect_rc 0
  expect_out "landed; recorded"
  expect_no_log "deploy --elf .*/mock_host.bin"
  expect_log "deploy --elf .*/relay.bin"
  expect_log "deploy --elf .*/engine.bin"
  expect_eq "$(grep -c '_PROGRAM=' "$RUN/programs.env")" 5 "programs recorded"
  [[ ! -s "$RUN/pending.env" ]] || fail "pending.env not cleared"
}

a_pending_deploy_not_on_the_node_blocks_a_plain_resume() {
  failed_third_deploy
  pending_id "$RUN" HOST_PROGRAM > "$STUB/missing_program"
  run_ts --resume "$RUN"
  expect_rc 10
  expect_out "may still be in flight"
  expect_no_log "program-loader deploy"
  expect_no_log "account new"
}

a_pending_deploy_is_resent_when_stages_name_deploy() {
  failed_third_deploy
  pending_id "$RUN" HOST_PROGRAM > "$STUB/missing_program"
  run_ts --resume "$RUN" --stages deploy,slice,system,tier2
  expect_rc 0
  expect_log "deploy --elf .*/mock_host.bin"
  expect_no_log "deploy --elf .*/token.bin"
}

a_pending_deploy_the_probe_cannot_read_blocks_resume() {
  failed_third_deploy
  pending_id "$RUN" HOST_PROGRAM > "$STUB/unknown_program"
  run_ts --resume "$RUN"
  expect_rc 10
  expect_out "did not establish"
  expect_no_log "program-loader deploy"
  run_ts --resume "$RUN" --stages deploy
  expect_rc 10
}

a_recorded_program_the_probe_cannot_read_exits_7() {
  failed_third_deploy
  sed -n 's/^TOKEN_PROGRAM=//p' "$RUN/programs.env" > "$STUB/unknown_program"
  run_ts --resume "$RUN"
  expect_rc 7
  expect_no_log "program-loader deploy"
}

unusable_tier2_timing_is_refused_before_anything_is_sent() {
  write_probe "$BLOCK1" 135001 120000
  run_ts --send
  expect_rc 2
  expect_out "TIER2_WAIT_LIMIT_S"
  [[ ! -e "$STATE" ]] || fail "a run directory was created"
  expect_no_log "account new"
  write_probe "$BLOCK1" 135000 120000
  run_ts --preflight-only
  expect_rc 0
  write_probe "$BLOCK1" 60000 120000
  CASE_ENV=(TIER2_SPACING_MS=30000)
  run_ts --send
  expect_rc 2
  expect_out "TIER2_SPACING_MS=30000"
  [[ ! -e "$STATE" ]] || fail "a run directory was created for a bad spacing"
  CASE_ENV=(TIER2_MAX_AGE_MS=40000)
  run_ts --send
  expect_rc 2
  expect_out "TIER2_MAX_AGE_MS"
  CASE_ENV=(TIER2_SPACING_MS=30000)
  run_ts --preflight-only --stages deploy,slice
  expect_rc 0
  # The window and the stale window do not follow an explicit value: each is refused naming itself
  # (the local defaults, 300000 and 600000, are too small for 60 s blocks).
  CASE_ENV=(TIER2_TWAP_WINDOW_MS=300000)
  run_ts --send
  expect_rc 2
  expect_out "TIER2_TWAP_WINDOW_MS=300000 must be at least 3 spacings"
  CASE_ENV=(TIER2_TWAP_WINDOW_MS=880000)
  run_ts --send
  expect_rc 2
  expect_out "TIER2_TWAP_WINDOW_MS=880000 must exceed TIER2_MAX_AGE_MS + one spacing = 880000 ms"
  CASE_ENV=(TIER2_STALE_BID_MAX_AGE_MS=720000)
  run_ts --send
  expect_rc 2
  expect_out "TIER2_STALE_BID_MAX_AGE_MS=720000 must be greater than TIER2_MAX_AGE_MS=720000"
  CASE_ENV=(TIER2_TWAP_WINDOW_MS=1280001)
  run_ts --send
  expect_rc 2
  expect_out "the 1280001 ms window (TIER2_TWAP_WINDOW_MS) must be at most 8 spacings"
  CASE_ENV=(TIER2_TWAP_WINDOW_MS=880001)
  run_ts --preflight-only
  expect_rc 0
}

a_resume_against_another_block_1_exits_10() {
  run_ts --send
  expect_rc 0
  write_probe "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" 60000 120000
  run_ts --resume "$(run_dir)"
  expect_rc 10
  expect_out "another chain"
}

the_wallet_password_is_not_passed_to_the_probe_or_the_build() {
  CASE_ENV=(LEE_WALLET_PASSWORD=hunter2)
  run_ts --send
  expect_rc 0
  expect_log "cargo run .*--example probe pw=unset$"
  expect_log "cargo build .* pw=unset$"
  expect_log "cargo run .*--example slice pw=hunter2$"
  grep -rqF hunter2 "$STATE" && fail "the password reached the run directory"
  return 0
}

resume_with_a_low_balance_says_what_to_do() {
  touch "$STUB/fail.slice"
  run_ts --send
  rm "$STUB/fail.slice"; echo 1000 > "$STUB/balance"
  run_ts --resume "$(run_dir)" --stages slice
  expect_rc 5
  expect_out "lower MIN_NATIVE"
}

the_state_dir_lock_stops_a_second_run() {
  local holder
  touch "$STUB/fail.slice"
  run_ts --send
  rm "$STUB/fail.slice"
  ( exec 8> "$STATE/.lock"; flock 8; : > "$CASE/held"; exec sleep 30 ) &
  holder=$!
  for _ in $(seq 1 50); do [[ -f "$CASE/held" ]] && break; sleep 0.1; done
  run_ts --resume "$(run_dir)" --stages slice
  expect_rc 10
  expect_out "state dir"
  stub_reset
  run_ts --send
  expect_rc 10
  expect_out "state dir"
  expect_no_log "account new"
  kill "$holder"; wait "$holder" 2> /dev/null
  run_ts --resume "$(run_dir)" --stages slice
  expect_rc 0
}

# The --verify tests (verify_fixture and the verify_* cases).
# shellcheck source=testnet_verify_cases.sh
source "$(dirname "${BASH_SOURCE[0]}")/testnet_verify_cases.sh"

# The engine's ranges are checked before anything is sent, like the relations between the values.
tier2_values_outside_the_engines_ranges_are_refused() {
  new_case ranges
  CASE_ENV=(TIER2_STALE_BID_MAX_AGE_MS=90000000)
  run_ts --send
  expect_rc 2
  expect_out "TIER2_STALE_BID_MAX_AGE_MS=90000000 must be at most 86400000"
  CASE_ENV=(TIER2_SPACING_MS=15000 TIER2_MAX_AGE_MS=20000 TIER2_TWAP_WINDOW_MS=45000 TIER2_STALE_BID_MAX_AGE_MS=40000)
  run_ts --send
  expect_rc 2
  expect_out "TIER2_TWAP_WINDOW_MS=45000 must be from 60000"
  [[ ! -e "$STATE" ]] || fail "a run directory was created"
  expect_no_log "account new"
  # The grace: a minimum gap of 0 with a grace on, a grace over the engine's maximum, a number bash and
  # the example would read differently.
  CASE_ENV=(TIER2_GRACE_MIN_GAP_MS=0)
  run_ts --send
  expect_rc 2
  expect_out "TIER2_GRACE_MIN_GAP_MS=0 with TIER2_GRACE_MS"
  CASE_ENV=(TIER2_GRACE_MS=90000000 TIER2_WAIT_LIMIT_S=100000)
  run_ts --send
  expect_rc 2
  expect_out "TIER2_GRACE_MS=90000000 must be at most 86400000"
  CASE_ENV=(TIER2_STALE_BID_MAX_AGE_MS=0200000000)
  run_ts --send
  expect_rc 2
  expect_out "no leading zero"
  [[ ! -e "$STATE" ]] || fail "a run directory was created for a bad grace"
  # A window of exactly 3 spacings passes.
  CASE_ENV=(TIER2_SPACING_MS=40000 TIER2_MAX_AGE_MS=50000 TIER2_TWAP_WINDOW_MS=120000 TIER2_GRACE_MS=30000 TIER2_STALE_BID_MAX_AGE_MS=600000)
  run_ts --preflight-only
  expect_rc 0
}

# A run started without tier2 records its timing unchecked; the check runs when tier2 joins.
tier2_joining_on_a_resume_is_checked() {
  new_case joinresume
  CASE_ENV=(TIER2_SPACING_MS=30000)
  run_ts --send --stages deploy,slice
  expect_rc 0
  RUN="$(run_dir)"
  stub_reset
  CASE_ENV=()
  run_ts --resume "$RUN" --stages tier2
  expect_rc 2
  expect_out "TIER2_SPACING_MS=30000"
  expect_no_log "^example tier2"
}

# An explicit slack never lifts the slow-block refusal, and one below the measured gap is warned about.
an_explicit_slack_does_not_lift_the_slow_block_refusal() {
  new_case slackgap
  write_probe "$BLOCK1" 60000 240001
  CASE_ENV=(SLACK_MS=300000)
  run_ts --send
  expect_rc 9
  write_probe "$BLOCK1" 60000 200000
  CASE_ENV=(SLACK_MS=60000)
  run_ts --preflight-only
  expect_rc 0
  expect_out "SLACK_MS 60000 is below 260000"
}

TESTS=(
  verify_pairs_each_name_with_its_own_program verify_fails_when_the_probe_prints_no_local_id
  tier2_values_outside_the_engines_ranges_are_refused tier2_joining_on_a_resume_is_checked
  an_explicit_slack_does_not_lift_the_slow_block_refusal
  preflight_only_sends_nothing a_state_dir_under_mnt_is_refused a_foreign_state_dir_is_refused
  another_chain_is_refused slow_blocks_are_refused the_240000_boundary_passes a_poor_payer_is_refused
  an_unknown_probe_fact_is_refused the_session_secret_is_private_and_never_logged
  resume_skips_recorded_programs a_failed_stage_resumes_under_a_new_tag slack_follows_the_measured_gap
  wrong_wallet_settings_are_refused tier2_timing_scales_with_the_median_gap an_explicit_tier2_value_wins
  a_full_run_completes_and_summarises a_missing_completion_line_fails_the_stage
  resume_refuses_while_the_run_is_locked resume_refuses_another_node_or_chain
  resume_refuses_a_recorded_program_the_node_lacks usage_errors_exit_2 missing_pieces_exit_4
  the_logos_token_is_deployed_and_ours_never a_missing_logos_token_guest_exits_4
  the_direct_stage_proves_for_real_and_only_when_named the_direct_stage_takes_its_settings_and_needs_its_checks
  the_direct_stage_without_a_prover_exits_4
  a_leaked_secret_is_detected a_deploy_that_landed_unrecorded_is_recorded_not_resent
  a_pending_deploy_not_on_the_node_blocks_a_plain_resume a_pending_deploy_is_resent_when_stages_name_deploy
  a_pending_deploy_the_probe_cannot_read_blocks_resume a_recorded_program_the_probe_cannot_read_exits_7
  unusable_tier2_timing_is_refused_before_anything_is_sent a_resume_against_another_block_1_exits_10
  the_wallet_password_is_not_passed_to_the_probe_or_the_build resume_with_a_low_balance_says_what_to_do
  the_state_dir_lock_stops_a_second_run a_slack_override_is_used_checked_and_kept_on_resume
  the_confirm_depth_defaults_is_checked_and_may_change_on_resume
  a_run_from_before_the_depth_setting_resumes_at_the_default
  verify_passes_when_all_five_match verify_needs_no_wallet_payer_or_guests verify_reports_a_mismatch
  verify_reports_a_missing_or_unreadable_program verify_refuses_an_incomplete_run_and_a_wrong_chain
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
