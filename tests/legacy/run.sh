#!/usr/bin/env bash
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd -P)"
repo="$(cd "$here/../.." && pwd -P)"
bin="${LAZY_TREE_BIN:-$repo/target/debug/lazy-tree}"
[ -x "$bin" ] || { echo "build lazy-tree first: $bin is missing" >&2; exit 1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cp "$repo"/legacy/scripts/lib*.sh "$repo"/legacy/scripts/resolve_ddev_target.py "$work/"
cp "$here/test.sh" "$here/test-prune.sh" "$work/"

shim() {
  printf '#!/bin/sh\nexec "%s" %s "$@"\n' "$bin" "$2" > "$work/$1"
  chmod +x "$work/$1"
}
shim apply.sh "ddev apply"
shim prune.sh "prune"
shim hub-db "db"
shim measure.sh "measure"
shim hook.sh "hook"

status=0
for suite in ${LEGACY_SUITES:-test.sh test-prune.sh}; do
  echo "== $suite"
  bash "$work/$suite" || status=1
done
exit "$status"
