#!/usr/bin/env bash
# Proves the 0.4 stablecoin hook series (patches/stablecoin-v04/*.patch) applies with `git am` to
# upstream lez-programs at the commit pinned in patches/stablecoin-v04/UPSTREAM (Plan 16, spike S13).
# Reads a local clone only: no network, and the clone's working tree and branches are not touched.
#
# Usage: check-stablecoin-patches.sh [--drift] <lez-programs clone>
#   --drift  also compare the pin with the clone's copy of the pinned branch (origin/<branch>, else
#            <branch>): exit 3 when a commit after the pin touches a program the series depends on.
#            Fetch the clone first; this script does not.
# Exit: 0 applies (and no drift); 1 a patch does not apply (git's reason is printed); 2 usage, pin file or
#       clone problem, including a branch that does not contain the pin; 3 drift.
# Env (tests): SERIES_DIR, the directory holding UPSTREAM and the patches.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)"
series="${SERIES_DIR:-$repo/patches/stablecoin-v04}"
# What the stablecoin is built from: itself and the two cores it depends on by path.
DEPENDS_ON=(programs/stablecoin programs/token programs/twap_oracle)

drift=0
if [[ "${1:-}" == --drift ]]; then drift=1; shift; fi
if [[ $# -ne 1 ]]; then echo "usage: $0 [--drift] <lez-programs clone>" >&2; exit 2; fi
clone="$1"

die() { echo "check-stablecoin-patches: $*" >&2; exit 2; }

[[ -f "$series/UPSTREAM" ]] || die "no pin file at $series/UPSTREAM"

# pin <KEY>: the value of the first KEY=value line of the pin file, without a carriage return or
# trailing blanks. The file is read, never sourced.
pin() {
  local value
  value="$(tr -d '\r' < "$series/UPSTREAM" | sed -n "s/^$1=//p" | sed -e 's/[[:space:]]*$//' -e '2,$d')"
  [[ -n "$value" ]] || die "$series/UPSTREAM has no $1"
  printf '%s' "$value"
}

branch="$(pin UPSTREAM_BRANCH)"
commit="$(pin UPSTREAM_COMMIT)"
[[ "$commit" =~ ^[0-9a-f]{40}$ ]] || die "UPSTREAM_COMMIT is not a full commit id: $commit"
git -C "$clone" rev-parse --git-dir >/dev/null 2>&1 || die "$clone is not a git repository"
git -C "$clone" cat-file -e "$commit^{commit}" 2>/dev/null \
  || die "the pinned commit $commit is not in $clone (fetch $branch there first)"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
git -C "$clone" archive "$commit" | tar -x -C "$tmp"
ident=(-c user.email=check@local -c user.name=check -c commit.gpgsign=false)
git -C "$tmp" init -q
git -C "$tmp" add -A
git "${ident[@]}" -C "$tmp" commit -qm pristine

shopt -s nullglob
patches=("$series"/*.patch)
for patch in "${patches[@]}"; do
  if ! reason="$(git "${ident[@]}" -C "$tmp" am -q "$patch" 2>&1)"; then
    echo "check-stablecoin-patches: $(basename "$patch") does not apply to ${commit:0:12}:" >&2
    echo "$reason" >&2
    exit 1
  fi
done
echo "check-stablecoin-patches: ${#patches[@]} patch(es) apply to ${commit:0:12}"

[[ "$drift" == 1 ]] || exit 0
head_ref="origin/$branch"
git -C "$clone" rev-parse -q --verify "$head_ref^{commit}" >/dev/null 2>&1 || head_ref="$branch"
git -C "$clone" rev-parse -q --verify "$head_ref^{commit}" >/dev/null 2>&1 \
  || die "$clone has neither origin/$branch nor $branch"
# A branch that was rewritten, or a clone behind the pin, is not drift: the counts below would lie.
git -C "$clone" merge-base --is-ancestor "$commit" "$head_ref" \
  || die "$head_ref in $clone does not contain the pinned commit ${commit:0:12} (stale clone, or upstream rewrote $branch)"
after="$(git -C "$clone" rev-list --count "$commit..$head_ref")"
touching="$(git -C "$clone" log --format='%h %s' "$commit..$head_ref" -- "${DEPENDS_ON[@]}")"
if [[ -z "$touching" ]]; then
  echo "check-stablecoin-patches: no drift ($after commit(s) after the pin on $head_ref, none in ${DEPENDS_ON[*]})"
  exit 0
fi
count="$(wc -l <<< "$touching")"
echo "check-stablecoin-patches: drift on $head_ref: $count of $after commit(s) after the pin touch ${DEPENDS_ON[*]}:" >&2
echo "$touching" >&2
exit 3
