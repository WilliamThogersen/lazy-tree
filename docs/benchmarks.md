# Benchmarks

What a worktree database costs, how close that is to the floor, and where the floor comes from. Every number here
can be reproduced with the two scripts in `bench/`.

- Machine: Apple Silicon Mac, Kiri (Docker in a Linux VM, overlayfs on ext4), MySQL 8.0.46.
- Data: a synthetic shop dump of 139 MB compressed. 150k products, 300k customers, 1M orders, 3M order lines, 200k
  carts and 1.5M log entries. Orders, carts and logs are `schema_only`, so the seed datadir is about 300 MB.
- Five worktrees on one seed, with the defaults lazy-tree ships.

```sh
bench/bench.sh <primary checkout> 5
bench/io.sh lazy-tree/<project>-seed:<tag> 3000
```

## Results

| | Measured | Floor | Gap |
|---|---|---|---|
| New worktree database, `lazy-tree ddev apply` | **0.68 to 0.82 s** | 0.48 s: `docker run` of the seed until `mysqld` answers | about 0.2 s for container checks, grants and the env file |
| Disk per worktree | **93 MB** | 93 MB: files `mysqld` writes when it starts (below) | none |
| RAM per worktree, idle | **86 to 88 MiB** | 85 MiB: the same `mysqld` with a 5 MB buffer pool | 2 MiB |
| Reads and writes, steady state | **within 7 %** of a named volume | a named volume, what DDEV uses | run-to-run noise |
| Seed build | 10 s | | once per dump or config change |

Five worktrees together: 463 MB of disk and 432 MiB of RAM, against five full copies of the database.

## Where the time went

`ddev apply` took 2.7 s before this pass. A trace of every child process found the waste, and fixing it brought the
run to about 0.73 s:

- Readiness was polled once a second. It is now polled every 100 ms, with the same overall limit.
- `git rev-parse` ran 32 times with the same few questions. Answers are cached for the run, so it runs 7 times.
- `ddev list -j` took about 350 ms to read `~/.ddev/project_list.yaml`. lazy-tree reads the file itself and starts
  `ddev` only when a name has to be released.
- Each child process was checked every 20 ms. Checks now start at 1 ms and double up to 20 ms.

What is left is the container start and `mysqld` coming up, which no tool around Docker can skip.

## Where the disk goes

A worktree that has not written a single row still has these files in its own layer, because `mysqld` writes them on
every start:

| File | Size | Can it shrink? |
|---|---|---|
| `mysql.ibd` (data dictionary) | 31 MB | No. Written on start, fixed by the server. |
| `undo_001`, `undo_002` | 2 x 16 MB | No. MySQL 8.0 creates undo tablespaces at 16 MB. |
| `ibtmp1` | 12 MB | No. 12 MB is the smallest temporary tablespace MySQL accepts. |
| `ibdata1` | 9 MB | Already shrunk from 72 MB. The seed is built with `innodb_data_file_path=ibdata1:5M:autoextend` and a 1 MB growth step. 5 MB is the minimum. |
| Redo log | 8 MB | Already shrunk from 16 MB. The seed is frozen with an 8 MB redo log, so a worktree does not resize it. |

Everything else a worktree writes is its own data: the tables it changes.

## Reads and writes

Steady state is the same as plain Docker, because writes land in the container's own layer, which is a normal
directory on the same disk as a volume.

| Three runs, ms | Image layer (lazy-tree) | Named volume |
|---|---|---|
| Cold scan of 1.3M rows | 205, 132, 121 | 112, 89, 90 |
| Warm scan | 92, 89, 77 | 86, 87, 84 |
| 9000 statements, first writes | 1750, 1116, 1078 | 1038, 1023, 1017 |
| 9000 statements, next writes | 1056, 1002, 988 | 1049, 937, 987 |

The one cost is the first write to a table. overlayfs copies a file into the container's layer the first time it is
written, the whole `.ibd` file at once. On ext4 that runs at about 3.5 to 6 s per GB, once per table per worktree.

- Tables that take the most writes (orders, carts, logs, queues) are `schema_only`, so they are nearly empty in the
  seed and copy in milliseconds.
- A migration that rewrites a large table pays the copy once, and then rewrites the table anyway.
- On btrfs (OrbStack) and XFS with reflink, overlayfs clones the file instead of copying it, so the first write is as
  fast as the next.

## Buffer pool

Seed pages a worktree reads come from the page cache of the VM, which every worktree shares. A large private buffer
pool mostly holds a second copy of the same pages.

