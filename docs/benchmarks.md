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
- The production shop with the tuned defaults. The README's shop numbers predate this pass.
