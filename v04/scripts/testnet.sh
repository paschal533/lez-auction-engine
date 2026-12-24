#!/usr/bin/env bash
# The v0.4 auction engine examples (slice, system, tier2, direct) on a public LEZ v0.4 testnet, as a
# resumable run (Plan 15). Inside Linux or WSL, from anywhere:
#   v04/scripts/testnet.sh --preflight-only     read-only checks, sends nothing
#   v04/scripts/testnet.sh --send               deploy the five guests, then run the stages
#   v04/scripts/testnet.sh --resume RUN_DIR     continue an interrupted --send run
#   v04/scripts/testnet.sh --verify RUN_DIR     read-only: each program the run recorded holds, on the
#                                               node, the image id of the local guest of that name
# The token it deploys is the Logos token the engine runs on (lez-programs at the commit pinned in
# v04/Cargo.toml), as e2e.sh does. Runs recorded before PR #28 deployed our earlier token; do not resume them.
# Options:
#   --stages LIST        comma-separated subset of deploy,slice,system,tier2,direct, always run in that
#                        order (default all but direct, the private bid in one transaction: it makes
#                        seven real proofs of 10 to 40 minutes each and needs about 10 GB of free memory). With --resume, naming a stage that has a log but no done
#                        marker re-runs it under the next tag suffix (-r2, -r3, ...).
#   --state-dir DIR      default $HOME/lez-target/testnet-v04, or TESTNET_STATE_DIR; not under /mnt
#   --url URL            default https://testnet.lez.logos.co, or TESTNET_URL
#   --allow-slow-blocks  accept a largest block gap above 240000 ms (the preflight refuses otherwise)
#
# Environment:
#   LEE_WALLET_HOME_DIR  required: the owner's existing testnet wallet (it must hold PAYER's key and
#                        its wallet_config.json must carry the URL and the runbook poll values; the
#                        script checks this and never edits it). Set LEE_WALLET_PASSWORD if the wallet
#                        has a password. The script never creates or restores a wallet: it refuses a
#                        wallet home without storage.json, because the wallet prints its recovery
#                        phrase when it creates storage.
#   PAYER                required: the fee payer, Public/<account id>
#   MIN_NATIVE           payer balance needed (default 620000000)
#   TESTNET_BLOCK1       expected block-1 hash (default the one recorded in docs/spikes/S12.md)
#   TESTNET_URL, TESTNET_STATE_DIR  see the options
#   GUESTS_DIR           the built guests (default $CARGO_TARGET_DIR/riscv-guest/methods/v04-guests/
#                        riscv32im-risc0-zkvm-elf/release, CARGO_TARGET_DIR default ~/lez-target/v041)
#   TOKEN_GUESTS_DIR     the built Logos token guest (default $CARGO_TARGET_DIR/riscv-guest/token-methods/
#                        token-guest/riscv32im-risc0-zkvm-elf/release; building the examples builds it)
#   WALLET_BIN           the LEZ v0.4.1 wallet (default: wallet on PATH)
#   ENV_SH               sourced first if it is a file (default ~/lez-spikes/s1/env.sh), as e2e.sh
#   TIER2_MAX_AGE_MS, TIER2_SPACING_MS, TIER2_GRACE_MS, TIER2_GRACE_MIN_GAP_MS, TIER2_TWAP_WINDOW_MS,
#   TIER2_STALE_BID_MAX_AGE_MS, TIER2_WAIT_LIMIT_S
#                        taken from the environment when set; otherwise the defaults of the tier2
#                        example (180000, 40000, 30000, 30000, 300000, 600000 ms; 900 s) scaled by
#                        k = ceil(p50 block gap / 15000), at least 1, the wait limit capped at 3600 s.
#                        Fixed in run.env when the run starts and reused unchanged by --resume.
#   SLACK_MS             the engine's clock slack for the run, a whole number in 1000..=300000 (300000 is
#                        the engine's maximum). Unset: the probe's largest gap + 60000, capped at 300000.
#                        Fixed in run.env when the run starts and reused unchanged by --resume.
#   DIRECT_LEAD_S        the direct stage: how far ahead its bid is proved, in seconds (default 3600; a proof
#                        that takes longer loses its bid, and only time). The proofs are made here.
#   DIRECT_SECOND_BID    0 leaves out the direct stage's second bid, one proof less (default 1)
#   CONFIRM_DEPTH        how many later blocks a sent transaction's block needs before the examples
#                        count the transaction as landed, a whole number in 0..=64 (default 16). The
#                        public testnet has replaced blocks it had already served, so the first block
#                        that lists a transaction is not yet its block there. Kept in run.env; a
#                        --resume uses the run's value unless the environment sets another, which
#                        is then recorded (it changes only how long this side waits, nothing on chain).
#
# Not read from the environment: TIMED_RESENDS. The script passes 2 to every stage (a constant
# below); only the slice example's Liquidate and Bid use it.
#
# A run directory <state dir>/run-<UTC timestamp> (mode 700, files 600) holds session.secret (32
# random bytes as hex, created once, passed to the examples as SESSION_SECRET_FILE and never printed),
# run.env, programs.env, pending.env, deploy.log, <stage>.log, done.<stage>, balances.tsv and
# summary.md. pending.env holds PENDING_<NAME>_PROGRAM=<header id> for a deploy that was sent and not
# yet recorded as landed; --resume asks the node (probe) about each: a program image there means it
# landed (recorded, not redeployed); "missing" means it may still be in flight (exit 10, unless
# --stages names deploy, which sends it again); "unknown" is exit 10. A lock on the state dir keeps
# two runs (and so one payer) from sending at once. Only the
# wallet's own output goes to deploy.log; nothing written there or elsewhere holds the session secret.
# Nothing is deleted. All stages but direct send public transactions, which need no proof
# (RISC0_DEV_MODE=1). direct proves for real (RISC0_DEV_MODE=0), on this machine and nowhere else: a
# proving service would see the bidder's private accounts. What it publishes is what the example's
# own text says; its two private key sets derive from session.secret.
#
# --verify RUN_DIR needs no wallet and no PAYER, takes no lock and sends nothing: it runs the probe once
# with the run's recorded program ids and PRINT_LOCAL_IMAGE_IDS=1, and compares, for token, oracle,
# mock_host, relay and engine, the image id the node reports with the id of the guest built here (the
# `methods` crate's, each of the eight words little-endian). Exit 0 only if all five match.
#
# Exit codes: 2 usage, environment, wallet settings or state dir; 4 tools, guests or wallet files
# missing; 5 payer below MIN_NATIVE; 7 node unreachable or a needed fact not established; 8 another
# chain (block 1 differs; on a resume 10); 9 blocks too slow; 10 a resume would risk sending a step
# twice (the run or state dir is in use, another node or chain, a stage or deploy that may have
# landed, a recorded program the node lacks); 11 --verify found a program missing, unreadable or with
# an image id other than the local guest's (or a program not recorded); 1 a stage failed. The tier2 timing is checked against
# the example's own rules before anything is sent (exit 2, naming the variable).
set -euo pipefail
# Keys and logs of a public-network run are private: 700 directories, 600 files.
umask 077

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
V04="$(cd "$HERE/.." && pwd)"
ENV_SH="${ENV_SH:-$HOME/lez-spikes/s1/env.sh}"
# shellcheck disable=SC1090
[[ -f "$ENV_SH" ]] && source "$ENV_SH"

