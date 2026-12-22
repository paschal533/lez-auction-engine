#!/usr/bin/env bash
# Makes a lez-programs clone that is exactly the pin plus the 0.4 stablecoin hook series
# (patches/stablecoin-v04): fetches the one commit named in patches/stablecoin-v04/UPSTREAM from
# the repository named there and applies the patches with `git am`. This is how CI gets the
# patched stablecoin (ADR-092, decision D1 as ruled on 2026-12-22): no fork is published and no
# upstream code is copied into this repository. v04/scripts/upstream-host-tests.sh then proves the
# result is the pin plus the series before it builds anything.
#
# Usage: fetch-patched-stablecoin.sh <new directory>
# Exit: 0 the clone is made; 1 the fetch failed, the fetched commit is not the pin, or a patch does
#       not apply (git's reason is printed); 2 usage, pin file or directory problem.
# Network: one shallow fetch of the pinned commit. Writes only <new directory>, which must not
# exist or must be empty.
# Env (tests): SERIES_DIR, the directory holding UPSTREAM and the patches.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
series="${SERIES_DIR:-$repo/patches/stablecoin-v04}"

die() { echo "fetch-patched-stablecoin: $*" >&2; exit 2; }

if [[ $# -ne 1 ]]; then echo "usage: $0 <new directory>" >&2; exit 2; fi
dest="$1"
[[ -f "$series/UPSTREAM" ]] || die "no pin file at $series/UPSTREAM"

# pin <KEY>: the value of the first KEY=value line of the pin file, without a carriage return or
# trailing blanks. The file is read, never sourced.
pin() {
  local value
  value="$(tr -d '\r' < "$series/UPSTREAM" | sed -n "s/^$1=//p" | sed -e 's/[[:space:]]*$//' -e '2,$d')"
  [[ -n "$value" ]] || die "$series/UPSTREAM has no $1"
  printf '%s' "$value"
}

url="$(pin UPSTREAM_URL)"
[[ "$url" != -* ]] || die "UPSTREAM_URL looks like an option: $url"
commit="$(pin UPSTREAM_COMMIT)"
[[ "$commit" =~ ^[0-9a-f]{40}$ ]] || die "UPSTREAM_COMMIT is not a full commit id: $commit"
shopt -s nullglob
patches=("$series"/*.patch)
[[ ${#patches[@]} -gt 0 ]] || die "no patches in $series"
if [[ -e "$dest" ]]; then
  [[ -d "$dest" && -z "$(ls -A "$dest")" ]] || die "$dest exists and is not an empty directory"
fi
mkdir -p "$dest"

ident=(-c user.email=ci@local -c user.name=ci -c commit.gpgsign=false)
git -c init.defaultBranch=patched init -q "$dest"
if ! git -C "$dest" fetch -q --no-tags --depth 1 "$url" "$commit"; then
  echo "fetch-patched-stablecoin: could not fetch ${commit:0:12} from $url" >&2
  exit 1
fi
got="$(git -C "$dest" rev-parse FETCH_HEAD)"
if [[ "$got" != "$commit" ]]; then
  echo "fetch-patched-stablecoin: fetched $got, not the pin $commit" >&2
  exit 1
fi
git -C "$dest" checkout -q -B patched "$commit"
for patch in "${patches[@]}"; do
  if ! reason="$(git "${ident[@]}" -C "$dest" am -q "$patch" 2>&1)"; then
    echo "fetch-patched-stablecoin: $(basename "$patch") does not apply to ${commit:0:12}:" >&2
    echo "$reason" >&2
    exit 1
  fi
done
echo "fetch-patched-stablecoin: $dest is ${commit:0:12} plus ${#patches[@]} patch(es)"
