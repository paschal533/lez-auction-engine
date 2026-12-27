#!/usr/bin/env bash
# The liquidation slice end to end on a standalone LEZ v0.4.1 sequencer (spikes S8, S9, S10; Plan 13):
#   1. build (or reuse) LEZ's sequencer_service (standalone) and wallet at v0.4.1,
#   2. build the v04 guests and the SDK examples (whose build also builds upstream's token guest,
#      see UPSTREAM_TOKEN_GUESTS below), and check the deployed guests' ELFs against the loader's
#      deploy limits (scripts/check-elf-limits.sh),
#   3. set up a fresh sequencer home from v0.4.1's lez/sequencer/service/networks/local.json and
#      start it,
#   4. import the public dev secret A (genesis-funded) into a fresh wallet; the account it adds to
#      `wallet account list` is the fee payer,
#   5. deploy token (upstream's token program, which the engine and the mock host run on:
#      ADR-089, Plan 16), oracle, mock_host, relay and engine with `wallet program-loader deploy`,
#   6. run `cargo run -p sdk --example slice` against it (expects "slice complete"),
#   7. run `cargo run -p sdk --example system` (Plan 6: settle_debt, one debt auction, one surplus
#      auction, check_solvency; expects "system complete" and "scan ok:", the SDK block scanner
#      finding both system auctions),
#   8. run `cargo run -p sdk --example tier2` (Plan 9: the TWAP warm-up refusal, simulated after
#      a publish, an ObserveFeed and a wait past any grace that observation opens; confidence-edge
#      prices, a level 1 bid, a stale-feed fallback bid; Plan 10: `grace_refused`, a simulated
#      Liquidate of a third position refused with 6072 once the feed is back; Plan 11: a
#      SetCollateral turns on the health cap (10_000 / 500) and a chunk size, and a fourth
#      position is liquidated in two chunks, printing "health_cap ok:" and "chunks ok:"; Plan 12: a
#      180 s loosen delay is switched on, a lowered pause level queues (due one clock slack plus the
#      delay after its claim), its early ApplyPending is refused with 6080 (simulated), and once due
#      it applies, printing "delay ok:"; level 3
#      settles; expects "tier2 complete"),
#   9. run the `private` example (Plan 14, ADR-087; on upstream's token since ADR-093): a holder
#      shields native money and stablecoin into a private account, a position is liquidated, and
#      the SDK's private bid deshields to a one-time account F, bids from F, has the collateral
#      paid to an alias of a second private account, claims it there, and brings back everything F
#      holds; it checks that F paid its own bid and ends empty, and that the wallet's rescan finds
#      both private accounts as they should be (expects "private ok:" and "private complete"; its
#      key sets derive from the wallet's seed, so the stage runs once per `up`),
#  10. run the `direct` example (ADR-094): the private bid in one transaction, proved for a moment
#      ahead, saved, picked up by a prover that reads the wallet's accounts from the chain, and sent
#      when its moment comes; a second bid claims in its own proof what the first one won; then the
#      last claim. It checks that no transaction names the bidder and that no two share a bid's
#      alias (expects "public ok:", "direct ok:" and "direct complete"; once per `up`, like the
#      private stage),
#  11. the Logos stablecoin with our liquidation hooks (patches/stablecoin-v04): fetch upstream's
#      pinned commit, apply the patches and build that stablecoin. Five stages run on it, each with
#      a new deployment, because a stablecoin can be initialised once. `logos` is a collateral
#      auction and the freeze on new debt, `logos-system` the debt and the surplus auction,
#      `logos-private` and `logos-direct` the two private bids. Their price source is a test one
#      (the `price_probe` guest). `logos-average` is a collateral auction priced by Logos's own
#      averaging oracle. The examples are in v04/upstream_host_tests/examples,
#  12. stop the sequencer by its exact process name.
# One more stage is not part of `all`, because it checks nothing by itself: `clients` leaves a network
# that the clients can be used on (docs/architecture/client-v04.md): the engine with its protocol
# token, three positions and accounts with money, imported into the wallet under their names. It
# writes deployment.json, positions.json and ids.tsv (names and account ids) into $E2E_HOME/clients. The
# accounts' secrets derive from RUN_TAG, so anyone can work them out; use them on a local network only.
# `e2e.sh` (or `e2e.sh all`) runs every step; `up`, `deploy`, `slice`, `system`, `tier2`, `private`,
# `direct`, `logos`, `logos-system`, `logos-average`, `logos-private`, `logos-direct`, `clients`, `down` run them in stages. Exits non-zero on any failed step. Runs locally and on hosted CI
# (.github/workflows/v04-e2e.yml, which runs the stages as separate steps): it needs a few GB of
# LEZ build and about two hours of 15 s blocks (the tier2 stage alone about 29, including the 4 minute delay
# wait: 60 s of slack plus the 180 s delay; estimates; the private stage took 8m32s in dev mode on 2026-12-24).
#
# Proofs (the four private bid stages): E2E_PROOFS=dev (the default) proves in risc0 dev mode, which makes no
# real proof, and `up` starts the sequencer with RISC0_DEV_MODE=1, whose verifier then accepts
# dev-mode receipts (LEZ v0.4.1 `Proof::is_valid_for`; LEZ's own integration tests run this way).
# E2E_PROOFS=real proves for real and starts the sequencer with dev mode off: much slower (2 h 12 min for the
# private stage on four cores on 2026-12-24), and an owner-run setting. The mode is fixed when `up` starts the sequencer and recorded in programs.env;
# the other stages send public transactions only, which it does not affect.
#
# Environment (all optional):
#   LEZ_DIR        LEZ checkout at v0.4.1          (default ~/lez-spikes/lez-v041, cloned if absent)
#   LEZ_TARGET     cargo target dir for LEZ        (default ~/lez-target/lez-v041)
#   CARGO_TARGET_DIR  target dir for v04           (default ~/lez-target/v041)
#   E2E_HOME       sequencer home + wallet, wiped  (default ~/lez-e2e/v041)
#   ENV_SH         sourced first (libclang, libpcsclite sysroot; default ~/lez-spikes/s1/env.sh if present)
#   LEZ_PROGRAMS_DIR  the clone the logos stages build the stablecoin from: exactly the pin plus the
#                  patches (default ~/lez-spikes/lez-programs-patched, made if absent)
#   LOGOS_PRICE    stored (default: the test price source) or average (Logos's averaging oracle), for
#                  the logos-private and logos-direct stages
#   LOGOS_AVERAGE_WINDOW_MS  the averaging window (default 20480000 ms, which takes an entry every
#                  10 s, so at every block). An average is refused when its newest entry is older
#                  than four of those steps, so a window must fit the chain's block time
#   RUN_TAG        passed to the examples: fresh session keys per tag
#   E2E_PROOFS     dev (default) or real: how the private stage proves, and the sequencer's
#                  RISC0_DEV_MODE (see above)
#   DIRECT_LEAD_S  how far ahead the direct stage proves a bid, in seconds (default 90 with dev-mode
#                  proofs, 2700 with real ones; it must be longer than one proof takes)
#   DIRECT_SECOND_BID  0 leaves out the direct stage's second bid
#   SLACK_MS       passed to the examples: the config's clock slack (default 60000: a 15 s-block
#                  sequencer needs >= 60 s of clock slack, ADR-058; the in-process harness uses 6 s)
#   CLOCK_GRANULARITY_MS  passed to the examples: the config's clock granularity; time claims and
#                  oracle publish stamps are the head clock rounded down to it (default 1000,
#                  sdk::session::DEFAULT_CLOCK_GRANULARITY_MS; Init refuses a value outside
#                  1..=SLACK_MS+1). A claim c holds while the engine's reading r satisfies
#                  r - c <= SLACK_MS - CLOCK_GRANULARITY_MS + 1; a refused claim fails with 6078.
#   TIER2_MAX_AGE_MS, TIER2_SPACING_MS, TIER2_GRACE_MS, TIER2_GRACE_MIN_GAP_MS, TIER2_WAIT_LIMIT_S
#                  read by the tier2 example only: the feed max age (default 180000 ms), the sample
#                  spacing (40000 ms), the grace (30000 ms), the shortest outage that opens a grace
#                  (30000 ms) and the longest wait for the head clock (900 s). Stretch them for a
#                  chain with slower blocks; the example refuses, before sending anything, a window
#                  of more than 8 spacings, a max age not above the spacing, and a wait limit of at most
#                  max age + grace + 4 spacings. Unset means the defaults.
set -euo pipefail

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
V04="$(cd "$HERE/.." && pwd)"
ENV_SH="${ENV_SH:-$HOME/lez-spikes/s1/env.sh}"
# shellcheck disable=SC1090
[[ -f "$ENV_SH" ]] && source "$ENV_SH"

