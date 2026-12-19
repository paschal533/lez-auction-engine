#!/usr/bin/env bash
# Finishes the auction a slice stage of a testnet.sh run left open (examples/finish.rs): a bid for
# the rest of it, then the leftover claim. Nothing is deployed, funded or published.
#
# usage: finish-auction.sh RUN_DIR SLICE_TAG [--send]
#
#   RUN_DIR    a testnet.sh run directory (run.env, programs.env, session.secret)
#   SLICE_TAG  the RUN_TAG the slice stage ran under (run.env's RUN_TAG, or a RUN_TAG_SLICE retry
#              tag): it names the accounts, so the wrong tag finds no auction
#   --send     send. Without it, a dry run: each step is simulated at the head, nothing is sent.
#
# Environment: LEE_WALLET_HOME_DIR and LEE_WALLET_PASSWORD (the wallet that holds the payer's key);
# with --send, PAYER_FLOOR (the balance the payer must keep: a send whose fee ceiling could take it
# below is refused before it is sent). Optional: CONFIRM_DEPTH (default 16), TIMED_RESENDS (default
# 0 here: a resend is a second fee, so it is asked for, not assumed).
# The output is appended to RUN_DIR/finish.log. Exit: 0 done, 1 the example failed, 2 usage.
set -euo pipefail

V04="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
USAGE="usage: finish-auction.sh RUN_DIR SLICE_TAG [--send]"
die() { local code="$1"; shift; echo "finish-auction: $*" >&2; exit "$code"; }

[[ $# -eq 2 || ( $# -eq 3 && "$3" == --send ) ]] || die 2 "$USAGE"
RUN="$1"; TAG="$2"; SEND=0; [[ $# -eq 3 ]] && SEND=1
for f in run.env programs.env session.secret; do
  [[ -f "$RUN/$f" ]] || die 2 "$RUN is not a testnet.sh run directory (no $f)"
done
[[ "$TAG" =~ ^[A-Za-z0-9._-]+$ ]] || die 2 "SLICE_TAG must be letters, digits, '.', '_' or '-'"
[[ -n "${LEE_WALLET_HOME_DIR:-}" ]] || die 2 "LEE_WALLET_HOME_DIR is not set"
[[ -n "${LEE_WALLET_PASSWORD+set}" ]] || die 2 "LEE_WALLET_PASSWORD is not set"
env_get() { sed -n "s/^$1=//p" "$RUN/run.env" | tail -n 1; }
grep -qxF "$TAG" <(sed -n 's/^RUN_TAG\(_SLICE\)\{0,1\}=//p' "$RUN/run.env") \
  || die 2 "$TAG is not a slice tag of this run (run.env's RUN_TAG and RUN_TAG_SLICE lines)"
DEPTH="${CONFIRM_DEPTH:-16}"; RESENDS="${TIMED_RESENDS:-0}"
[[ "$DEPTH" =~ ^[0-9]+$ && "$RESENDS" =~ ^[0-9]+$ ]] || die 2 "CONFIRM_DEPTH and TIMED_RESENDS must be whole numbers"
STAGE_ENV=("SEQUENCER_URL=$(env_get URL)" "PAYER=$(env_get PAYER)" "RUN_TAG=$TAG"
  "SESSION_SECRET_FILE=$RUN/session.secret" "INCLUSION_TIMEOUT_S=$(env_get INCLUSION_TIMEOUT_S)"
  "CONFIRM_DEPTH=$DEPTH" "TIMED_RESENDS=$RESENDS" "SLACK_MS=$(env_get SLACK_MS)"
  "CLOCK_GRANULARITY_MS=$(env_get CLOCK_GRANULARITY_MS)" "RISC0_DEV_MODE=1" "FINISH_SEND=$SEND")
if [[ "$SEND" == 1 ]]; then
  [[ "${PAYER_FLOOR:-}" =~ ^[0-9]+$ ]] || die 2 "--send needs PAYER_FLOOR (a whole number: the balance the payer must keep)"
  STAGE_ENV+=("PAYER_FLOOR=$PAYER_FLOOR")
fi
mapfile -t -O "${#STAGE_ENV[@]}" STAGE_ENV < "$RUN/programs.env"

echo "finish-auction: $(date -u +%FT%TZ) tag $TAG, $([[ "$SEND" == 1 ]] && echo "SENDING, payer floor $PAYER_FLOOR" || echo "dry run")" | tee -a "$RUN/finish.log"
if ! ( cd "$V04" && env "${STAGE_ENV[@]}" cargo run -q --locked -p sdk --features session --example finish ) 2>&1 | tee -a "$RUN/finish.log"; then
  die 1 "the finish example failed (log $RUN/finish.log)"
fi
if grep -rqF -f "$RUN/session.secret" "$RUN/finish.log"; then
  die 1 "the session secret appears in $RUN/finish.log (delete or redact it before sharing anything)"
fi
