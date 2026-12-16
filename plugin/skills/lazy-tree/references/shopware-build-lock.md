# Serializing Shopware JS builds against a shared vendor/

**Plugin versions ≥ 1.3.0:** each checkout owns its own `vendor/`, so the lock is
no longer required. This reference is retained for projects on earlier plugin versions.

## Why

`bin/build-storefront.sh` and `bin/build-administration.sh` do their work
**inside** `vendor/`, not merely from it:

```
npm --prefix vendor/shopware/storefront/Resources/app/storefront install
node  vendor/shopware/storefront/.../copy-to-vendor.js      # writes into vendor
(cd   vendor/shopware/administration/.../administration && npm install && npm run build)
bin/console framework:schema -s entity-schema  vendor/.../test/_mocks_/entity-schema.json
```

Those two trees are large — measured on elefantprint, 718 MB (administration)
and 239 MB (storefront), 957 MB of a 1.6 GB `vendor/`. Sharing `vendor/` shares
them for free, which is most of the win. But it also means two worktrees
building at the same time run two `npm install` passes against one
`node_modules`, which can leave it half-written.

Sequential builds are fine: the content is deterministic from `composer.lock`.
Only concurrency is the problem.

## What is NOT at risk

Deliberately per-worktree, and correctly so, because each worktree carries
different plugin code:

- `public/bundles/` and `public/theme/` — compiled output
- `custom/static-plugins/<Plugin>/**/node_modules` — plugin npm dependencies,
  installed by `npm install --prefix "$path"` from paths in the per-checkout,
  gitignored `var/plugins.json`

Sharing any of those would make one worktree's build clobber another's.

## Install

Copy `build-lock.sh` to the project's `bin/`, then add two lines near the
top of each build script, after `PROJECT_ROOT` is set:

```sh
# shellcheck source=build-lock.sh
source "${PROJECT_ROOT}/bin/build-lock.sh"
lazy_tree_build_lock_acquire "$PROJECT_ROOT"
```

In `bin/build-js.sh`, which calls the other two, use
`lazy_tree_build_lock_acquire "$(dirname "${BIN_DIR}")"`.

## Design notes

- **Keyed on the resolved path of `vendor/`.** Worktrees sharing a store resolve
  to the same directory and serialize; a checkout with a private `vendor/` gets
  its own key and never contends. The lock therefore costs an unshared setup one
  `mkdir` and nothing else.
- **Reentrant.** `build-js.sh` takes it once and exports the key; the two
  scripts it calls see it held and pass through, so nesting cannot deadlock.
  Running either script standalone still locks.
- **`mkdir`, not `flock`.** File locking is not dependable over the virtiofs
  bind mounts these containers use; `mkdir` atomicity is.
- **The lock lives inside the shared tree** (`vendor/.lazy-tree-build.lock`). It has
  to: each worktree is a separate container, so `/tmp` is not shared and a lock
  there would be invisible across worktrees. `vendor/` is gitignored, so it
  never reaches a commit.
- Stale takeover after `LAZY_TREE_BUILD_LOCK_STALE` (default 1h), wait cap
  `LAZY_TREE_BUILD_LOCK_WAIT` (default 30 min), `LAZY_TREE_BUILD_LOCK=0` disables.
