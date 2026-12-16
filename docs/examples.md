# Examples

`.lazy-tree.toml` for different kinds of projects. Every key is in [`config.md`](config.md). The numbers are measured
on Kiri.

## Plain Postgres, no DDEV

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

## Add Redis with a warm cache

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

## The same Postgres inside DDEV

Add two keys and DDEV's web container uses the worktree's own Postgres instead of DDEV's `db`:

```toml
ddev_replaces = ["db"]
web_env = { DATABASE_URL = "postgres://app:app@{{host}}:{{port}}/app" }
```

`lazy-tree ddev apply` (or the hook, before `ddev start`) switches `db` off in the worktree, puts `DATABASE_URL` in
the web container's environment and starts the service on DDEV's network. The worktree then runs one DDEV container,
`web`, plus a database that costs what it changes.

## A DDEV shop with a production-sized MySQL

The `[image]` example in the [README](../README.md#configure): the seed comes from the shop's
mydumper image, orders, carts and logs come along as empty tables, and DDEV's web container in each worktree is pointed at the worktree's own database.

## Each worktree on its own domain, in files and the database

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

## Ten agents, four at a time

```sh
lazy-tree idle --minutes 20 --watch --apply &    # stop databases nobody has touched for 20 minutes
```

A stopped worktree keeps its data and costs no RAM or CPU. The next `ddev start` or `lazy-tree service up` brings it
back in about 0.75 s (MySQL) or 0.2 s (Postgres).
