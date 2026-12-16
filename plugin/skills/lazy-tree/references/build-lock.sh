#!/usr/bin/env bash
# build-lock.sh — serialize Shopware JS builds that write into a shared
# vendor/ tree.
#
# WHY THIS EXISTS
#
# bin/build-storefront.sh and bin/build-administration.sh do their work INSIDE
# vendor/, not just from it:
#
#   npm --prefix vendor/shopware/storefront/Resources/app/storefront install
#   node  vendor/shopware/storefront/.../copy-to-vendor.js   # writes into vendor
#   (cd   vendor/shopware/administration/.../administration && npm install && npm run build)
#   bin/console framework:schema -s entity-schema  vendor/.../test/_mocks_/entity-schema.json
#
# That is harmless while every checkout owns its own vendor/. It stops being
# harmless the moment several git worktrees SHARE one vendor/ (a dependency
# store symlinked/bind-mounted into each checkout, keyed by composer.lock).
# Two worktrees building at the same time then run two `npm install` passes
# against one node_modules and can leave it half-written.
#
# Note what is NOT at risk: the compiled artifacts. Those land in each
# checkout's own public/bundles and public/theme, and plugin npm dependencies
# install into each checkout's own custom/static-plugins/<Plugin>/... — all
# per-worktree by design, because each worktree carries different plugin code.
# Only the shared build tooling inside vendor/ needs serializing.
#
# HOW IT BEHAVES WHEN NOTHING IS SHARED
#
# The lock is keyed on the RESOLVED path of vendor/. A checkout with its own
# private vendor/ gets its own key, so it never contends with anything — this
# file costs such a setup one mkdir and nothing else. Sharing is what creates
# contention, and the same key is what serializes it.
#
# USAGE
#
#   source "${PROJECT_ROOT}/bin/build-lock.sh"
#   lazy_tree_build_lock_acquire "$PROJECT_ROOT"
#
# Reentrant: bin/build-js.sh takes the lock once and the two build scripts it
# calls detect it is already held and pass straight through, so nesting them
# cannot deadlock. Running either script on its own still locks correctly.
#
# Knobs:
#   LAZY_TREE_BUILD_LOCK=0                  disable entirely
#   LAZY_TREE_BUILD_LOCK_WAIT=<seconds>     give up waiting (default 1800)
#   LAZY_TREE_BUILD_LOCK_STALE=<seconds>    treat an untouched lock as abandoned
#                                      and take it over (default 3600)

_LAZY_TREE_BUILD_LOCK_HELD_DIR=""

lazy_tree_build_lock_release() {
  [ -n "$_LAZY_TREE_BUILD_LOCK_HELD_DIR" ] || return 0
  rm -rf "$_LAZY_TREE_BUILD_LOCK_HELD_DIR" 2>/dev/null || true
  _LAZY_TREE_BUILD_LOCK_HELD_DIR=""
}

lazy_tree_build_lock_acquire() {
  local project_root="${1:-${PROJECT_ROOT:-}}"
  [ "${LAZY_TREE_BUILD_LOCK:-1}" = "0" ] && return 0
  [ -n "$project_root" ] || return 0

  # Resolve vendor/ through any symlink. This is the whole trick: two worktrees
  # sharing a dependency store resolve to the SAME directory and therefore the
  # same lock; two worktrees with private vendor/ directories do not.
  local vendor_real
  vendor_real="$(cd "$project_root/vendor" 2>/dev/null && pwd -P)" || return 0
  [ -n "$vendor_real" ] || return 0

  # Already held further up the call stack (build-js.sh -> build-*.sh).
  case ":${LAZY_TREE_BUILD_LOCK_KEYS:-}:" in
    *":$vendor_real:"*) return 0 ;;
  esac

  # The lock lives inside the shared tree on purpose. It is the one location
  # every participating checkout can see: each ddev project bind-mounts this
  # same host directory, and /tmp is per-container, so a lock there would not
  # be visible across worktrees at all. vendor/ is gitignored, so it never
  # reaches a commit.
  local lock="$vendor_real/.lazy-tree-build.lock"
  local waited=0
  local wait_max="${LAZY_TREE_BUILD_LOCK_WAIT:-1800}"
  local stale_after="${LAZY_TREE_BUILD_LOCK_STALE:-3600}"
  local announced=0

  while ! mkdir "$lock" 2>/dev/null; do
    # Abandoned lock? A crashed or killed build leaves the directory behind.
    # mkdir is the atomic primitive here rather than flock, which is not
    # dependable over the virtiofs bind mounts these containers use.
    local age=0
    if [ -d "$lock" ]; then
      local now mtime
      now="$(date +%s)"
      mtime="$(date -r "$lock" +%s 2>/dev/null || stat -c %Y "$lock" 2>/dev/null || echo "$now")"
      age=$(( now - mtime ))
      if [ "$age" -gt "$stale_after" ]; then
        printf 'build-lock: taking over a lock untouched for %ss (%s)\n' "$age" "$lock" >&2
        rm -rf "$lock" 2>/dev/null || true
        continue
      fi
    fi

    if [ "$announced" = "0" ]; then
      printf 'build-lock: another checkout is building against the shared vendor/ tree.\n' >&2
      printf '                 waiting for %s\n' "$lock" >&2
      [ -f "$lock/owner" ] && sed 's/^/                 held by: /' "$lock/owner" >&2
      announced=1
    fi

    if [ "$waited" -ge "$wait_max" ]; then
      printf 'build-lock: gave up after %ss.\n' "$wait_max" >&2
      printf '                 If no build is really running, remove %s\n' "$lock" >&2
      printf '                 or re-run with LAZY_TREE_BUILD_LOCK=0 to skip locking.\n' >&2
      return 1
    fi
    sleep 5
    waited=$(( waited + 5 ))
  done

  printf 'pid=%s host=%s dir=%s started=%s\n' \
    "$$" "$(hostname 2>/dev/null || echo '?')" "$project_root" "$(date -u '+%Y-%m-%dT%H:%M:%SZ')" \
    > "$lock/owner" 2>/dev/null || true

  _LAZY_TREE_BUILD_LOCK_HELD_DIR="$lock"
  export LAZY_TREE_BUILD_LOCK_KEYS="${LAZY_TREE_BUILD_LOCK_KEYS:+${LAZY_TREE_BUILD_LOCK_KEYS}:}$vendor_real"
  trap lazy_tree_build_lock_release EXIT INT TERM

  [ "$announced" = "1" ] && printf 'build-lock: acquired.\n' >&2
  return 0
}
