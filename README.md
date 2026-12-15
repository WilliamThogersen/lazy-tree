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

## Why

A git worktree is a second checkout of the code. Everything else (`vendor/`, `node_modules/`, the database,
`.env.local`, media) knows nothing about git, so every tool copies it. On a production Shopware 6 shop that looks like
this:

| Per extra worktree | Without lazy-tree | With lazy-tree |
|---|---|---|
| Database on disk | 14.3 GB (488 tables) | **about 113 MB** of changed pages, on a shared 0.38 GB seed |
| Time to a working database | a full import | **under 4 s** |
| Database RAM, idle | a full DDEV `db` container | **about 128 MB**, 0.3 % CPU |
| `vendor/`, `node_modules/` | full copy per checkout | **one copy per lockfile**, cloned copy-on-write |
| DDEV name and URLs | collide with the primary | `shop-feature-a.ddev.site`, one per storefront domain |

Measured on Kiri (Docker on macOS) with MySQL 8.0. The seed was built from the shop's mydumper image in 23 s.
Since then a worktree database is ready in about 0.2 s with `spare = true` (105x faster than a full import), and
uses about 87 MiB of RAM, or none once `lazy-tree idle` has stopped it. How close that is to the floor,
and reads and writes against plain Docker: [`docs/benchmarks.md`](docs/benchmarks.md).

## How

<p align="center"><img src="docs/media/how.svg" alt="seed image, copy-on-write layers per worktree" width="760"></p>

1. **Seed once.** lazy-tree loads the project's dump into a scratch server. Orders, carts, logs and queues come
   along as structure only. The server shuts down cleanly and its datadir is frozen as a Docker image.
2. **Layer per worktree.** Each worktree runs its own `mysqld` on that image. Docker's copy-on-write layer holds
   only what the worktree changes. Migrations and test orders stay in their worktree.
3. **Share the rest.** Dependencies are stored once per lockfile hash and cloned copy-on-write into each checkout.
   Media is linked. The primary's redis, RabbitMQ and search are shared, with a database pair, a vhost or an index
   prefix per worktree.

The layer trick works on every Docker runtime, because it only needs image layers. It does not need reflinks, btrfs
or a privileged container: Kiri, OrbStack, Docker Desktop, Linux and WSL2 all work.

## Install

```sh
brew install WilliamThogersen/tap/lazy-tree
```

Or from source: `cargo install --git https://github.com/WilliamThogersen/lazy-tree`.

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

### Ten agents, four at a time

```sh
lazy-tree idle --minutes 20 --watch &    # stop databases nobody has touched for 20 minutes
```

A stopped worktree keeps its data and costs no RAM or CPU. The next `ddev start` or `lazy-tree service up` brings it
back in about 0.2 s.

## With AI agents

The bundled Claude Code plugin (`plugin/`) runs `lazy-tree hook` before every `ddev start`, `ddev restart` and
`ddev config` an agent runs, so a fresh worktree is ready without anyone remembering a setup step. Its skill tells
agents to move to `image` before a migration, so a schema change never lands in a database other worktrees use.

## Built to a standard

- **No surprises.** Every child process has a timeout, and everything read from outside has a size cap.
- **Proven rules.** NASA/JPL's "Power of 10", read for a CLI. See [`docs/code-rules.md`](docs/code-rules.md).
- **Strict lints.** `clippy::pedantic` with zero warnings, no `unsafe`, no `unwrap`, no recursion, and no function
  longer than 60 lines.
- **Measured against the floor.** Start time, disk, RAM and I/O next to what Docker and MySQL allow at minimum, with
  the scripts to repeat it. See [`docs/benchmarks.md`](docs/benchmarks.md).
- **A behaviour contract.** 696 checks from the bash plugin it replaces run against the binary on every push,
  alongside the Rust unit tests.

## License

MIT
