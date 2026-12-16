# lazy-tree

Run many git worktrees of one project at once, on any developer machine, without paying for each one in disk, RAM
and CPU.

## Problem

A worktree is only a second checkout of the code. Everything git does not track is duplicated by every tool that
touches it: `vendor/`, `node_modules/`, a 10-20 GB database container, media, search indices, queues and `.env`.
Five agents on one Shopware project means five databases, five Elasticsearch heaps, five PHP-FPM pools and five Vite
watchers. Disk runs out first, then RAM, then CPU.

## Principles

1. Worktrees never share mutable state. They share immutable seeds and each gets a private copy-on-write view.
2. Nothing runs until something needs it. Services start on first use and stop when idle.
3. Long-running infrastructure is shared and namespaced, not duplicated: one search engine, one Redis, one broker,
   one mail catcher, with a prefix, database number or vhost per worktree.
4. Agents never guess. `lazy-tree status --json` tells them what exists, and escalation is automatic.
5. The tool works on every common Docker runtime (Kiri, OrbStack, Docker Desktop, native Linux, WSL2) and picks the
   best storage backend the runtime offers.

## Storage backends

The database seed is the expensive part. Three backends, chosen per machine by probing, best first:

| Backend | Granularity | Requirement | Cost of N worktrees |
|---|---|---|---|
| `reflink` | 16 KB page | XFS (`reflink=1`) or btrfs inside the Docker VM, or on a Linux host | seed + pages written |
| `layer` | file (one `.ibd` per table) | any Docker runtime with overlay storage | seed + tables written |
| `shared` | none | nothing | seed only, migrations not allowed |

`layer` is the universal default. The trimmed seed is baked into an image layer (`lazy-tree/<project>-seed:<hash>`)
and every worktree's database container runs from that image with its datadir inside the container, not in a volume.
Overlay copies a file up when it is first opened for writing. MySQL opens every table file that way, also for a
`SELECT`, so a worktree pays for the tables it opens and nothing else (measured 2026-12-16 on MySQL 8.0).
Measured on Kiri, 2026-12-15: five containers on a 520 MB seed, each writing one 8 MB file, grew the VM disk by 40 MB.

Because `layer` copies whole tables, the seed must keep write-heavy tables small. That is what schema-only table groups
are for: orders, carts, logs, queues and search keywords come over as structure without rows. Large tables that tests
do write to (an index rebuild, a migration rebuilding `product`) are copied once per worktree that touches them.

`reflink` is used when the probe succeeds: on a Linux host with XFS or btrfs, or in a privileged helper container that
mounts a sparse XFS image. It is an upgrade, never a requirement.

InnoDB settings for every worktree database: small `innodb_buffer_pool_size` (128 MB default), small
`innodb_redo_log_capacity`, `innodb_file_per_table=ON`, and binary logging off. Shared files like `ibdata1`, undo and
redo logs are copied up by every worktree, so they must stay small in the seed.

## Seeds

A seed is built from a dump, never from a live datadir:

1. Import the project's dump (mydumper image, `ddev export-db` output or a configured command) into a scratch server.
2. Apply table groups: `full`, `schema-only` or `sample:<n>`.
3. Run anonymisation and `post_seed` SQL (domains, mail settings, payment sandbox).
4. Shut down cleanly and freeze the datadir as an image layer, or as a reflink source.

The full dump is deleted as soon as the seed is built. Kept per project, outside the repo:

```
~/.cache/ddev-worktree-deps/   (WTO_STORE_ROOT)
  seed.json                 dump identity, migration hash, date, image tag
  dump-trimmed.tar.zst      the trimmed dump, to rebuild the image after a prune or runtime switch
  deps/<dir>-<lockhash>/    dependency seeds
Docker: lazy-tree/<project>-seed:<hash>   the frozen datadir worktrees run from
```

Only the newest seed per project is kept; `gc` removes older ones once no worktree uses them.

A seed is keyed by dump identity plus the hash of the migration files. When either changes, a new seed is built and
older worktrees are told how many migrations they are behind.

### Measured on a Shopware 6 shop, 2026-12-15 (Kiri, MySQL 8.0)

| | Before | With lazy-tree |
|---|---|---|
| database per checkout | 14.3 GB | seed about 1 GB on disk, shared |
| seed build | | 20-35 s from the registry mydumper image |
| new worktree database | | ready in 0-2 s |
| disk per worktree database | 14.3 GB | about 113 MB |
| RAM per worktree database | | about 113 MB |

A migration in one worktree is invisible to the others.

What it took:
- The dump is in the old mydumper format; current myloader cannot read its `metadata`. The loader writes an INI
  `metadata` in its place, like `.ddev/commands/host/refresh-db` does, and runs with `--skip-triggers --skip-post`.
- A project's existing skip-data list and local SQL file plug in as `db.skip_data_file` and
  `db.post_seed_files`.
- Kiri fills an image volume only once a container has run, so the source container is run, not created.
- Bulk loading leaves change-buffer and purge work that InnoDB finishes after restart, writing to some 170 tables in
  every clone (640 MB each). The seed is built with change buffering off and frozen after a slow shutdown
  (`innodb_fast_shutdown=0`).
- Clones run with an 8 MB redo log, no doublewrite, no performance schema and a 32 MB buffer pool. The seed keeps
  `ibdata1` at its 5 MB minimum. Measurements in `docs/benchmarks.md`.