LEZ_TAG="v0.4.1"
LEZ_DIR="${LEZ_DIR:-$HOME/lez-spikes/lez-v041}"
LEZ_TARGET="${LEZ_TARGET:-$HOME/lez-target/lez-v041}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$HOME/lez-target/v041}"
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
E2E_HOME="${E2E_HOME:-$HOME/lez-e2e/v041}"
LEZ_PROGRAMS_DIR="${LEZ_PROGRAMS_DIR:-$HOME/lez-spikes/lez-programs-patched}"
BIN="$LEZ_TARGET/release"
GUESTS="$CARGO_TARGET_DIR/riscv-guest/methods/v04-guests/riscv32im-risc0-zkvm-elf/release"
# Upstream's token guest (lez-programs at the rev pinned in v04/Cargo.toml, package `token-methods`).
# risc0_build writes it here when that package is built: the harness embeds it, and the harness is
# a dev-dependency of the SDK, so building the SDK examples builds it.
UPSTREAM_TOKEN_GUESTS="$CARGO_TARGET_DIR/riscv-guest/token-methods/token-guest/riscv32im-risc0-zkvm-elf/release"
# The patched stablecoin's guest, written when v04/upstream_host_tests is built.
LOGOS_GUESTS="$CARGO_TARGET_DIR/riscv-guest/stablecoin-methods/stablecoin-guest/riscv32im-risc0-zkvm-elf/release"
# Upstream's averaging oracle, from the same clone.
LOGOS_ORACLE_GUESTS="$CARGO_TARGET_DIR/riscv-guest/twap-oracle-methods/twap-oracle-guest/riscv32im-risc0-zkvm-elf/release"
RPC_PORT=3040
export SEQUENCER_URL="http://127.0.0.1:$RPC_PORT"
# Funding key used by S8's setup; standalone mode never posts to Bedrock, any valid key works.
FUNDING_KEY="2e03b2eff5a45478e7e79668d2a146cf2c5c7925bce927f2b1c67f2ab4fc0d26"
# lez/testnet_initial_state PRIVATE_KEY_PUB_ACC_A, a PublicAccountSecret funded by local.json's
# genesis (S8, S10). Its account id is the wallet's to derive; setup_wallet reads it back.
DEV_SECRET_A="10a26a9aec7d34b82364eeae45c5294dbb0a764b000b94eeb9b58511dc487c4d"
# The guests e2e deploys. `token` is upstream's (guest_elf); our own `token` guest is not deployed.
DEPLOYED_GUESTS=(token oracle mock_host relay engine)
# lee/program_loader MAX_SEGMENT_DATA_LEN: the loader stores a user ELF in chunks of this size.
SEGMENT_DATA_LEN=$((96 * 1024))
export LEE_WALLET_HOME_DIR="$E2E_HOME/wallet"
export LEE_WALLET_PASSWORD=""
E2E_PROOFS="${E2E_PROOFS:-dev}"
[[ "$E2E_PROOFS" == dev || "$E2E_PROOFS" == real ]] || { echo "e2e: E2E_PROOFS is dev or real" >&2; exit 2; }