USAGE="usage: testnet.sh (--preflight-only | --send | --resume RUN_DIR | --verify RUN_DIR) [--stages LIST] [--state-dir DIR] [--url URL] [--allow-slow-blocks]"
DEFAULT_URL="https://testnet.lez.logos.co"
# Block 1 of the public testnet, as recorded in docs/spikes/S12.md.
DEFAULT_BLOCK1="ecf7242b99f61c56286c0007d13189dca873f142f46487a3c45f7dfeff37096e"
DEFAULT_MIN_NATIVE=620000000
MAX_GAP_OK_MS=240000
SLACK_EXTRA_MS=60000
SLACK_CAP_MS=300000
SLACK_MIN_MS=1000
BASE_GAP_MS=15000
CLOCK_GRANULARITY_MS=1000
INCLUSION_TIMEOUT_S=900
# Blocks a transaction's block must have after it before the examples take its outcome. On
# 2026-12-15 the public testnet replaced a block it had served (18432) with an empty one, and the
# stretches of empty blocks seen that day were up to 13 blocks long.
DEFAULT_CONFIRM_DEPTH=16
CONFIRM_DEPTH_MAX=64
# How many times an example sends a Liquidate or a Bid again with a fresh time claim after it
# reverted on its claim alone (the block before its own is stamped past the slack). Each resend is
# a new transaction and a new fee; a revert the claim does not explain is never sent again.
TIMED_RESENDS=2
WAIT_LIMIT_CAP_S=3600
# lee/program_loader MAX_SEGMENT_DATA_LEN: the loader stores a user ELF in chunks of this size.
SEGMENT_DATA_LEN=$((96 * 1024))
GUEST_ORDER=(token oracle mock_host relay engine)
STAGE_ORDER=(deploy slice system tier2 direct)
DEFAULT_DIRECT_LEAD_S=3600
# The runbook's wallet settings for the public testnet. The wallet's poller is time-based: it makes
# (max blocks - 1) rounds of (max retries + 1) lookups and one sleep of the timeout, so these give
# 120 x (11 lookups + 30 s), a little over an hour for one transaction. On 2026-12-14 and 2026-12-15
# program segments waited 6 min 50 s and about 28 min for inclusion on the public testnet.
WALLET_POLL_TIMEOUT="30s"
WALLET_POLL_MAX_BLOCKS=121
WALLET_POLL_MAX_RETRIES=10
# The tier2 example's own timing rules (v04/sdk/examples/tier2/timing.rs: WINDOW_SPACINGS, TWAP_MIN_OBS,
# WAIT_SPACINGS and Timing::check); keep in step with it.
TIER2_WINDOW_SPACINGS=8
# The engine's own ranges (v04/risk_core/src/args.rs: TWAP_WINDOW_MIN_MS, TWAP_WINDOW_MAX_MS,
# TWAP_SPACING_MIN_MS, GRACE_MAX_MS; the stale-bid window is at most MAX_ORACLE_AGE_MS).
TIER2_WINDOW_MIN_MS=60000
TIER2_WINDOW_MAX_MS=86400000
TIER2_SPACING_MIN_MS=1000
TIER2_STALE_BID_LIMIT_MS=86400000
TIER2_GRACE_MAX_MS=86400000
# A setting is a decimal whole number without a leading zero, at most 12 digits (bash would read a
# leading zero as octal, the example reads decimal).
WHOLE_NUMBER='^(0|[1-9][0-9]{0,11})$'
TIER2_MIN_OBS=3
TIER2_WAIT_SPACINGS=4
ROOT_MARKER=".testnet-v04-state"
RUN_MARKER=".testnet-v04-run"
WALLET_BIN="${WALLET_BIN:-wallet}"
GUESTS_DIR="${GUESTS_DIR:-${CARGO_TARGET_DIR:-$HOME/lez-target/v041}/riscv-guest/methods/v04-guests/riscv32im-risc0-zkvm-elf/release}"
TOKEN_GUESTS_DIR="${TOKEN_GUESTS_DIR:-${CARGO_TARGET_DIR:-$HOME/lez-target/v041}/riscv-guest/token-methods/token-guest/riscv32im-risc0-zkvm-elf/release}"

MODE=""; RESUME_DIR=""; URL_ARG=""; STATE_ARG=""; STAGES_ARG=""; STAGES_SET=0; ALLOW_SLOW=0
RUN=""; ROOT=""; URL=""; BLOCK1=""; PROBE=""; GAP_P50=""; GAP_MAX=""
STAGES=(); PENDING=(); RETRY=(); STAGE_ENV=()

