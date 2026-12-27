#!/usr/bin/env bash
# Runs the upstream host kind tests (v04/upstream_host_tests): the engine against upstream's
# stablecoin with the hook series of patches/stablecoin-v04 and upstream's TWAP oracle, built from
# a local lez-programs clone (Plan 16 step 5, decision D1: no fork is pushed, so the patched
# stablecoin exists only where the series was applied).
#
# The clone must be exactly the pin plus the series: its HEAD tree is compared with the tree the
# series gives when applied to the pinned commit, and its tracked files must be unmodified. A
# missing or different clone is an error; this script never skips.
#
# Usage: upstream-host-tests.sh [--check-only | --link-only] <lez-programs clone> [cargo test arguments...]
#   --check-only  verify the clone and stop (no link, no build).
#   --link-only   verify the clone, link it into the crate and stop (e2e.sh builds the crate itself).
# Exit: 0 the tests passed (or the clone is right, with either option); 1 the clone is not the pin
#       plus the series, or a patch does not apply; 2 usage, pin file or clone problem; otherwise
#       cargo's own exit code.
# Reads the clone only (its working tree, branches and remotes are not touched), no network.
# Writes: the link v04/upstream_host_tests/lez-programs (git-ignored) and cargo's target directory.
# Env (tests): SERIES_DIR, the directory holding UPSTREAM and the patches.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
series="${SERIES_DIR:-$repo/patches/stablecoin-v04}"
crate="$repo/v04/upstream_host_tests"

check_only=0 link_only=0
case "${1:-}" in
  --check-only) check_only=1; shift ;;
  --link-only) link_only=1; shift ;;
esac
if [[ $# -lt 1 ]]; then
  echo "usage: $0 [--check-only | --link-only] <lez-programs clone> [cargo test arguments...]" >&2
  exit 2
fi
clone="$1"; shift

die() { echo "upstream-host-tests: $*" >&2; exit 2; }

[[ -f "$series/UPSTREAM" ]] || die "no pin file at $series/UPSTREAM"
commit="$(tr -d '\r' < "$series/UPSTREAM" | sed -n 's/^UPSTREAM_COMMIT=//p' | sed -e 's/[[:space:]]*$//' -e '2,$d')"
[[ "$commit" =~ ^[0-9a-f]{40}$ ]] || die "UPSTREAM_COMMIT is not a full commit id: $commit"
[[ -d "$clone" ]] || die "no lez-programs clone at $clone"
clone="$(cd "$clone" && pwd -P)"
git -C "$clone" rev-parse --git-dir >/dev/null 2>&1 || die "$clone is not a git repository"
git -C "$clone" cat-file -e "$commit^{commit}" 2>/dev/null \
  || die "the pinned commit $commit is not in $clone"

# The tree the series gives on the pin, built in a scratch repository from the clone's objects.
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
ident=(-c user.email=check@local -c user.name=check -c commit.gpgsign=false)
git init -q "$tmp"
# `--update-shallow`: the clone CI makes holds the pin alone (fetch-patched-stablecoin.sh).
git -C "$tmp" fetch -q --no-tags --update-shallow "$clone" HEAD
git -C "$tmp" checkout -q --detach "$commit" 2>/dev/null \
  || { echo "upstream-host-tests: the HEAD of $clone does not contain the pin ${commit:0:12}" >&2; exit 1; }
shopt -s nullglob
patches=("$series"/*.patch)
[[ ${#patches[@]} -gt 0 ]] || die "no patches in $series"
for patch in "${patches[@]}"; do
  if ! reason="$(git "${ident[@]}" -C "$tmp" am -q "$patch" 2>&1)"; then
    echo "upstream-host-tests: $(basename "$patch") does not apply to ${commit:0:12}:" >&2
    echo "$reason" >&2
    exit 1
  fi
done
want="$(git -C "$tmp" rev-parse 'HEAD^{tree}')"
have="$(git -C "$clone" rev-parse 'HEAD^{tree}')"
if [[ "$want" != "$have" ]]; then
  echo "upstream-host-tests: $clone is not ${commit:0:12} plus the ${#patches[@]} patch(es) of $series" >&2
  echo "  its HEAD tree is $have, the series gives $want" >&2
  exit 1
fi
if ! git -C "$clone" diff --quiet HEAD --; then
  echo "upstream-host-tests: $clone has modified tracked files; the tests would not build the series" >&2
  exit 1
fi
echo "upstream-host-tests: $clone is ${commit:0:12} plus ${#patches[@]} patch(es)"
[[ "$check_only" == 0 ]] || exit 0

link="$crate/lez-programs"
if [[ -L "$link" ]]; then
  [[ "$(cd "$link" && pwd -P)" == "$clone" ]] || ln -sfn "$clone" "$link"
elif [[ -e "$link" ]]; then
  die "$link exists and is not a link"
else
  ln -s "$clone" "$link"
fi
[[ "$link_only" == 0 ]] || exit 0

cd "$crate"
exec cargo test --locked "$@"