step() { echo; echo "== $*"; }
die() { echo "e2e: $*" >&2; exit 1; }
wallet() { "$BIN/wallet" "$@"; }
# RISC0_DEV_MODE for the sequencer and the private example under the proving mode $1.
dev_mode() { if [[ "$1" == dev ]]; then echo 1; else echo 0; fi; }
# guest_elf <guest>: the raw user ELF risc0_build wrote for a deployed guest; its program binary,
# which the wallet deploys, is beside it as `<elf>.bin`.
guest_elf() {
  case "$1" in
    token) echo "$UPSTREAM_TOKEN_GUESTS/token" ;;
    stablecoin) echo "$LOGOS_GUESTS/stablecoin" ;;
    twap_oracle) echo "$LOGOS_ORACLE_GUESTS/twap_oracle" ;;
    *) echo "$GUESTS/$1" ;;
  esac
}

# The checkout is always needed (sequencer and wallet configs), even when the binaries are reused
# (a CI cache restores the binaries only).
ensure_lez_checkout() {
  if [[ ! -d "$LEZ_DIR" ]]; then
    git clone --depth 1 --branch "$LEZ_TAG" \
      https://github.com/logos-blockchain/logos-execution-zone.git "$LEZ_DIR"
  fi
  [[ "$(git -C "$LEZ_DIR" describe --tags)" == "$LEZ_TAG" ]] || die "$LEZ_DIR is not at $LEZ_TAG"
}

