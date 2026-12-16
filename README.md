<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/media/logo-dark.svg">
    <img src="docs/media/logo-light.svg" alt="lazy-tree" width="560">
  </picture>
</p>

<p align="center">
  <b>Ten agents, ten git worktrees, one project, and one database's worth of disk.</b><br>
  Every worktree gets its own database and services, the primary's dependencies and, with DDEV, its own name and
  hostnames. It pays only for what it changes.
</p>

<p align="center">
  <a href="https://github.com/WilliamThogersen/lazy-tree/actions/workflows/ci.yml"><img alt="ci" src="https://github.com/WilliamThogersen/lazy-tree/actions/workflows/ci.yml/badge.svg"></a>
  <img alt="license" src="https://img.shields.io/badge/license-MIT-blue">
  <img alt="platforms" src="https://img.shields.io/badge/platforms-macOS%20%7C%20Linux%20%7C%20WSL2-lightgrey">
</p>

<p align="center"><img src="docs/media/worktrees.gif" alt="Three worktrees, each with its own database, in seconds" width="820"></p>

## The problem

A git worktree is a second checkout of the code. Everything around the code knows nothing about git: `vendor/`,
`node_modules/`, the database, `.env`, media, Redis, search. So every tool copies all of it, for every worktree.
Ten AI agents on ten worktrees of one shop means ten 14 GB databases, ten `vendor/` folders and ten sets of
containers, most of them doing nothing.

## The idea

lazy-tree treats every worktree as a small difference from one shared starting point, and does as little as it can.

1. **Build the expensive thing once.** The database is loaded from the project's dump one time, trimmed (orders,
   carts and logs come along as empty tables) and frozen as a Docker image: the *seed*.
2. **Give every worktree a copy that costs only its changes.** Each worktree runs its own server on top of the seed.
   Docker's copy-on-write layer holds only what that worktree writes, so a migration or a test order never reaches
   another worktree, and an untouched copy costs almost nothing.
3. **Start before anyone asks.** One ready server per seed waits (the *spare*). A new worktree renames it to its own
   and is done; a new spare starts in the background.
4. **Stop what nobody uses.** A worktree whose database has been quiet for 20 minutes is stopped. Its data stays; it
   is back in under a second (0.75 s for a shop database) when the next command needs it.
5. **Share what is identical.** `vendor/` and `node_modules/` are stored once per lockfile and cloned copy-on-write.
   Media is linked.

It works with any Docker image that keeps its state in a directory (MySQL, Postgres, Redis and others), with or
without DDEV, on every Docker runtime: it needs image layers, nothing else.

## How it works

<p align="center"><img src="docs/media/how.svg" alt="seed image, copy-on-write layers per worktree" width="760"></p>

What happens when an agent creates `feature-a` and runs `ddev start` (or `lazy-tree up`). Step times are from a
traced run:

| Step | What lazy-tree does | Time |
|---|---|---|
| 1 | Reads `.lazy-tree.toml`, asks git where the checkout and its primary are (two calls, cached) | 38 ms |
| 2 | Checks the worktree has no database yet and works out the seed tag from the dump image and the config; builds the seed only if that tag is new | 35 ms |
| 3 | Renames the waiting spare to `lt-shop-feature-a-db` | 18 ms |
| 4 | Starts the next spare and checks the database answers, at the same time | 58 ms |
| 5 | Writes `DATABASE_URL` and DDEV's config for the worktree (own name, own hostnames), and starts and exits the process | the rest |
| | **Total, p50 over 20 new worktrees** | **199 ms** |

Later, `lazy-tree idle` stops the database if the worktree goes quiet, `ddev start` brings it back, and
`lazy-tree prune` removes it once the worktree is deleted.

## Proof

Every number below was measured on one machine (Apple Silicon, Kiri, MySQL 8.0) and can be repeated with the scripts
in `bench/`. Where 100x is impossible, the floor is shown with the reason. The full method is in
[`docs/benchmarks.md`](docs/benchmarks.md).