- DDEV rewrites `DATABASE_URL` in `.env.local` on every start; pointing a DDEV web container at a lazy-tree database
  needs the same override ddev-worktree-optimizer uses. Not done yet.

## Status, 2026-12-15

lazy-tree replaces the bash plugin `ddev-worktree-optimizer` 1.15.0. Everything the plugin did is ported to Rust,
and the plugin's own suites (696 checks) pass, ported to Rust tests in `tests/it/`. The bash version is in git
history up to `v0.1.2`.
lazy-tree wraps DDEV and does not replace it.

What it adds over the plugin:

- **Database mode `image`**. A seed image is built from the registry's mydumper image, with schema-only tables
  trimmed. Each worktree runs its own container on that image. It does not need the primary running or a reflink
  filesystem.
- **One file, `.lazy-tree.toml`**. It is validated, and unknown keys are errors. `lazy-tree init` converts the old
  `.env` file.
- **Timeouts on every child process**. A broken dump can no longer hang a start.
- **No Python, and no PHP container for theme hashes**. The hook and the hash computation run in the binary.
- **Its own hostname for every storefront domain** of a multi-shop project.
- **`prune` covers image-mode databases and replaced seed images**.

## Files

| Action | Examples | Mechanism |
|---|---|---|
| clone per lockfile hash | `vendor`, `node_modules` | store entry per hash, `cp -c` (APFS) or `cp --reflink=auto` into each checkout |
| clone | `public/theme`, `public/bundles` | same, only when the worktree's dir is missing or placeholder-only |
| link | `public/media`, `public/thumbnail` | symlink to the primary checkout |
| copy | `.env.local`, `auth.json` | copied once when missing, never overwritten |
| never share | `var/cache`, sessions, logs, locks, pid files | left to each worktree |

## RAM and CPU

Disk is solved by sharing. RAM and CPU are solved by not running things.

Done:

- A worktree on `primary-ddev` or `image` runs no database of its own in DDEV (`omit_containers: [db]`).
- Redis, RabbitMQ and search come from the primary, with an own redis database pair, vhost or index prefix per
  worktree.
- phpMyAdmin and mydumper are switched off in worktrees.
- Image-mode databases run with a 128 MB buffer pool, fewer background threads and a CPU cap of 2. Idle, they use
  about 0.3 % CPU and 128 MB RAM. Paused, they use 0 % CPU.

Not done:

- Idle stop or pause after N minutes.
- `max_active`.
- A machine-wide lock for builds.

These need a long-running process, so they wait until real 10-agent sessions show they are needed.

## Configuration

See `docs/config.md` for every key. The short version:

```toml
[deps]
share = true
dirs = ["vendor:composer.lock"]

[files]
copy = [".env.local"]
link = ["public/media", "public/thumbnail"]

[db]
mode = "image"
env_file = ".env.local"
env_style = "url"

[image]
source = "registry.example.com/shop:db-mydumper"
skip_data_file = "db/skip-data.txt"
post_seed_files = ["db/local.sql"]
```

State lives in the git dir (per checkout) and the git common dir (per repo). Shared dependency dirs live in the store
(`~/.cache/ddev-worktree-deps`), and seeds live as Docker images (`lazy-tree/<project>-seed:<hash>`).

## Agents and migrations

- The plugin hook runs `lazy-tree hook` before every `ddev start`, `ddev restart` and `ddev config`, so an agent
  never prepares a worktree by hand.
- `lazy-tree status --json` reports the mode, container, state, port and config file of every checkout.
- On `image` or `clone`, a migration stays in the worktree. It merges as code, never as data. After the merge the
  primary migrates and `lazy-tree db reseed` rebuilds the seed. Other worktrees can run `lazy-tree db reclone`.
- On `primary-ddev`, a migration hits every worktree. An agent moves its checkout to `image` first with
  `lazy-tree ddev apply --db-mode image .`. The skill tells agents to do this.

## Commands

```
lazy-tree init [--force]                      write .lazy-tree.toml, or convert the legacy file
lazy-tree ddev apply [--db-mode M] [dir]      prepare a checkout (what the hook runs)
lazy-tree hook                                Claude Code PreToolUse hook
lazy-tree status [--json] [dir]               every checkout of this repo
lazy-tree db <name|list|port|cli|import|dump|copy|drop|seed-from|domains|reclone|reseed|search>
lazy-tree prune [--apply] [--images]          what removed worktrees left behind
lazy-tree measure [report|used|reflink]       sizes and copy-on-write support
lazy-tree doctor [--json]                     runtime, storage driver, best database mode
```

## Platforms

| Runtime | Best mode | Notes |
|---|---|---|
| Kiri | `image` | measured on a Shopware 6 shop; volumes are ext4, so `clone` needs a full copy |
| Docker Desktop (macOS, Windows) | `image` | not tested yet |
| OrbStack | `image` or `clone` | btrfs, so reflink clones work; not tested yet |
| Linux | `image` | `clone` too on XFS or btrfs |
| Windows | `image` | run inside WSL2, where symlinks and `cp --reflink` work |

Dependency clones run on the host filesystem: APFS on macOS supports `clonefile`, WSL2 ext4 falls back to copy.

## Next

- Run a real session with 10 agents on a 16 GB machine, then decide on idle stop and `max_active`.
- Run the image-mode test on OrbStack and Docker Desktop.
- Distribute the binary: a release build for macOS arm/intel and Linux, installed with brew or bundled in the
  plugin.
- A shared seed registry, so one person builds a seed and everyone pulls it.
- Anonymisation rules for seeds.