build_lez() {
  ensure_lez_checkout
  if [[ -x "$BIN/sequencer_service" && -x "$BIN/wallet" ]]; then
    echo "reusing $BIN/{sequencer_service,wallet}"; return
  fi
  ( cd "$LEZ_DIR" && CARGO_TARGET_DIR="$LEZ_TARGET" RISC0_SKIP_BUILD=1 \
      cargo build --release --features standalone -p sequencer_service \
    && CARGO_TARGET_DIR="$LEZ_TARGET" RISC0_SKIP_BUILD=1 cargo build --release -p wallet )
}

build_v04() {
  ( cd "$V04" && cargo build -p methods && cargo build -p sdk --features session --example slice --example system --example tier2 --example private --example direct )
  local g elf elfs=()
  for g in "${DEPLOYED_GUESTS[@]}"; do
    elf="$(guest_elf "$g")"
    [[ -f "$elf.bin" && -f "$elf" ]] || die "missing guest $elf or $elf.bin"
    elfs+=("$elf")
  done
  bash "$HERE/check-elf-limits.sh" "${elfs[@]}" || die "a guest is over LEZ's deploy limits"
}

stop_sequencer() {
  # Exact process name (comm is truncated to 15 chars). Never `pkill -f`: it matches this shell.
  pkill -x sequencer_servi 2>/dev/null || true
}

start_sequencer() {
  if pgrep -x sequencer_servi >/dev/null; then
    die "a sequencer is already running; stop it first (pkill -x sequencer_servi)"
  fi
  rm -rf "$E2E_HOME"; mkdir -p "$E2E_HOME"
  "$BIN/sequencer_service" setup "$E2E_HOME/seq_home" \
    --config "$LEZ_DIR/lez/sequencer/service/networks/local.json" \
    --funding-public-key "$FUNDING_KEY" --create-channel
  trap stop_sequencer EXIT
  ( cd "$E2E_HOME" && RUST_LOG=info,risc0_zkvm=warn,kameo=warn RISC0_DEV_MODE="$(dev_mode "$E2E_PROOFS")" \
      setsid nohup "$BIN/sequencer_service" start seq_home >> sequencer.log 2>&1 < /dev/null & )
  echo "sequencer proofs: $E2E_PROOFS (RISC0_DEV_MODE=$(dev_mode "$E2E_PROOFS"))"
  for _ in $(seq 1 60); do
    if (exec 3<>"/dev/tcp/127.0.0.1/$RPC_PORT") 2>/dev/null; then echo "sequencer up ($E2E_HOME/sequencer.log)"; return; fi
    sleep 2
  done
  die "the sequencer did not come up; see $E2E_HOME/sequencer.log"
}

new_public() { wallet account new public 2>&1 | grep -oE 'Public/[1-9A-HJ-NP-Za-km-z]+' | head -1; }
public_accounts() { wallet account list 2>&1 | grep -oE 'Public/[1-9A-HJ-NP-Za-km-z]+' | LC_ALL=C sort -u || true; }

setup_wallet() {
  local before added
  mkdir -p "$LEE_WALLET_HOME_DIR"
  cp "$LEZ_DIR/lez/wallet/configs/debug/wallet_config.json" "$LEE_WALLET_HOME_DIR/"
  wallet check-health
  before="$(public_accounts)"
  wallet account import public --secret "$DEV_SECRET_A" | tail -2
  # The payer is the one public account the import added to `wallet account list`.
  added="$(LC_ALL=C comm -13 <(echo "$before") <(public_accounts) | sed '/^$/d')"
  [[ -n "$added" && "$(wc -l <<< "$added")" -eq 1 ]] || die "dev secret A did not add one account: '$added'"
  export PAYER="$added"
  echo "payer $PAYER"
}