| Buffer pool | 9000 mixed statements | RAM after |
|---|---|---|
| 128 MB | 999 ms | 185 MiB |
| 32 MB (default) | 1098 ms | 119 MiB |
| 16 MB | 1041 ms | 104 MiB |
| 5 MB | 1327 ms | 90 MiB |

32 MB is the default: within 10 % of 128 MB, and 66 MiB less per worktree under load. Set `[image] buffer_pool` in
`.lazy-tree.toml` for a worktree that runs heavy reports.

## Not measured yet

- OrbStack and Docker Desktop. The scripts run there unchanged.
- The production shop with the tuned defaults. The shop numbers below predate this pass.

## The 100x pass

The goal was 100x faster, leaner, more consistent and more versatile, with the tests untouched and every number timed
before and after. Where 100x is impossible, the floor is shown instead. Same machine and data as above;
`bench/consistency.sh` measures the spread.

### New worktree database

| | Time to a ready database | Spread |
|---|---|---|
| Without lazy-tree: a full import of the dump per worktree | 20.9 s, 1417 MB | |
| lazy-tree 0.1.0 | 2.7 s | |
| After the first pass (above) | 0.68 to 0.82 s | |
| **Now, with `[image] spare = true`** | **p50 199 ms, p95 237 ms** over 20 new worktrees | **stdev 23 ms** |

**105x faster than a full import**, and 14x faster than 0.1.0.

`docker run` plus `mysqld` starting is 0.48 s, which no tool can beat by starting a server. So lazy-tree starts it
earlier instead: with `spare = true` one ready server per seed waits, and a new worktree takes it over with
`docker rename` (18 ms). A new spare starts at the same time, while the readiness probe runs. What is left is nine
child processes: two `git`, five `docker` and one `mysql` probe, 18 to 58 ms each.

Reclone (`--reclone-db`, 20 runs):

| | p50 | p95 | stdev |
|---|---|---|---|
| No spare | 840 ms | 1029 ms | 110 ms |
| Spare, trimmed calls | **379 ms** | **437 ms** | **44 ms** |

Two `git rev-parse` calls cover what took five, and on a spare takeover the seed image, network and spare existence
checks are skipped, because the spare proves all three.

### Disk

| | Per worktree |
|---|---|
| Full copy, production Shopware shop | 14.3 GB |
| lazy-tree | 93 MB, **154x less** |
| Full copy, the synthetic shop | 1417 MB |
| lazy-tree | 93 MB, 15x less |

The floor on Kiri is per file, not per block. Its VM kernel supports ext2, ext3, ext4, vfat, fuse and erofs only:
no btrfs and no XFS, even from a privileged container (tested), so a reflink copy is impossible. The 93 MB are files
`mysqld` rewrites on every start (see above). On OrbStack (btrfs) overlayfs clones blocks instead, so the same layer
should cost a fraction of that; not measured yet.

### RAM and CPU

| | RAM |
|---|---|
| DDEV's own `db` container, measured idle on this machine | 56 to 122 MiB |
| A lazy-tree worktree database | about 87 MiB |
| A worktree database after `lazy-tree idle --apply` | **0**, back in 0.75 s (MySQL) |
| The spare | about 87 MiB, one per seed, only with `spare = true` |
| `lazy-tree` itself while it runs | 3.4 MB peak, gone when it exits |
| `lazy-tree` itself between runs | 0: it is a command, not a daemon |

A running `mysqld` is the floor for a database that is in use, so 100x less RAM per active database is impossible.
The win is not running the ones nobody uses.

The release binary is built with LTO, one codegen unit, `panic = "abort"` and stripped symbols: 1.6 MB instead of
2.8 MB, 2.4 MB resident for `--version`.

### Versatility

| | Before today | Now |
|---|---|---|
| Databases | MySQL in DDEV | MySQL, Postgres, Redis, any image with its state in a directory |
| Without DDEV | no | `lazy-tree up` with `[[service]]` |
| In DDEV | db only | any service, replacing DDEV's own `db`, `redis` and others, wired into the web container |
| Idle worktrees | keep running | stopped by `lazy-tree idle`, started on demand |
| Linux | glibc 2.39 and newer | any distribution (static musl binary) |

Measured: Postgres 19 MB (a full copy is 93 MB) and 32 MiB per worktree, ready in 0.3 s; Redis with 100,000 seeded keys, 17 MiB; a DDEV
worktree running only `web` against a lazy-tree Postgres.

## Where 199 ms goes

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

## A production Shopware 6 shop

488 tables.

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
