---
name: lazy-tree
description: >-
  Make many git worktrees of one project cheap to run at once with the
  lazy-tree CLI (DDEV or plain Docker services, configured by .lazy-tree.toml): per-worktree DDEV names and hostnames, one vendor/node_modules
  per lockfile shared copy-on-write, and a database per worktree that costs only
  what it changes (image mode) or the primary's own database. Use on your own
  initiative, before anyone names lazy-tree, whenever a repo with a
  .lazy-tree.toml is about to get a new git worktree, parallel agents, a risky
  migration or a throwaway database, and before the first build, test or database
  use in a linked worktree. Also use when opting a repo in, when a worktree needs
  its own or a fresh database, when worktrees eat disk, RAM or CPU, when `ddev
  start` in a worktree collides with the primary, or to clean up after removed
  worktrees.
---

# lazy-tree

lazy-tree runs before every `ddev start`, `ddev restart` and `ddev config` that a
Bash tool call makes (the plugin's PreToolUse hook). It prepares the checkout the
command runs in, so there is nothing to call by hand in the normal flow. If it fails,
the ddev command is blocked with the reason.

By hand: `lazy-tree up` in the checkout does the same, also in repos without DDEV.
`lazy-tree agents` prints the short guide that `lazy-tree init` writes into the
repo's `AGENTS.md`.

## What a linked worktree gets

- **Its own DDEV project name** (`<project>-<slug>`) and its own copy of every
  hostname, so it never claims the primary's containers or URLs. This happens in
  every repo, opted in or not.
- **Dependencies**: one `vendor`/`node_modules` per lockfile hash in the store,
  cloned copy-on-write into the checkout. A changed lockfile gets its own copy.
- **Files git does not carry**: `.env.local` copied, media linked, built themes
  cloned from the primary.
- **A database** as the repo's `db.mode` says (below), with the env file written.
- **The primary's redis, rabbitmq and search** when they run, with an own redis
  database pair, vhost or index prefix. The worktree's own copies stay switched off.

## Opting a repo in

Commit `.lazy-tree.toml` at the repo root. `lazy-tree init` writes a starter file,
or converts `.ddev/worktree-optimizer.env` from the old plugin. Every key is in
`docs/config.md` in the lazy-tree repo. Unknown keys are an error.

## Choosing a database mode

| Situation | Mode |
|---|---|
| Worktrees only read, or migrations are rare and coordinated | `primary-ddev`: everyone on the primary's own DDEV database, 0 extra disk |
| The task changes the schema or the data (migrations, imports, test orders) | `image`: own container on a seed image, about 100 MB disk and 130 MB RAM each |
| The repo has a mydumper image in the registry | `image`, with `[image] source = "<that image>"` |
| No dump image, Docker disk supports reflink (OrbStack) | `clone` |

One checkout can differ from the repo:
`lazy-tree ddev apply --db-mode image .` keeps that mode for this checkout until
`--db-mode default`.

## Database commands

Run in the checkout, or pass `-C <dir>`:

| Command | Does |
|---|---|
| `lazy-tree db name`, `db port` | Database name, host port of an image-mode database |
| `lazy-tree db cli [mysql args]` | mysql shell on the checkout's database |
| `lazy-tree db import <file[.gz]>`, `db dump [file]` | Replace or save the database |
| `lazy-tree db reclone` | Throw the worktree's database away and start again from the seed, in seconds |
| `lazy-tree db reseed` | Rebuild the seed (image: from the dump image; clone: from the primary) |
| `lazy-tree db sizes` | The seed's tables, largest first: candidates for `image.schema_only` |
| `lazy-tree db domains [list\|prune]` | Shopware sales channel domains of worktrees in a shared database |
| `lazy-tree db search [list\|drop]` | A Magento worktree's index prefix on the primary's search |

`import`, `copy` and `drop` refuse on a database every worktree shares, unless
`LAZY_TREE_FORCE=1`.

Use `lazy-tree db`, not `ddev import-db`, `ddev export-db` or `ddev mysql`. With a
mode other than `off`, DDEV's own commands talk to an idle local container.

## Migrations

- With `image` or `clone`, a migration stays in the worktree. Merge the migration
  as code. After merge the primary runs it, and `lazy-tree db reseed` makes later
  worktrees start from the new schema.
- With `primary-ddev` or `primary`, a migration hits every worktree at once. Switch
  the checkout to `image` first:

  ```
  lazy-tree ddev apply --db-mode image .
  ddev restart
  ```

## Disk, RAM and CPU

- `lazy-tree status [--json]` lists every checkout with its database container,
  state and port.
- `lazy-tree measure` reports store and volume sizes. `lazy-tree doctor` shows the
  Docker runtime and the best mode for this machine.
- `lazy-tree prune` (dry run) and `lazy-tree prune --apply` remove what removed
  worktrees left behind:
  - Docker containers and volumes
  - image-mode databases and replaced seed images
  - store entries, redis pairs, rabbitmq vhosts, search indices and stale theme
    folders
- `lazy-tree down` stops the checkout's databases, services and DDEV project and
  keeps the data. The plugin runs it when a session in a linked worktree ends.
- `lazy-tree rm --worktree` removes a finished worktree with its containers,
  volumes and DDEV project. It refuses uncommitted changes and the primary.
- `brew services start lazy-tree` stops idle worktrees and prunes every hour.

## Shopware builds

Each checkout owns its `vendor/`, so concurrent builds are safe without a lock.
`references/shopware-build-lock.md` describes the optional lock for machines that
run many builds at once.