# deploy <guest>: prints the program account (the loader's header account).
deploy() {
  local raw elf n header segs=()
  raw="$(guest_elf "$1")"; elf="$raw.bin"
  # The wallet uploads the user ELF inside the .bin (the raw ELF risc0_build writes beside it) in
  # SEGMENT_DATA_LEN chunks, one segment account each. v0.4.1 has no --dry-run to ask; a wrong
  # count is refused before any upload ("splits into N segment(s) but M were supplied").
  n=$(( ($(stat -c %s "$raw") + SEGMENT_DATA_LEN - 1) / SEGMENT_DATA_LEN ))
  header=$(new_public)
  for _ in $(seq 1 "$n"); do segs+=("$(new_public)"); done
  echo "deploy $1: $(stat -c %s "$elf") bytes, $n segment(s), program $header" >&2
  wallet program-loader deploy --elf "$elf" --header "$header" --segments "${segs[@]}" \
    --payer "$PAYER" >&2 || die "deploying $1 failed"
  echo "${header#Public/}"
}

deploy_all() {
  TOKEN_PROGRAM=$(deploy token); ORACLE_PROGRAM=$(deploy oracle)
  HOST_PROGRAM=$(deploy mock_host); RELAY_PROGRAM=$(deploy relay)
  ENGINE_PROGRAM=$(deploy engine)
  export TOKEN_PROGRAM ORACLE_PROGRAM HOST_PROGRAM RELAY_PROGRAM ENGINE_PROGRAM
  printf 'TOKEN_PROGRAM=%s\nORACLE_PROGRAM=%s\nHOST_PROGRAM=%s\nRELAY_PROGRAM=%s\nENGINE_PROGRAM=%s\nPAYER=%s\nE2E_PROOFS=%s\n' \
    "$TOKEN_PROGRAM" "$ORACLE_PROGRAM" "$HOST_PROGRAM" "$RELAY_PROGRAM" "$ENGINE_PROGRAM" "$PAYER" "$E2E_PROOFS" \
    | tee "$E2E_HOME/programs.env"
}

# run_example <name>: runs the SDK example <name>, which must print "<name> complete".
run_example() {
  local log="$E2E_HOME/$1.log"
  # Tested by `if !`, so `set -e` does not abort here and the message is printed (`pipefail`
  # makes a failed example fail the pipeline even though `tee` succeeds).
  # The private examples prove in the mode the sequencer was started in (E2E_PROOFS, above), and a
  # real proof takes tens of minutes, which is how far ahead the direct bid must be made.
  local lead=90
  if [[ "$E2E_PROOFS" == real ]]; then lead=2700; fi
  if ! ( cd "$V04" && RISC0_DEV_MODE="$(dev_mode "$E2E_PROOFS")" DIRECT_LEAD_S="${DIRECT_LEAD_S:-$lead}" \
      cargo run -q -p sdk --features session --example "$1" ) 2>&1 | tee "$log"; then
    die "the $1 example failed (log $log)"
  fi
  grep -q "^$1 complete\$" "$log" || die "no '$1 complete' in $log"
  # The system example also scans the chain it just wrote (Plan 7, ADR-066).
  if [[ "$1" == system ]]; then grep -q '^scan ok: ' "$log" || die "no 'scan ok:' in $log"; fi
  # The tier2 example prints one line per Plan 11 check (health cap, chunked liquidation) and one for
  # Plan 12's delayed loosening.
  if [[ "$1" == tier2 ]]; then
    grep -q '^health_cap ok: ' "$log" || die "no 'health_cap ok:' in $log"
    grep -q '^chunks ok: ' "$log" || die "no 'chunks ok:' in $log"
    grep -q '^delay ok: ' "$log" || die "no 'delay ok:' in $log"
  fi
  # The private example names the deshields, the bid, the claim and the reshields it sent (ADR-093).
  if [[ "$1" == private ]]; then
    grep -q '^private ok: deshield .* bid .* claim .* reshield ' "$log" || die "no 'private ok:' in $log"
  fi
  if [[ "$1" == direct ]]; then
    grep -q '^public ok: ' "$log" || die "no 'public ok:' in $log"
    grep -q '^direct ok: bid .* claim ' "$log" || die "no 'direct ok:' in $log"
  fi
}

