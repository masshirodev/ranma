#!/bin/sh
# Approve a release's staged npm packages, the platform packages before the
# main one, which depends on them. Only the maintainer can: npm asks for 2FA.
# Sign in first with `npm login`. Safe to run again: a package already live at
# the version is left alone (doc/RELEASING.md, "The other channels").
#
#   scripts/npm-approve.sh [--dry-run] [VERSION]     default: Cargo.toml's
#
# The packages, their order and the npm version are read from the step of
# release.yml that stages them, so a new platform needs no change here.
set -eu

die() { echo "npm-approve.sh: $*" >&2; exit 1; }

dry=
if [ "${1:-}" = "--dry-run" ]; then dry=1; shift; fi
case "${1:-}" in -*) die "usage: npm-approve.sh [--dry-run] [VERSION]" ;; esac

root="$(cd "$(dirname "$0")/.." && pwd)"
version="${1:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)}"
version="${version#v}"
workflow="$root/.github/workflows/release.yml"
command -v jq >/dev/null || die "needs jq"

npm_version="$(sed -n 's/^ *npm install -g npm@\([0-9.]*\)$/\1/p' "$workflow")"
packages="$(grep -B1 'npm stage publish' "$workflow" | sed -n 's/^ *for p in \(.*\); do$/\1/p')"
[ -n "$npm_version" ] && [ -n "$packages" ] ||
  die "cannot find the npm version or the packages in release.yml's staging step"

npm_() { npx --yes "npm@$npm_version" "$@"; }
live() { [ "$(npm_ view "$1@$version" version --prefer-online 2>/dev/null)" = "$version" ]; }

who="$(npm_ whoami 2>/dev/null)" || die "not signed in to npm: run \`npm login\`, then this again"
echo "ranma $version, as $who"

# Every id is found before anything is approved, so a package that was never
# staged stops the run while npm still serves the old version whole.
todo=
for p in $packages; do
  name="@masshirodev/$p"
  if live "$name"; then
    echo "  $name: already live"
    continue
  fi
  list="$(npm_ stage list "$name" --json)" || die "cannot list the staged versions of $name"
  ids="$(printf '%s' "$list" | jq -r --arg n "$name" --arg v "$version" \
    '.[] | select(.packageName == $n and .version == $v) | .id')"
  case "$(printf '%s' "$ids" | grep -c .)" in
    0) die "$name $version is neither live nor staged; did release.yml's npm job run?" ;;
    1) ;;
    *) printf '%s\n' "$list" >&2
       die "$name $version is staged more than once; approve the right one by hand" ;;
  esac
  echo "  $name: staged as $ids"
  todo="$todo $name=$ids"
done

[ -n "$todo" ] || { echo "nothing to approve"; exit 0; }
[ -z "$dry" ] || { echo "dry run: nothing approved"; exit 0; }

# stdin and stdout stay the terminal's: npm only asks for 2FA on one.
for item in $todo; do
  echo "approving ${item%%=*}"
  npm_ stage approve "${item#*=}" || die "${item%%=*} was not approved; run this again to go on from it"
done

# The registry can take a moment to serve a version it has just published.
for item in $todo; do
  name="${item%%=*}"
  tries=0
  until live "$name"; do
    tries=$((tries + 1))
    [ "$tries" -lt 12 ] || die "$name was approved, but npm does not serve $version yet; check again later"
    sleep 5
  done
  echo "  $name: $version is live"
done