### On a production Shopware 6 shop (488 tables)

| Per extra worktree | Without lazy-tree | With lazy-tree | Better by |
|---|---|---|---|
| Database on disk | 14.3 GB | 102 MB on a shared 1 GB seed | **140x** |
| `vendor/`, `node_modules/` | a full copy | one copy per lockfile | |
| DDEV name and URLs | collide with the primary | `shop-feature-a.ddev.site`, one per storefront | |

Seed built from the shop's mydumper image in 27 s; it is shared by every worktree, so ten worktrees cost about
2 GB instead of 143 GB.

### Ten agents on the production shop

Ten worktrees of the same Shopware 6 shop, each with its own copy of the real database (488 tables, seed built from
the shop's mydumper image in 27 s), on a machine already running two full DDEV shops:

| | Measured |
|---|---|
| New worktree database | 318 to 394 ms each, all ten from the warm spare |
| Disk per worktree | 102 MB (134 MB before the seed's undo logs were shrunk) |
| RAM per worktree database | 100 to 115 MiB, 0.3 to 0.5 % CPU idle |
| All ten plus the spare | about 1.2 GB of RAM |
| A migration (`ALTER TABLE product`) in one worktree | 306 ms, invisible to the other nine |
| `lazy-tree idle --minutes 0 --apply` | stopped all eleven |
| Waking one | 0.71 to 0.77 s, the migration still there |

Not tested yet: ten full storefronts, with DDEV's web container per worktree. The databases above are what
lazy-tree runs; the web containers are DDEV's own.

### Speed: a new worktree database

Test shop: 150k products, 300k customers, 1M orders, 3M order lines, a 139 MB dump.

| | Time to a ready database | Spread (stdev) |
|---|---|---|
| Without lazy-tree: import the dump per worktree | 20.9 s | |
| lazy-tree 0.1.0 | 2.7 s | |
| Fewer and faster child processes | 0.73 s | 110 ms |
| **With the spare** | **0.199 s** p50, 0.237 s p95 | **23 ms** |
| | **105x faster than an import** | **5x steadier** |

Floor: `docker run` plus `mysqld` starting takes 0.48 s, so starting a server per worktree can never reach 100x.
The spare moves that start out of the way. What is left is nine child processes of 18 to 58 ms each.

### Disk, RAM and I/O per worktree

| | Without lazy-tree | With lazy-tree | Floor |
|---|---|---|---|
| Disk, test shop | 1417 MB | 93 MB (**15x**) | 93 MB: files `mysqld` rewrites on every start |
| Disk, production shop | 14.3 GB | 102 MB (**140x**) | the same files; its data dictionary is 40 MB |
| Disk, Postgres test table | 93 MB full copy | 19 MB | |
| RAM, active MySQL | 56 to 122 MiB (DDEV's `db`) | 87 MiB | a running `mysqld`; 100x less is impossible |
| RAM, idle worktree | 56 to 122 MiB, always on | **0** after `lazy-tree idle`, back in 0.75 s | |
| Reads and writes | named volume | within 7 % | same disk, same speed |
| First write to a table | | 3.5 to 6 s per GB, once | the file is copied into the layer |

Why 93 MB is the floor here: Kiri's VM kernel has ext2/3/4, vfat, fuse and erofs, and nothing that can clone blocks
(no btrfs, no XFS, also not from a privileged container; tested). Docker copies a whole file the first time it is
written, and `mysqld` writes its data dictionary (31 MB), undo logs (2 x 16 MB), temporary tablespace (12 MB),
system tablespace (9 MB, shrunk from 72 MB) and redo log (8 MB, from 16 MB) on every start. On OrbStack (btrfs) the
copy is a block clone instead; not measured yet.

The buffer pool went from 128 MB to 32 MB: within 10 % of the speed, 66 MiB less RAM per worktree, because the seed's
pages are already in the page cache every worktree shares.

### lazy-tree itself

| | |
|---|---|
| Between runs | 0 RAM, 0 CPU: it is a command, not a daemon |
| While it runs | 3.4 MB peak |
| Binary | 1.6 MB (LTO, one codegen unit, stripped) |
| `idle --watch` | one check a minute, asleep in between |

### Versatility

| | lazy-tree 0.1.0 | Now |
|---|---|---|
| Databases and services | MySQL, in DDEV | MySQL, Postgres, Redis, any image with its state in a directory |
| Without DDEV | no | `lazy-tree up` |
| In DDEV | MySQL only | any service, replacing DDEV's own `db`, `redis` and others |
| Per-worktree domains | Shopware and Magento only | any file, any SQL, any database (`[domains]`) |
| Idle worktrees | keep running | stopped, started on demand |
| Linux | glibc 2.39 and newer | any distribution (static binary) |

### Not touched

The 696 checks of the bash plugin lazy-tree replaces were not changed for any of this. They now run as Rust tests,
in 8 s, on macOS and Linux on every push.

## Install

```sh
brew install WilliamThogersen/tap/lazy-tree
```

Or from source: `cargo install --git https://github.com/WilliamThogersen/lazy-tree`.

### Let an agent set it up

Paste this into Claude Code, Codex, Cursor or any other coding agent, in the project's repo:

```text
Set up lazy-tree in this repo so many git worktrees of it can run at once.
1. Install it: brew install WilliamThogersen/tap/lazy-tree
   (or: cargo install --git https://github.com/WilliamThogersen/lazy-tree).
2. Run `lazy-tree init` at the repo root. It writes .lazy-tree.toml and a lazy-tree
   section in AGENTS.md, which CLAUDE.md imports.
3. Fit .lazy-tree.toml to this project: dependency dirs and lockfiles, env and media
   files, database mode and dump image, services, per-worktree domains. Every key is in
   https://github.com/WilliamThogersen/lazy-tree/blob/main/docs/config.md
4. Run `lazy-tree doctor`, then make a test worktree, run `lazy-tree up` in it and check
   `lazy-tree status`. Remove the test worktree and run `lazy-tree prune --apply`.
5. If you are Claude Code: claude plugin marketplace add WilliamThogersen/lazy-tree
   and claude plugin install lazy-tree@lazy-tree
6. Show me the diff of .lazy-tree.toml, AGENTS.md and CLAUDE.md before committing.
```

### How agents know about it

`lazy-tree init` writes a short guide into the repo's `AGENTS.md` and adds `@AGENTS.md` to
`CLAUDE.md`. Codex, Cursor, Copilot and others read `AGENTS.md`; Claude Code reads
`CLAUDE.md`. Every agent that opens the repo then knows to run `lazy-tree up` in a new
worktree, to use `lazy-tree db` for the database, and to switch to its own database
before a migration. `lazy-tree agents` prints the guide and `lazy-tree agents --write`
refreshes it. Every command also explains itself in `lazy-tree --help`.

## Use

Commit one file at the repo root, `.lazy-tree.toml`:

```toml
[deps]
share = true
dirs = ["vendor:composer.lock", "node_modules:package-lock.json"]

[files]
copy = [".env.local"]
link = ["public/media"]

[db]
mode = "image"
env_file = ".env.local"
env_style = "url"

[image]
source = "registry.example.com/shop:db-mydumper"
schema_only = ["order*", "cart", "log_entry", "messenger_messages"]
```

Then, in any worktree:

```sh
lazy-tree ddev apply      # what the Claude Code hook runs before every ddev start
ddev start
```

<p align="center"><img src="docs/media/db.gif" alt="A migration in one worktree, a fresh database in another" width="820"></p>

| Command | Does |
|---|---|
| `lazy-tree init` | Write `.lazy-tree.toml`, or convert a `ddev-worktree-optimizer` config |
| `lazy-tree up` | Prepare a checkout: deps, files and services. In a DDEV project also name, hostnames and database |
| `lazy-tree ddev apply [--db-mode M]` | The same, with a one-off database mode; what the Claude Code hook runs |
| `lazy-tree status [--json]` | Every checkout with its database, state and port |
| `lazy-tree db cli\|dump\|import\|reclone\|reseed\|port` | The checkout's database |
| `lazy-tree service up\|stop\|rm\|reclone\|seed\|list [name]` | The checkout's `[[service]]` containers, any image |
| `lazy-tree idle [--minutes 20] [--apply] [--watch]` | Stop databases and services nobody uses; they start again on demand |
| `lazy-tree prune [--apply]` | What removed worktrees left behind: containers, volumes, seeds, store entries |
| `lazy-tree measure`, `lazy-tree doctor` | Sizes, copy-on-write support, the best mode for this machine |

Every key is documented in [`docs/config.md`](docs/config.md).

### Database modes

| Mode | Each linked worktree gets | Extra disk | A migration |
|---|---|---|---|
| `image` | its own `mysqld` on the shared seed image | only what it changes | stays in the worktree |
| `primary-ddev` | the primary checkout's own DDEV database | none | hits every worktree |
| `clone` | a copy-on-write clone of the primary's volume | only what it changes, with reflinks | stays in the worktree |
| `isolated`, `primary` | a database in one shared container | full copy, or none | private, or shared |
| `off` | DDEV's own database container | full copy | stays in the worktree |

## Examples

The same file drives every kind of project. The numbers are measured on Kiri.

### Plain Postgres, no DDEV

```toml
enabled = true

[[service]]
name = "pg"
image = "postgres:16"
data = "/lazy-tree/data"
port = 5432
env = { POSTGRES_USER = "app", POSTGRES_PASSWORD = "app", POSTGRES_DB = "app", PGDATA = "/lazy-tree/data" }
ready = ["pg_isready", "-U", "app", "-h", "127.0.0.1"]
seed_files = ["db/seed.sql"]
seed = [["psql", "-U", "app", "-d", "app", "-v", "ON_ERROR_STOP=1", "-f", "/lazy-tree/seed/seed.sql"]]
export = { DATABASE_URL = "postgres://app:app@127.0.0.1:{{host_port}}/app" }
```

```sh
cd ../feature-a && lazy-tree service up    # seed built in 2 s the first time
cd ../feature-b && lazy-tree service up    # 0.3 s, 19 MB of disk, 32 MiB of RAM
```

`.env` in each worktree now has its own `DATABASE_URL`. An `ALTER TABLE` in `feature-a` is not seen in `feature-b`.

### Add Redis with a warm cache

```toml
[[service]]
name = "cache"
image = "redis:7"
data = "/lazy-tree/data"
port = 6379
command = ["sh", "-c", "mkdir -p /lazy-tree/data && exec redis-server --dir /lazy-tree/data --save 60 1"]
ready = ["redis-cli", "ping"]
seed = [["sh", "-c", "seq 1 100000 | sed 's/.*/SET product:& value-&/' | redis-cli --pipe && redis-cli SAVE"]]
export = { REDIS_URL = "redis://127.0.0.1:{{host_port}}" }
```

Every worktree starts with the same 100,000 keys and about 17 MiB of RAM, and writes stay in that worktree.

### The same Postgres inside DDEV

Add two keys and DDEV's web container uses the worktree's own Postgres instead of DDEV's `db`:

```toml
ddev_replaces = ["db"]
web_env = { DATABASE_URL = "postgres://app:app@{{host}}:{{port}}/app" }
```

`lazy-tree ddev apply` (or the hook, before `ddev start`) switches `db` off in the worktree, puts `DATABASE_URL` in
the web container's environment and starts the service on DDEV's network. The worktree then runs one DDEV container,
`web`, plus a database that costs what it changes.

### A DDEV shop with a production-sized MySQL

The `[image]` example under [Use](#use): the seed comes from the shop's mydumper image, orders, carts and logs come
along as empty tables, and DDEV's web container in each worktree is pointed at the worktree's own database.

### Each worktree on its own domain, in files and the database

```toml
[domains]
files = [".env.local"]
sql = ["UPDATE domain SET url = REPLACE(url, '{{from}}', '{{to}}')"]
service = "pg"
exec = ["psql", "-U", "app", "-d", "app", "-c"]
```

Tested with DDEV, a PHP page and the Postgres service above, in two worktrees:

```text
$ curl https://domdemo-feature-a.ddev.site/      200
host=domdemo-feature-a.ddev.site
env=https://domdemo-feature-a.ddev.site
db=https://domdemo-feature-a.ddev.site/ https://domdemo-feature-a.ddev.site/ https://other.example/

$ curl https://domdemo-feature-b.ddev.site/      200
host=domdemo-feature-b.ddev.site
env=https://domdemo-feature-b.ddev.site
db=https://domdemo-feature-b.ddev.site/ https://domdemo-feature-b.ddev.site/ https://other.example/
```

Both of the primary's domains (`domdemo.ddev.site`, `domdemo.dk`) moved, `other.example` did not, the primary's database and
files are untouched, and a second run changes nothing. Without DDEV, `hosts` gives the pairs:
`hosts = { "shop.test" = "{{slug}}.shop.test" }`.

### Ten agents, four at a time

```sh
lazy-tree idle --minutes 20 --watch &    # stop databases nobody has touched for 20 minutes
```

A stopped worktree keeps its data and costs no RAM or CPU. The next `ddev start` or `lazy-tree service up` brings it
back in about 0.75 s (MySQL) or 0.2 s (Postgres).

## Cleaning up after itself

Nothing a worktree starts is left running or left behind, at four levels:

| When | What runs | What happens |
|---|---|---|
| An agent's Claude Code session ends | the plugin's `SessionEnd` hook: `lazy-tree down` | The worktree's databases, services and DDEV project stop. Data is kept, and the next `lazy-tree up` or `ddev start` brings it back. |
| Nobody has touched a worktree for 20 minutes | `lazy-tree idle --watch --apply` | Its containers stop. |
| A worktree is done | `lazy-tree rm --worktree` | Its containers, volumes and DDEV project are removed, then the checkout. A checkout with uncommitted changes, and the primary, are refused. |
| A worktree was deleted some other way | `lazy-tree prune --apply`, every hour with `--prune` | Containers, volumes, DDEV projects, store entries, redis pairs, vhosts, search indices and seed images nothing uses any more are removed. |

One command keeps the last two running in the background, and starts them again at login:

```sh
brew services start lazy-tree    # lazy-tree idle --watch --apply --prune
```

The agent guide that `lazy-tree init` writes into `AGENTS.md` tells agents to run `lazy-tree down` when they pause and
`lazy-tree rm --worktree` when their work is merged.

## With AI agents

The bundled Claude Code plugin (`plugin/`) runs `lazy-tree hook` before every `ddev start`, `ddev restart` and
`ddev config` an agent runs, so a fresh worktree is ready without anyone remembering a setup step. When the session
ends, it stops the worktree again. Its skill tells
agents to move to `image` before a migration, so a schema change never lands in a database other worktrees use.

```sh
claude plugin marketplace add WilliamThogersen/lazy-tree
claude plugin install lazy-tree@lazy-tree
```

## Built to a standard

- **No surprises.** Every child process has a timeout, and everything read from outside has a size cap.
- **Proven rules.** NASA/JPL's "Power of 10", read for a CLI. See [`docs/code-rules.md`](docs/code-rules.md).
- **Strict lints.** `clippy::pedantic` with zero warnings, no `unsafe`, no `unwrap`, no recursion, and no function
  longer than 60 lines.
- **Measured against the floor.** Every claim above comes with the script that repeats it, in `bench/`.
- **A behaviour contract.** The 696 checks of the bash plugin it replaces, ported to Rust, run on every push,
  alongside the Rust unit tests.

## License

MIT