# Builds the patched stablecoin and the examples that run on it, in the crate outside the workspace
# that can hold them (v04/upstream_host_tests).
build_logos() {
  if [[ ! -d "$LEZ_PROGRAMS_DIR" ]]; then
    # Into a new directory first, so that a fetch that fails leaves nothing that looks like a clone.
    local fresh
    mkdir -p "$(dirname "$LEZ_PROGRAMS_DIR")"
    fresh="$(mktemp -d "$LEZ_PROGRAMS_DIR.XXXXXX")" || die "cannot create $LEZ_PROGRAMS_DIR"
    bash "$HERE/fetch-patched-stablecoin.sh" "$fresh" || die "could not make the patched clone (left in $fresh)"
    mv -- "$fresh" "$LEZ_PROGRAMS_DIR"
  fi
  bash "$HERE/upstream-host-tests.sh" --link-only "$LEZ_PROGRAMS_DIR"
  ( cd "$V04/upstream_host_tests" && cargo build --locked --examples )
  local g
  for g in stablecoin price_probe twap_oracle; do
    [[ -f "$(guest_elf "$g").bin" && -f "$(guest_elf "$g")" ]] || die "missing guest $(guest_elf "$g") or its .bin"
  done
  bash "$HERE/check-elf-limits.sh" "$(guest_elf stablecoin)" "$(guest_elf price_probe)" "$(guest_elf twap_oracle)" \
    || die "a guest is over LEZ's deploy limits"
}

# run_logos <example> <log name> <marker>...: a new stablecoin and price source (LOGOS_PRICE) on the running
# sequencer, then the example, which must print "<example> complete" and a line for every marker.
run_logos() {
  local example="$1" log="$E2E_HOME/$2.log" marker lead=90 source=price_probe window=(env -u LOGOS_AVERAGE_WINDOW_MS)
  shift 2
  # The examples average the price when the window is set, and use the test source when it is not.
  case "${LOGOS_PRICE:-stored}" in
    stored) ;;
    average)
      [[ "$example" == logos_average || "$example" == logos_private ]] \
        || die "the $example example runs on the test price source only (LOGOS_PRICE=stored)"
      source=twap_oracle
      window=(env "LOGOS_AVERAGE_WINDOW_MS=${LOGOS_AVERAGE_WINDOW_MS:-20480000}") ;;
    *) die "LOGOS_PRICE is stored or average" ;;
  esac
  build_logos
  STABLECOIN_PROGRAM=$(deploy stablecoin); PRICE_PROGRAM=$(deploy "$source")
  export STABLECOIN_PROGRAM PRICE_PROGRAM
  if [[ "$E2E_PROOFS" == real ]]; then lead=2700; fi
  if ! ( cd "$V04/upstream_host_tests" && RISC0_DEV_MODE="$(dev_mode "$E2E_PROOFS")" \
      DIRECT_LEAD_S="${DIRECT_LEAD_S:-$lead}" "${window[@]}" cargo run -q --locked --example "$example" ) 2>&1 | tee "$log"; then
    die "the $example example failed (log $log)"
  fi
  grep -q "^$example complete\$" "$log" || die "no '$example complete' in $log"
  for marker in "$@"; do grep -q "^$marker ok: " "$log" || die "no '$marker ok:' in $log"; done
}
logos() { step "the Logos stablecoin: a collateral auction and the freeze"; run_logos logos logos auction freeze; }
logos_system() { step "the Logos stablecoin: the debt and surplus auctions"; run_logos logos_system logos-system "debt auction" "surplus auction" system; }
logos_average() { step "the Logos stablecoin: a collateral auction on the Logos price average"; LOGOS_PRICE=average run_logos logos_average logos-average average; }
logos_private() { step "the Logos stablecoin: the private bid"; LOGOS_BID=one-time run_logos logos_private logos-private private; }
logos_direct() { step "the Logos stablecoin: the private bid in one transaction"; LOGOS_BID=direct run_logos logos_private logos-direct public direct; }