die() { local code="$1"; shift; echo "testnet: $*" >&2; exit "$code"; }
note() { echo "testnet: $*"; }
under_mnt() { case "$(realpath -m "$1")" in /mnt/*) return 0 ;; *) return 1 ;; esac; }
in_list() { local needle="$1" x; shift; for x in "$@"; do [[ "$x" == "$needle" ]] && return 0; done; return 1; }

program_var() {
  case "$1" in
    token) echo TOKEN_PROGRAM ;; oracle) echo ORACLE_PROGRAM ;; mock_host) echo HOST_PROGRAM ;;
    relay) echo RELAY_PROGRAM ;; engine) echo ENGINE_PROGRAM ;;
  esac
}

# The raw ELF of a guest this script deploys; the token is the Logos token's, built by its own package.
guest_elf() { if [[ "$1" == token ]]; then echo "$TOKEN_GUESTS_DIR/token"; else echo "$GUESTS_DIR/$1"; fi; }

set_mode() { [[ -z "$MODE" ]] || die 2 "$USAGE"; MODE="$1"; }

parse_args() {
  while (( $# )); do
    case "$1" in
      --preflight-only) set_mode preflight ;;
      --send) set_mode send ;;
      --resume) set_mode resume; RESUME_DIR="${2:-}"; [[ -n "$RESUME_DIR" ]] || die 2 "$USAGE"; shift ;;
      --verify) set_mode verify; RESUME_DIR="${2:-}"; [[ -n "$RESUME_DIR" ]] || die 2 "$USAGE"; shift ;;
      --stages) [[ $# -ge 2 ]] || die 2 "$USAGE"; STAGES_ARG="$2"; STAGES_SET=1; shift ;;
      --state-dir) STATE_ARG="${2:-}"; [[ -n "$STATE_ARG" ]] || die 2 "$USAGE"; shift ;;
      --url) URL_ARG="${2:-}"; [[ -n "$URL_ARG" ]] || die 2 "$USAGE"; shift ;;
      --allow-slow-blocks) ALLOW_SLOW=1 ;;
      *) die 2 "$USAGE" ;;
    esac
    shift
  done
  [[ -n "$MODE" ]] || die 2 "$USAGE"
}

# STAGES: the named stages (or all but direct) in the fixed order. An unknown name or an empty list is exit 2.
select_stages() {
  local want="deploy,slice,system,tier2" s given=()
  (( STAGES_SET == 0 )) || want="$STAGES_ARG"
  IFS=, read -r -a given <<< "$want"
  [[ ${#given[@]} -gt 0 ]] || die 2 "--stages names no stage"
  for s in "${given[@]}"; do
    in_list "$s" "${STAGE_ORDER[@]}" || die 2 "unknown stage '$s' (stages: ${STAGE_ORDER[*]})"
  done
  for s in "${STAGE_ORDER[@]}"; do if in_list "$s" "${given[@]}"; then STAGES+=("$s"); fi; done
}

check_environment() {
  [[ -n "${PAYER:-}" ]] || die 2 "PAYER is not set (Public/<account id>, the fee payer the wallet holds)"
  PAYER="Public/${PAYER#Public/}"
  [[ "$PAYER" =~ ^Public/[1-9A-HJ-NP-Za-km-z]+$ ]] || die 2 "PAYER must be Public/<base58 account id>"
  [[ -n "${LEE_WALLET_HOME_DIR:-}" ]] || die 2 "LEE_WALLET_HOME_DIR is not set (the owner's testnet wallet)"
  export LEE_WALLET_HOME_DIR PAYER
  [[ -z "${MIN_NATIVE:-}" ]] || echo "testnet: WARNING: payer minimum from MIN_NATIVE: $MIN_NATIVE" >&2
  MIN_NATIVE="${MIN_NATIVE:-$DEFAULT_MIN_NATIVE}"
  [[ "$MIN_NATIVE" =~ ^[0-9]{1,18}$ ]] || die 2 "MIN_NATIVE must be a whole number below 10^18"
}

env_get() { sed -n "s/^$1=//p" "$RUN/run.env" | tail -n 1; }
programs_count() {
  if [[ -n "$RUN" && -f "$RUN/programs.env" ]]; then grep -c '_PROGRAM=' "$RUN/programs.env" || true; else echo 0; fi
}
has_program() { [[ -n "$RUN" && -f "$RUN/programs.env" ]] && grep -q "^$1=" "$RUN/programs.env"; }

# A state dir is never under /mnt (no Unix permissions there) and never a directory that is not ours.
check_state_root() {
  if under_mnt "$ROOT"; then
    die 2 "the state dir $ROOT is under /mnt (no Unix permissions for the keys); use a WSL-native path"
  fi
  if [[ "$MODE" == resume ]]; then
    [[ -f "$ROOT/$ROOT_MARKER" ]] || die 2 "$ROOT has no $ROOT_MARKER: not a testnet.sh state directory"
  elif [[ -n "$(ls -A "$ROOT" 2> /dev/null)" && ! -f "$ROOT/$ROOT_MARKER" ]]; then
    die 2 "$ROOT exists and is not a testnet.sh state directory; refusing to use it"
  fi
}

setup_new() {
  derive_depth "$DEFAULT_CONFIRM_DEPTH"
  URL="${URL_ARG:-${TESTNET_URL:-$DEFAULT_URL}}"
  BLOCK1="${TESTNET_BLOCK1:-$DEFAULT_BLOCK1}"
  [[ -n "$URL_ARG" || -z "${TESTNET_URL:-}" ]] || echo "testnet: WARNING: node URL from TESTNET_URL: $URL" >&2
  [[ -z "${TESTNET_BLOCK1:-}" ]] || echo "testnet: WARNING: expected block 1 from TESTNET_BLOCK1: $BLOCK1" >&2
  [[ "$URL" =~ ^https?://[^[:space:]]+$ ]] || die 2 "the URL '$URL' is not an http(s) URL"
  [[ "$BLOCK1" =~ ^[0-9a-f]{64}$ ]] || die 2 "the expected block 1 must be 64 lower-case hex characters"
  ROOT="$(realpath -m "${STATE_ARG:-${TESTNET_STATE_DIR:-$HOME/lez-target/testnet-v04}}")"
  check_state_root
}

check_tools() {
  local t missing=()
  # The proofs of the direct stage need the prover itself.
  if in_list direct "${PENDING[@]}" && [[ ! -x "${RISC0_SERVER_PATH:-}" ]]; then
    command -v r0vm > /dev/null 2>&1 || missing+=(r0vm)
  fi
  for t in "$WALLET_BIN" cargo python3 flock realpath stat od awk tee paste; do
    command -v "$t" > /dev/null 2>&1 || missing+=("$t")
  done
  [[ ${#missing[@]} -eq 0 ]] || die 4 "missing tools: ${missing[*]}"
}

check_guests() {
  local g missing=()
  for g in "${GUEST_ORDER[@]}"; do
    [[ -f "$(guest_elf "$g")" && -f "$(guest_elf "$g").bin" ]] || missing+=("$(guest_elf "$g")")
  done
  [[ ${#missing[@]} -eq 0 ]] || die 4 "missing guests: ${missing[*]} (cargo build -p methods, and -p sdk --features session --example slice for the token)"
}

segments_for() { echo $(( ($(stat -c %s "$(guest_elf "$1")") + SEGMENT_DATA_LEN - 1) / SEGMENT_DATA_LEN )); }

# What differs in the wallet config, empty when it carries the URL and the runbook poll values.
wallet_config_problems() {
  python3 -I -c '
import json, sys
path, url, timeout, blocks, retries = sys.argv[1:6]
try:
    with open(path, encoding="utf-8") as f:
        d = json.load(f)
except (OSError, ValueError) as e:
    print("cannot read it: %s" % e); sys.exit(0)
if not isinstance(d, dict):
    print("not a JSON object"); sys.exit(0)
seq = d.get("sequencer")
addr = seq.get("sequencer_addr") if isinstance(seq, dict) else d.get("sequencer_addr")
bad = []
if not isinstance(addr, str) or addr.rstrip("/") != url.rstrip("/"):
    bad.append("sequencer_addr is %r" % (addr,))
for key, want in (("seq_poll_timeout", timeout), ("seq_tx_poll_max_blocks", int(blocks)), ("seq_poll_max_retries", int(retries))):
    got = d.get(key)
    if got != want or isinstance(got, bool):
        bad.append("%s is %r" % (key, got))
print("; ".join(bad))
' "$1" "$URL" "$WALLET_POLL_TIMEOUT" "$WALLET_POLL_MAX_BLOCKS" "$WALLET_POLL_MAX_RETRIES"
}

# The wallet must already exist and carry the runbook settings; nothing in it is written here.
check_wallet_settings() {
  local cfg="$LEE_WALLET_HOME_DIR/wallet_config.json" bad
  if [[ ! -f "$cfg" || ! -f "$LEE_WALLET_HOME_DIR/storage.json" ]]; then
    die 4 "$LEE_WALLET_HOME_DIR holds no wallet_config.json and storage.json: this script never creates a wallet (it would print a recovery phrase); use the owner's existing wallet"
  fi
  bad="$(wallet_config_problems "$cfg")"
  [[ -n "$bad" ]] || return 0
  echo "testnet: $cfg does not carry the runbook settings ($bad). Set these keys (other keys unchanged), then run again:" >&2
  printf '{\n    "sequencer": {\n        "sequencer_addr": "%s"\n    },\n    "seq_poll_timeout": "%s",\n    "seq_tx_poll_max_blocks": %s,\n    "seq_poll_max_retries": %s\n}\n' \
    "$URL" "$WALLET_POLL_TIMEOUT" "$WALLET_POLL_MAX_BLOCKS" "$WALLET_POLL_MAX_RETRIES" >&2
  exit 2
}

# The probe's stdout in PROBE; its stderr (the reasons for an `unknown`) is shown only on failure.
read_probe() {
  local errf line ids=""
  # The probe does not need the wallet password.
  local e=(env -u LEE_WALLET_PASSWORD "SEQUENCER_URL=$URL")
  [[ "$MODE" != verify ]] || e+=("PRINT_LOCAL_IMAGE_IDS=1")
  if [[ -n "$RUN" && -f "$RUN/programs.env" ]]; then
    ids="$({ sed -n 's/^[A-Z_]*_PROGRAM=//p' "$RUN/programs.env"; sed -n 's/^PENDING_[A-Z_]*=//p' "$RUN/pending.env" 2> /dev/null; } | paste -sd, -)"
  fi
  [[ -z "$ids" ]] || e+=("PROGRAMS=$ids")
  errf="$(mktemp)"
  if ! PROBE="$(cd "$V04" && "${e[@]}" cargo run -q --locked -p sdk --features session --example probe 2> "$errf")"; then
    while IFS= read -r line; do echo "probe: $line" >&2; done < "$errf"
    rm -f "$errf"
    die 7 "the probe could not read $URL"
  fi
  rm -f "$errf"
}

probe_value() { awk -v k="$1" '$1 == k { print $2; exit }' <<< "$PROBE"; }
gap_value() {
  awk -v k="$1" '$1 == "gaps" { for (i = 2; i <= NF; i++) if (index($i, k "=") == 1) { print substr($i, length(k) + 2); exit } }' <<< "$PROBE"
}

# A fact the preflight needs: an `unknown` (or a missing line) is exit 7. Prints the value.
require_fact() {
  local name="$1" value
  value="$(probe_value "$name")"
  if [[ -z "$value" || "$value" == unknown ]]; then
    die 7 "the probe did not establish $name (it printed '${value:-nothing}'); not sending anything"
  fi
  echo "$value"
}

check_chain() {
  local found
  found="$(require_fact block1)" || exit $?
  if [[ "$found" != "$BLOCK1" ]]; then
    # A resume that finds another chain is refused as a risk of sending twice (10), a new run as 8.
    die "$([[ "$MODE" == resume ]] && echo 10 || echo 8)" "block 1 of $URL is $found, expected $BLOCK1 (a reset or another chain)"
  fi
  note "chain: block 1 $found (expected), head $(probe_value head)"
}

check_gaps() {
  require_fact gaps > /dev/null || exit $?
  GAP_P50="$(gap_value p50)"; GAP_MAX="$(gap_value max)"
  [[ "$GAP_P50" =~ ^[0-9]+$ && "$GAP_MAX" =~ ^[0-9]+$ ]] || die 7 "the probe's gaps line has no p50 and max"
  note "blocks: median gap $GAP_P50 ms, largest $GAP_MAX ms"
  if (( GAP_MAX > MAX_GAP_OK_MS && ALLOW_SLOW == 0 )); then
    die 9 "the largest block gap is $GAP_MAX ms, above $MAX_GAP_OK_MS ms; pass --allow-slow-blocks to accept slow blocks"
  fi
}

# A program the run recorded must still be on the node; its absence means another chain state.
check_recorded_programs() {
  local id state
  while IFS= read -r id; do
    state="$(program_state "$id")"
    case "$state" in
      missing) die 10 "programs.env records $id but the node holds no program there; check the chain before resuming" ;;
      ""|unknown) die 7 "the probe did not establish whether program $id (recorded in programs.env) is on the node" ;;
    esac
  done < <(sed -n 's/^[A-Z_]*_PROGRAM=//p' "$RUN/programs.env")
}

# What the probe read for a program id: an image hex, missing, unknown, or empty if it printed no line.
program_state() { awk -v id="$1" '$1 == "program" && $2 == id { print $4; exit }' <<< "$PROBE"; }

clear_pending() { sed -i "/^PENDING_$1=/d" "$RUN/pending.env"; }

# A deploy that was sent and not recorded (pending.env), settled by what the node holds (R4-4).
resolve_pending() {
  local lines=() line var id state
  [[ -s "$RUN/pending.env" ]] || return 0
  mapfile -t lines < "$RUN/pending.env"
  for line in "${lines[@]}"; do
    var="${line%%=*}"; var="${var#PENDING_}"; id="${line#*=}"
    state="$(program_state "$id")"
    case "$state" in
      ""|unknown) die 10 "the probe did not establish whether the deploy of $var ($id) landed; check the chain before resuming" ;;
      missing)
        if (( STAGES_SET == 1 )) && in_list deploy "${PENDING[@]}"; then
          note "deploy of $var ($id) not on the node; --stages names deploy, so it is sent again"
        else
          die 10 "the deploy of $var ($id) was sent and the node holds no program there yet: the transaction may still be in flight. Wait some blocks and resume again, or pass --stages including deploy to send it again"
        fi ;;
      *) printf '%s=%s\n' "$var" "$id" >> "$RUN/programs.env"; note "deploy of $var ($id) landed; recorded" ;;
    esac
    clear_pending "$var"
  done
}

# The payer's native balance from `wallet account get` ("Balance N, nonce M").
payer_balance() {
  local out bal
  out="$("$WALLET_BIN" account get --account-id "$PAYER" < /dev/null 2>&1)" || return 1
  bal="$(sed -n 's/^Balance \([0-9][0-9]*\),.*/\1/p' <<< "$out" | head -n 1)"
  [[ -n "$bal" ]] || return 1
  echo "$bal"
}