# The network for the clients (auction_ffi's `localnet` example), then its accounts into the wallet,
# each under its own name; the fee payer is named `payer`.
clients() {
  export CLIENTS_DIR="$E2E_HOME/clients"
  local log="$E2E_HOME/clients.log" name secret id
  rm -f "$CLIENTS_DIR/ids.tsv"
  if ! ( cd "$V04" && cargo run -q --locked -p auction_ffi --features localnet --example localnet ) 2>&1 | tee "$log"; then
    die "the localnet example failed (log $log)"
  fi
  grep -q '^localnet complete$' "$log" || die "no 'localnet complete' in $log"
  while IFS=$'\t' read -r name secret; do
    id="$(wallet account import public --secret "$secret" | grep -oE 'Public/[1-9A-HJ-NP-Za-km-z]+' | head -1)"
    [[ -n "$id" ]] || die "the wallet did not import $name"
    wallet account label --account-id "$id" --label "$name" > /dev/null || die "the wallet did not name $name"
    echo "$name $id"
    printf '%s\t%s\n' "$name" "${id#Public/}" >> "$CLIENTS_DIR/ids.tsv"
  done < "$CLIENTS_DIR/accounts.tsv"
  wallet account label --account-id "$PAYER" --label payer > /dev/null || die "the wallet did not name the payer"
}

load_env() {
  [[ -f "$E2E_HOME/programs.env" ]] || die "no $E2E_HOME/programs.env: run '$0 up' and '$0 deploy' first"
  set -a; source "$E2E_HOME/programs.env"; set +a
}

up() {
  step "LEZ $LEZ_TAG binaries"; build_lez
  step "v04 guests and the SDK examples"; build_v04
  step "standalone sequencer"; start_sequencer
  step "wallet and payer"; setup_wallet
}

case "${1:-all}" in
  all)
    [[ "${LOGOS_PRICE:-stored}" == stored ]] || die "LOGOS_PRICE=average is for the logos-private and logos-direct stages, not for all"
    up
    step "deploy the guests"; deploy_all
    step "the slice"; run_example slice
    step "the system instructions"; run_example system
    step "the Tier 2 risk features"; run_example tier2
    step "the private bid"; run_example private
    step "the private bid in one transaction"; run_example direct
    logos; logos_system; logos_average; logos_private; logos_direct
    step "stop the sequencer"; stop_sequencer; trap - EXIT
    echo "e2e: slice complete, system complete, tier2 complete, private complete, direct complete, logos stages complete" ;;
  # Stages, for a session that cannot hold one long command: the sequencer keeps running between
  # them (no EXIT trap); `down` stops it.
  up) up; trap - EXIT; printf 'PAYER=%s\nE2E_PROOFS=%s\n' "$PAYER" "$E2E_PROOFS" > "$E2E_HOME/programs.env" ;;
  deploy) load_env; step "deploy the guests"; deploy_all ;;
  slice) load_env; step "the slice"; run_example slice; echo "e2e: slice complete" ;;
  system) load_env; step "the system instructions"; run_example system; echo "e2e: system complete" ;;
  tier2) load_env; step "the Tier 2 risk features"; run_example tier2; echo "e2e: tier2 complete" ;;
  private) load_env; step "the private bid"; run_example private; echo "e2e: private complete" ;;
  direct) load_env; step "the private bid in one transaction"; run_example direct; echo "e2e: direct complete" ;;
  logos) load_env; logos; echo "e2e: logos complete" ;;
  logos-system) load_env; logos_system; echo "e2e: logos-system complete" ;;
  logos-average) load_env; logos_average; echo "e2e: logos-average complete" ;;
  logos-private) load_env; logos_private; echo "e2e: logos-private complete" ;;
  logos-direct) load_env; logos_direct; echo "e2e: logos-direct complete" ;;
  clients) load_env; step "a network for the clients"; clients; echo "e2e: clients ready ($E2E_HOME/clients/deployment.json)" ;;
  down) step "stop the sequencer"; stop_sequencer ;;
  *) echo "usage: $0 [all|up|deploy|slice|system|tier2|private|direct|logos|logos-system|logos-average|logos-private|logos-direct|clients|down]" >&2; exit 2 ;;
esac