check_payer() {
  local bal
  bal="$(payer_balance)" || die 7 "could not read the balance of $PAYER with the wallet"
  if (( 10#$bal < 10#$MIN_NATIVE )); then
    [[ "$MODE" != resume ]] || echo "testnet: this run's earlier stages have already spent fees; lower MIN_NATIVE to what the remaining stages need" >&2
    die 5 "$PAYER holds $bal, below MIN_NATIVE $MIN_NATIVE"
  fi
  note "payer: $PAYER holds $bal (needs $MIN_NATIVE)"
}

preflight() {
  check_tools; check_guests; check_wallet_settings
  read_probe
  check_chain; check_gaps
  require_fact base_fee > /dev/null || exit $?
  if [[ "$MODE" == resume ]]; then check_recorded_programs; resolve_pending; fi
  check_payer
}

# CONFIRM_DEPTH from the environment; unset, the value given (the run's, or the default). Either
# is checked: a run.env edited by hand is refused here, before the stage is built.
derive_depth() {
  local fallback="$1" from="run.env"
  if [[ -n "${CONFIRM_DEPTH+set}" ]]; then
    from="CONFIRM_DEPTH"
    echo "testnet: confirmation depth from CONFIRM_DEPTH: $CONFIRM_DEPTH" >&2
  else
    CONFIRM_DEPTH="$fallback"
  fi
  [[ "$CONFIRM_DEPTH" =~ $WHOLE_NUMBER ]] && (( CONFIRM_DEPTH <= CONFIRM_DEPTH_MAX )) \
    || die 2 "CONFIRM_DEPTH must be a whole number from 0 to $CONFIRM_DEPTH_MAX (got '$CONFIRM_DEPTH' from $from)"
}

# SLACK_MS and the tier2 timing, from the probe (R15-4, R4-1); an environment value wins per variable.
derive_timing() {
  local k pair name base value measured
  if [[ -n "${SLACK_MS:-}" ]]; then
    [[ "$SLACK_MS" =~ ^[0-9]{4,6}$ ]] && (( 10#$SLACK_MS >= SLACK_MIN_MS && 10#$SLACK_MS <= SLACK_CAP_MS )) \
      || die 2 "SLACK_MS must be a whole number from $SLACK_MIN_MS to $SLACK_CAP_MS (got '$SLACK_MS')"
    SLACK_MS=$(( 10#$SLACK_MS ))
    echo "testnet: WARNING: clock slack from SLACK_MS: $SLACK_MS" >&2
    measured=$(( GAP_MAX + SLACK_EXTRA_MS ))
    (( measured <= SLACK_CAP_MS )) || measured=$SLACK_CAP_MS
    (( SLACK_MS >= measured )) \
      || echo "testnet: WARNING: SLACK_MS $SLACK_MS is below $measured (the largest block gap $GAP_MAX + $SLACK_EXTRA_MS, capped at $SLACK_CAP_MS): a claim included after such a gap is refused and its fee is spent" >&2
  else
    SLACK_MS=$(( GAP_MAX + SLACK_EXTRA_MS ))
    (( SLACK_MS <= SLACK_CAP_MS )) || SLACK_MS=$SLACK_CAP_MS
  fi
  k=$(( (GAP_P50 + BASE_GAP_MS - 1) / BASE_GAP_MS ))
  (( k >= 1 )) || k=1
  for pair in TIER2_MAX_AGE_MS:180000 TIER2_SPACING_MS:40000 TIER2_GRACE_MS:30000 TIER2_GRACE_MIN_GAP_MS:30000 \
      TIER2_TWAP_WINDOW_MS:300000 TIER2_STALE_BID_MAX_AGE_MS:600000 TIER2_WAIT_LIMIT_S:900; do
    name="${pair%%:*}"; base="${pair##*:}"
    value="${!name-$(( base * k ))}"
    if [[ "$name" == TIER2_WAIT_LIMIT_S && -z "${TIER2_WAIT_LIMIT_S+x}" ]] && (( value > WAIT_LIMIT_CAP_S )); then
      value=$WAIT_LIMIT_CAP_S
    fi
    [[ "$value" =~ $WHOLE_NUMBER ]] || die 2 "$name must be a whole number of at most 12 digits, no leading zero (got '$value')"
    printf -v "$name" '%s' "$value"
  done
  ! in_list tier2 "${STAGES[@]}" || check_tier2_timing
}

# The tier2 example's own checks (Timing::check in v04/sdk/examples/tier2/timing.rs, which repeats the
# engine's RiskArgs rules), so a bad set is refused before anything is sent.
check_tier2_timing() {
  local needed=$(( TIER2_SPACING_MS * TIER2_WAIT_SPACINGS + TIER2_MAX_AGE_MS + TIER2_GRACE_MS ))
  local reach=$(( TIER2_MAX_AGE_MS + TIER2_SPACING_MS * (TIER2_MIN_OBS - 2) ))
  (( TIER2_TWAP_WINDOW_MS >= TIER2_WINDOW_MIN_MS && TIER2_TWAP_WINDOW_MS <= TIER2_WINDOW_MAX_MS )) \
    || die 2 "TIER2_TWAP_WINDOW_MS=$TIER2_TWAP_WINDOW_MS must be from $TIER2_WINDOW_MIN_MS to $TIER2_WINDOW_MAX_MS"
  (( TIER2_SPACING_MS >= TIER2_SPACING_MIN_MS )) \
    || die 2 "TIER2_SPACING_MS=$TIER2_SPACING_MS must be at least $TIER2_SPACING_MIN_MS"
  (( TIER2_STALE_BID_MAX_AGE_MS <= TIER2_STALE_BID_LIMIT_MS )) \
    || die 2 "TIER2_STALE_BID_MAX_AGE_MS=$TIER2_STALE_BID_MAX_AGE_MS must be at most $TIER2_STALE_BID_LIMIT_MS"
  (( TIER2_GRACE_MS <= TIER2_GRACE_MAX_MS )) \
    || die 2 "TIER2_GRACE_MS=$TIER2_GRACE_MS must be at most $TIER2_GRACE_MAX_MS"
  (( TIER2_GRACE_MIN_GAP_MS <= TIER2_GRACE_MAX_MS )) \
    || die 2 "TIER2_GRACE_MIN_GAP_MS=$TIER2_GRACE_MIN_GAP_MS must be at most $TIER2_GRACE_MAX_MS"
  (( TIER2_GRACE_MS == 0 || TIER2_GRACE_MIN_GAP_MS > 0 )) \
    || die 2 "TIER2_GRACE_MIN_GAP_MS=0 with TIER2_GRACE_MS=$TIER2_GRACE_MS: a grace needs a minimum gap above 0"
  (( TIER2_TWAP_WINDOW_MS <= TIER2_SPACING_MS * TIER2_WINDOW_SPACINGS )) \
    || die 2 "TIER2_SPACING_MS=$TIER2_SPACING_MS: the $TIER2_TWAP_WINDOW_MS ms window (TIER2_TWAP_WINDOW_MS) must be at most $TIER2_WINDOW_SPACINGS spacings"
  (( TIER2_TWAP_WINDOW_MS >= TIER2_SPACING_MS * TIER2_MIN_OBS )) \
    || die 2 "TIER2_TWAP_WINDOW_MS=$TIER2_TWAP_WINDOW_MS must be at least $TIER2_MIN_OBS spacings (TIER2_SPACING_MS=$TIER2_SPACING_MS)"
  (( TIER2_MAX_AGE_MS > TIER2_SPACING_MS )) \
    || die 2 "TIER2_MAX_AGE_MS=$TIER2_MAX_AGE_MS must be greater than TIER2_SPACING_MS=$TIER2_SPACING_MS"
  (( TIER2_TWAP_WINDOW_MS > reach )) \
    || die 2 "TIER2_TWAP_WINDOW_MS=$TIER2_TWAP_WINDOW_MS must exceed TIER2_MAX_AGE_MS + one spacing = $reach ms"
  (( TIER2_STALE_BID_MAX_AGE_MS > TIER2_MAX_AGE_MS )) \
    || die 2 "TIER2_STALE_BID_MAX_AGE_MS=$TIER2_STALE_BID_MAX_AGE_MS must be greater than TIER2_MAX_AGE_MS=$TIER2_MAX_AGE_MS"
  (( TIER2_WAIT_LIMIT_S * 1000 > needed )) \
    || die 2 "TIER2_WAIT_LIMIT_S=$TIER2_WAIT_LIMIT_S s must exceed TIER2_MAX_AGE_MS + TIER2_GRACE_MS + $TIER2_WAIT_SPACINGS * TIER2_SPACING_MS = $needed ms (a chain with blocks this slow cannot run tier2 within the 3600 s cap; run --stages deploy,slice,system)"
}

# On a resume the timing is the run's (run.env); check it when tier2 is still to run, since a run
# started without tier2 recorded its values unchecked.
check_resumed_timing() {
  local key value
  in_list tier2 "${PENDING[@]}" || return 0
  for key in TIER2_MAX_AGE_MS TIER2_SPACING_MS TIER2_GRACE_MS TIER2_GRACE_MIN_GAP_MS TIER2_TWAP_WINDOW_MS \
      TIER2_STALE_BID_MAX_AGE_MS TIER2_WAIT_LIMIT_S; do
    value="$(env_get "$key")"
    [[ "$value" =~ $WHOLE_NUMBER ]] || die 2 "the run's run.env has no usable $key: tier2 cannot run in this run directory; start a new --send for it"
    printf -v "$key" '%s' "$value"
  done
  check_tier2_timing
}

# One process per state dir: two runs would share the payer and clash on nonces.
lock_root() {
  exec 8> "$ROOT/.lock"
  flock -n 8 || die 10 "state dir $ROOT is in use by another testnet.sh run; wait until it has exited"
}

# One process per run directory: the flock dies with its holder, so a crashed run leaves no stale lock.
lock_run() {
  exec 9> "$RUN/.lock"
  flock -n 9 || die 10 "run directory $RUN is in use by another testnet.sh (or a process it started); wait until it has exited"
}

init_run() {
  local ts
  mkdir -p "$ROOT"; chmod 700 "$ROOT"; touch "$ROOT/$ROOT_MARKER"
  lock_root
  ts="$(date -u +%Y%m%dT%H%M%SZ)"
  RUN="$ROOT/run-$ts"
  [[ ! -e "$RUN" ]] || die 2 "$RUN already exists"
  mkdir "$RUN"; chmod 700 "$RUN"; touch "$RUN/$RUN_MARKER" "$RUN/programs.env" "$RUN/pending.env"
  lock_run
  # 32 random bytes as 64 hex characters: the session secret, written once, to a 600 file only.
  ( umask 077; head -c 32 /dev/urandom | od -An -v -tx1 | tr -d ' \n'; echo ) > "$RUN/session.secret"
  chmod 600 "$RUN/session.secret"
  grep -Eq '^[0-9a-f]{64}$' "$RUN/session.secret" || die 1 "could not create the session secret"
  printf 'stage\tpoint\tnative_balance\tutc\n' > "$RUN/balances.tsv"
  printf '%s=%s\n' URL "$URL" BLOCK1 "$BLOCK1" RUN_TAG "tn$ts" PAYER "$PAYER" \
    SLACK_MS "$SLACK_MS" CLOCK_GRANULARITY_MS "$CLOCK_GRANULARITY_MS" INCLUSION_TIMEOUT_S "$INCLUSION_TIMEOUT_S" \
    CONFIRM_DEPTH "$CONFIRM_DEPTH" \
    TIER2_MAX_AGE_MS "$TIER2_MAX_AGE_MS" TIER2_SPACING_MS "$TIER2_SPACING_MS" TIER2_GRACE_MS "$TIER2_GRACE_MS" \
    TIER2_GRACE_MIN_GAP_MS "$TIER2_GRACE_MIN_GAP_MS" TIER2_TWAP_WINDOW_MS "$TIER2_TWAP_WINDOW_MS" \
    TIER2_STALE_BID_MAX_AGE_MS "$TIER2_STALE_BID_MAX_AGE_MS" TIER2_WAIT_LIMIT_S "$TIER2_WAIT_LIMIT_S" \
    PROBE_P50_MS "$GAP_P50" PROBE_MAX_MS "$GAP_MAX" > "$RUN/run.env"
  note "run directory $RUN"
}

open_resume() {
  RUN="$(realpath -m "$RESUME_DIR")"
  if [[ ! -f "$RUN/$RUN_MARKER" || ! -f "$RUN/run.env" || ! -f "$RUN/programs.env" || ! -f "$RUN/session.secret" ]]; then
    RUN=""
    die 2 "$RESUME_DIR is not a testnet.sh run directory (no $RUN_MARKER, run.env, programs.env or session.secret)"
  fi
  ROOT="$(dirname "$RUN")"
  check_state_root
  lock_root
  lock_run
  URL="$(env_get URL)"; BLOCK1="$(env_get BLOCK1)"
  [[ -z "$URL_ARG" || "$URL_ARG" == "$URL" ]] || die 10 "--url $URL_ARG differs from the run's node $URL; refusing to resume against another node"
  [[ -z "${TESTNET_URL:-}" || "$TESTNET_URL" == "$URL" ]] || die 10 "TESTNET_URL $TESTNET_URL differs from the run's node $URL; refusing to resume against another node"
  [[ -z "${TESTNET_BLOCK1:-}" || "$TESTNET_BLOCK1" == "$BLOCK1" ]] || die 10 "TESTNET_BLOCK1 differs from the run's block 1 $BLOCK1; another chain"
  [[ "$(env_get PAYER)" == "$PAYER" ]] || die 2 "PAYER differs from the run's payer $(env_get PAYER)"
  SLACK_MS="$(env_get SLACK_MS)"
  # The depth is this side's patience, not a chain setting: the environment may change it on a
  # resume, and a run directory from before the setting gets the default. Either is recorded.
  local recorded; recorded="$(env_get CONFIRM_DEPTH)"
  derive_depth "${recorded:-$DEFAULT_CONFIRM_DEPTH}"
  [[ "$CONFIRM_DEPTH" == "$recorded" ]] || printf 'CONFIRM_DEPTH=%s\n' "$CONFIRM_DEPTH" >> "$RUN/run.env"
}

# PENDING: the stages still to run. RETRY: those to re-run under a new tag (resume with --stages only).
plan_stages() {
  local s
  for s in "${STAGES[@]}"; do
    if [[ -n "$RUN" && -f "$RUN/done.$s" ]]; then
      (( STAGES_SET == 0 )) || die 10 "stage $s is already done in $RUN"
      continue
    fi
    if [[ "$MODE" == resume && "$s" != deploy && -f "$RUN/$s.log" ]]; then
      (( STAGES_SET == 1 )) || die 10 "stage $s has a log but no done marker: it may have landed. Check the chain (the log shows what was sent), then run --resume $RUN --stages $s to re-run it under a new tag"
      RETRY+=("$s")
    fi
    PENDING+=("$s")
  done
  (( $(programs_count) >= ${#GUEST_ORDER[@]} )) && return 0
  for s in "${PENDING[@]}"; do
    [[ "$s" == deploy ]] && return 0
  done
  for s in "${PENDING[@]}"; do
    die 2 "stage $s needs the five programs in programs.env (deploy has not finished in this run)"
  done
}

stage_tag() { local t; t="$(env_get "RUN_TAG_${1^^}")"; echo "${t:-$(env_get RUN_TAG)}"; }

apply_retry_tags() {
  local s cur next
  for s in "${RETRY[@]}"; do
    cur="$(stage_tag "$s")"
    if [[ "$cur" =~ ^(.*)-r([0-9]+)$ ]]; then next="${BASH_REMATCH[1]}-r$(( BASH_REMATCH[2] + 1 ))"; else next="$cur-r2"; fi
    printf 'RUN_TAG_%s=%s\n' "${s^^}" "$next" >> "$RUN/run.env"
    note "stage $s re-runs under tag $next"
  done
}

record_balance() {
  local bal
  bal="$(payer_balance)" || bal=unread
  printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$bal" "$(date -u +%Y-%m-%dT%H:%M:%SZ)" >> "$RUN/balances.tsv"
}

# Runs the wallet with its output appended to deploy.log (and echoed for the caller to parse).
wallet_logged() {
  local out rc=0
  out="$("$WALLET_BIN" "$@" < /dev/null 2>&1)" || rc=$?
  printf '== wallet %s\n%s\n' "${*:1:3}" "$out" >> "$RUN/deploy.log"
  printf '%s\n' "$out"
  return "$rc"
}

new_public() {
  local out
  out="$(wallet_logged account new public)" || return 1
  grep -oE 'Public/[1-9A-HJ-NP-Za-km-z]+' <<< "$out" | head -n 1
}

# deploy_one <guest>: header and segment accounts, then the loader deploy; prints the program id.
deploy_one() {
  local g="$1" n header seg segs=() i
  n="$(segments_for "$g")"
  header="$(new_public)" && [[ -n "$header" ]] || return 1
  for (( i = 0; i < n; i++ )); do
    seg="$(new_public)" && [[ -n "$seg" ]] || return 1
    segs+=("$seg")
  done
  note "deploy $g: $(stat -c %s "$(guest_elf "$g").bin") bytes, $n segment(s), program $header" >&2
  # Recorded before the send: if the wallet times out or the run dies, --resume asks the node.
  printf 'PENDING_%s=%s\n' "$(program_var "$g")" "${header#Public/}" >> "$RUN/pending.env"
  wallet_logged program-loader deploy --elf "$(guest_elf "$g").bin" --header "$header" --segments "${segs[@]}" \
    --payer "$PAYER" > /dev/null || return 1
  echo "${header#Public/}"
}

# Each landed deploy is recorded at once; a resume skips the recorded ones.
deploy_all() {
  local g var id
  for g in "${GUEST_ORDER[@]}"; do
    var="$(program_var "$g")"
    if has_program "$var"; then note "deploy $g: recorded, skipped"; continue; fi
    id="$(deploy_one "$g")" || { echo "testnet: deploying $g failed (see $RUN/deploy.log)" >&2; return 1; }
    printf '%s=%s\n' "$var" "$id" >> "$RUN/programs.env"
    clear_pending "$var"
  done
}

# STAGE_ENV for <stage>: everything the example reads. The secret itself is never put in the
# environment, only the path of its file.
build_stage_env() {
  local s="$1" key
  STAGE_ENV=("SEQUENCER_URL=$URL" "PAYER=$PAYER" "RUN_TAG=$(stage_tag "$s")" "SESSION_SECRET_FILE=$RUN/session.secret"
    "INCLUSION_TIMEOUT_S=$(env_get INCLUSION_TIMEOUT_S)" "CONFIRM_DEPTH=$(env_get CONFIRM_DEPTH)" "TIMED_RESENDS=$TIMED_RESENDS" "SLACK_MS=$(env_get SLACK_MS)"
    "CLOCK_GRANULARITY_MS=$(env_get CLOCK_GRANULARITY_MS)" "RISC0_DEV_MODE=1" "LEE_WALLET_HOME_DIR=$LEE_WALLET_HOME_DIR")
  mapfile -t -O "${#STAGE_ENV[@]}" STAGE_ENV < "$RUN/programs.env"
  if [[ "$s" == direct ]]; then
    STAGE_ENV+=("RISC0_DEV_MODE=0" "DIRECT_LEAD_S=${DIRECT_LEAD_S:-$DEFAULT_DIRECT_LEAD_S}" "DIRECT_SECOND_BID=${DIRECT_SECOND_BID:-1}")
  fi
  [[ "$s" == tier2 ]] || return 0
  for key in TIER2_MAX_AGE_MS TIER2_SPACING_MS TIER2_GRACE_MS TIER2_GRACE_MIN_GAP_MS TIER2_TWAP_WINDOW_MS \
      TIER2_STALE_BID_MAX_AGE_MS TIER2_WAIT_LIMIT_S; do
    STAGE_ENV+=("$key=$(env_get "$key")")
  done
}

# The completion lines e2e.sh requires of each example.
check_completion() {
  local s="$1" log="$2" pat
  grep -q "^$s complete\$" "$log" || { echo "testnet: no '$s complete' in $log" >&2; return 1; }
  case "$s" in
    system) grep -q '^scan ok: ' "$log" || { echo "testnet: no 'scan ok:' in $log" >&2; return 1; } ;;
    direct)
      for pat in 'public ok: ' 'direct ok: bid '; do
        grep -q "^$pat" "$log" || { echo "testnet: no '$pat' in $log" >&2; return 1; }
      done ;;
    tier2)
      for pat in 'health_cap ok: ' 'chunks ok: ' 'delay ok: '; do
        grep -q "^$pat" "$log" || { echo "testnet: no '$pat' in $log" >&2; return 1; }
      done ;;
  esac
}

run_example() {
  local s="$1" log="$RUN/$1.log"
  build_stage_env "$s"
  # `if !` keeps `set -e` from aborting here; pipefail makes a failed example fail the pipeline.
  if ! ( cd "$V04" && env "${STAGE_ENV[@]}" cargo run -q --locked -p sdk --features session --example "$s" ) 2>&1 | tee "$log"; then
    echo "testnet: the $s example failed (log $log)" >&2
    return 1
  fi
  check_completion "$s" "$log"
}

# A log or summary that holds the session secret is a defect: name the files, never print the secret.
guard_secret() {
  local hits
  hits="$(grep -rlF -f "$RUN/session.secret" --exclude=session.secret "$RUN" 2> /dev/null || true)"
  [[ -z "$hits" ]] || die 1 "the session secret appears in: $hits (delete or redact those files before sharing anything)"
}

run_stage() {
  local s="$1" rc=0
  note "stage $s"
  record_balance "$s" before
  if [[ "$s" == deploy ]]; then deploy_all || rc=$?; else run_example "$s" || rc=$?; fi
  record_balance "$s" after
  guard_secret
  (( rc == 0 )) || return 1
  : > "$RUN/done.$s"
}

build_examples() {
  note "building the examples (build.log)"
  ( cd "$V04" && env -u LEE_WALLET_PASSWORD cargo build -q --locked -p sdk --features session --example slice --example system --example tier2 --example direct ) \
    > "$RUN/build.log" 2>&1 || die 1 "building the examples failed (see $RUN/build.log)"
}

# Per-stage figures from the per-transaction lines the examples print ("... tx H block N ... fee F").
stage_stats() {
  [[ -f "$1" ]] || { echo "- - - -"; return 0; }
  awk '/ tx [0-9A-Za-z]+ block +[0-9]+ / {
         for (i = 1; i <= NF; i++) { if ($i == "block") b = $(i + 1); if ($i == "fee") f = $(i + 1) }
         n++; fee += f; if (first == "" || b + 0 < first + 0) first = b; if (b + 0 > last + 0) last = b }
       END { if (n == 0) print "- - 0 0"; else printf "%s %s %d %.0f\n", first, last, n, fee }' "$1"
}

summary_programs() {
  local g var id bytes segs
  printf '\n## Programs\n\n| Name | Program id | ELF bytes | Segments |\n|---|---|---|---|\n'
  for g in "${GUEST_ORDER[@]}"; do
    var="$(program_var "$g")"
    id="$(sed -n "s/^$var=//p" "$RUN/programs.env" | tail -n 1)"
    bytes="?"; segs="?"
    if [[ -f "$(guest_elf "$g")" ]]; then bytes="$(stat -c %s "$(guest_elf "$g")")"; segs="$(segments_for "$g")"; fi
    printf '| %s | %s | %s | %s |\n' "$g" "${id:-not deployed}" "$bytes" "$segs"
  done
}

summary_stages() {
  local s state first last txs fee
  printf '\n## Stages\n\n| Stage | Tag | State | First block | Last block | Transactions | Fees charged |\n|---|---|---|---|---|---|---|\n'
  for s in "${STAGE_ORDER[@]}"; do
    state="not run"
    [[ -f "$RUN/$s.log" ]] && state="failed or running"
    [[ "$s" == deploy && -f "$RUN/deploy.log" ]] && state="failed or running"
    [[ -f "$RUN/done.$s" ]] && state=done
    read -r first last txs fee <<< "$(stage_stats "$RUN/$s.log")"
    printf '| %s | %s | %s | %s | %s | %s | %s |\n' "$s" "$(stage_tag "$s")" "$state" "$first" "$last" "$txs" "$fee"
  done
}

# Built from run.env, programs.env, the stage logs, balances.tsv and the guests' sizes only.
write_summary() {
  [[ -n "$RUN" && -f "$RUN/run.env" ]] || return 0
  {
    printf '# testnet.sh run %s\n\n```\n' "$(basename "$RUN")"
    cat "$RUN/run.env"
    printf '```\n'
    summary_programs
    summary_stages
    printf '\n## Payer balance (native)\n\n```\n'
    cat "$RUN/balances.tsv"
    printf '```\n'
  } > "$RUN/summary.md.tmp" 2> /dev/null && mv "$RUN/summary.md.tmp" "$RUN/summary.md"
}

finish() { local rc=$?; set +e; write_summary; exit "$rc"; }

# The local guest's image id for <name> from the probe's `local` lines.
local_image() { awk -v n="$1" '$1 == "local" && $2 == n { print $4; exit }' <<< "$PROBE"; }

# --verify RUN_DIR: a run directory, read only; no lock, no wallet, nothing sent.
open_verify() {
  local want
  for want in cargo awk realpath; do command -v "$want" > /dev/null 2>&1 || die 4 "missing tool: $want"; done
  RUN="$(realpath -m "$RESUME_DIR")"
  if [[ ! -f "$RUN/$RUN_MARKER" || ! -f "$RUN/run.env" || ! -f "$RUN/programs.env" ]]; then
    RUN=""
    die 2 "$RESUME_DIR is not a testnet.sh run directory (no $RUN_MARKER, run.env or programs.env)"
  fi
  URL="$(env_get URL)"; BLOCK1="$(env_get BLOCK1)"
  [[ -z "$URL_ARG" || "$URL_ARG" == "$URL" ]] || die 2 "--url $URL_ARG differs from the run's node $URL"
}

# One line per guest; returns 0 only when the node's image id for the recorded program equals the local one.
verify_guest() {
  local g="$1" id on loc
  id="$(sed -n "s/^$(program_var "$g")=//p" "$RUN/programs.env" | tail -n 1)"
  loc="$(local_image "$g")"
  [[ -n "$loc" ]] || die 7 "the probe printed no local image id for $g"
  if [[ -z "$id" ]]; then note "NOT RECORDED $g: programs.env has no program for it"; return 1; fi
  on="$(program_state "$id")"
  case "$on" in
    missing) note "MISSING $g ($id): the node holds no program there"; return 1 ;;
    ""|unknown) note "UNREADABLE $g ($id): the probe did not read its image id"; return 1 ;;
  esac
  if [[ "$on" == "$loc" ]]; then note "match $g ($id) image $on"; return 0; fi
  note "MISMATCH $g ($id): node $on, local $loc"
  return 1
}

verify_run() {
  local g ok=0
  open_verify
  read_probe
  check_chain
  for g in "${GUEST_ORDER[@]}"; do
    if verify_guest "$g"; then ok=$(( ok + 1 )); fi
  done
  (( ok == ${#GUEST_ORDER[@]} )) || die 11 "verify FAILED: $ok of ${#GUEST_ORDER[@]} programs match the local guests"
  note "verify ok: $ok programs match the local guests (read-only; nothing was sent)"
}

main() {
  local s
  parse_args "$@"
  if [[ "$MODE" == verify ]]; then
    (( STAGES_SET == 0 && ALLOW_SLOW == 0 )) || die 2 "--verify takes no --stages or --allow-slow-blocks"
    verify_run
    exit 0
  fi
  select_stages
  check_environment
  if [[ "$MODE" == resume ]]; then open_resume; else setup_new; fi
  plan_stages
  # Before the preflight, which on a resume may settle pending deploys in the run directory.
  [[ "$MODE" != resume ]] || check_resumed_timing
  preflight
  if [[ "$MODE" != resume ]]; then
    derive_timing
    note "CONFIRM_DEPTH=$CONFIRM_DEPTH"
    note "SLACK_MS=$SLACK_MS TIER2_SPACING_MS=$TIER2_SPACING_MS TIER2_MAX_AGE_MS=$TIER2_MAX_AGE_MS TIER2_WAIT_LIMIT_S=$TIER2_WAIT_LIMIT_S"
  fi
  if [[ "$MODE" == preflight ]]; then note "preflight ok (read-only; nothing was sent)"; exit 0; fi
  [[ "$MODE" == resume ]] || init_run
  trap finish EXIT
  apply_retry_tags
  (( ${#PENDING[@]} > 0 )) || { note "nothing to do: every selected stage is done"; exit 0; }
  [[ "${PENDING[*]}" == deploy ]] || build_examples
  for s in "${PENDING[@]}"; do run_stage "$s" || exit 1; done
  note "complete: ${PENDING[*]} (summary $RUN/summary.md)"
}

main "$@"
