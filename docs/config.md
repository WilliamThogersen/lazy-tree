# `.lazy-tree.toml`

One file at the root of the repo controls everything lazy-tree does for it. A repo
without it (and without the legacy `.ddev/worktree-optimizer.env`) is left alone,
except that a linked worktree still gets its own DDEV project name and hostnames.

A worktree reads its own copy of the file. When it has none, it reads the primary
checkout's. Unknown keys are an error, so a typo never passes silently.

`lazy-tree init` writes a starter file. In a repo that still has
`.ddev/worktree-optimizer.env`, `init` converts that file instead.

## Example: Shopware with its own database per worktree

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
schema_only = ["order*", "customer*", "!customer_group*", "cart", "log_entry", "enqueue", "messenger_messages"]
```

## `[deps]`

| Key | Default | Meaning |
|---|---|---|
| `share` | `false` | Share one copy of each dependency dir per lockfile hash, cloned copy-on-write into every checkout |
| `dirs` | `[]` | `"<dir>:<lockfile>"` pairs, e.g. `"vendor:composer.lock"` |
| `mount` | `false` | Bind-mount the checkout's own dirs and keep Mutagen off them, without the store |
| `mount_dirs` | `["vendor", "node_modules"]` | Dirs for `mount` |
| `upload_dirs` | `[]` | Replaces the repo's `upload_dirs` in the worktree's DDEV config |

## `[files]`

| Key | Default | Meaning |
|---|---|---|
| `copy` | `[]` | Gitignored files copied from the primary when missing, never overwritten |
| `clone` | Shopware: `public/theme public/bundles public/css public/js public/fonts`; others: none | Build output cloned copy-on-write when the worktree's dir is missing or holds only placeholders. `[]` turns it off |
| `link` | `[]` | Dirs replaced by a symlink to the primary's (shared media) |
| `mount` | `public/theme` for Shopware in `primary-ddev`, else none | Dirs bind-mounted from the primary into the worktree's web container |

## `[db]`

| Key | Default | Meaning |
|---|---|---|
| `mode` | `off` | `off`, `isolated`, `primary`, `primary-ddev`, `clone` or `image` (see below) |
| `container` | depends on mode | Database container to use |
| `name` | `db` | Database inside the container (`primary-ddev`) |
| `env_file` | `.env` (Shopware: `.env.local`) | File the credentials are written to |
| `env_style` | `laravel` (Shopware: `url`) | `url` writes `DATABASE_URL`; `laravel` writes `DB_HOST`, `DB_DATABASE` and the rest |
| `schema_only` | `[]` | `clone` only: tables that keep their structure but no rows. A leading `!` takes matches back out |
| `seed_max_age` | `7d` | `clone` only: age after which the seed is rebuilt |
| `full_copy` | `false` | `clone` only: allow a full copy when the volume cannot be cloned copy-on-write |
| `image`, `user`, `password` | DDEV's MySQL 8.0 image, `db`, `db` | Shared container settings (`isolated`, `primary`) |
| `phpmyadmin`, `phpmyadmin_image`, `phpmyadmin_port` | off, official image, `8136` | phpMyAdmin for the shared container |

### Database modes

| Mode | What each linked worktree gets | Extra disk | Migrations |
|---|---|---|---|
| `off` | DDEV's own database container | full copy each | private |
| `isolated` | its own database in one shared container | full copy each | private |
| `primary` | the primary's database, in one shared container | none | hit everyone |
| `primary-ddev` | the primary checkout's own DDEV database | none | hit everyone |
| `clone` | DDEV's own database on a copy-on-write clone of the primary's volume | the pages it changes | private |
| `image` | its own container on a seed image built from a dump | the pages it changes | private |

`image` is new in lazy-tree. It does not need the primary to be running, and it does
not depend on the filesystem supporting reflinks. It works the same on Kiri,
OrbStack, Docker Desktop, Linux and WSL2, because the seed is an ordinary image
layer.

## `[image]` (mode `image`)

| Key | Default | Meaning |
|---|---|---|
| `source` | required | Image holding a mydumper dump |
| `source_dir` | the image's declared volume | Where the dump lives in `source` |
| `engine` | `mirror.gcr.io/library/mysql:8.0` | Server image for the seed and every worktree |
| `loader` | `mydumper/mydumper:latest` | Image that runs `myloader` |
| `name`, `user`, `password` | `db` | Database and credentials in the seed |
| `buffer_pool` | `32M` | InnoDB buffer pool per worktree. Reads of the seed are served from the page cache all worktrees share, so a bigger pool mostly duplicates it (see `docs/benchmarks.md`) |
| `cpus` | `"2"` | CPU limit per worktree database |
| `schema_only` | `[]` | Tables loaded without rows. `*` wildcards; a leading `!` takes matches back out |
| `skip_data_file` | none | Repo file with one table pattern per line, added to `schema_only` |
| `post_seed` | `[]` | SQL statements run once on the seed |
| `post_seed_files` | `[]` | Repo SQL files run once on the seed, e.g. local domains |
| `loader_args` | `["--skip-triggers", "--skip-post"]` | Extra `myloader` arguments |
| `load_timeout_minutes` | `90` | The load is stopped after this long |
| `spare` | `false` | Keep one ready database per seed. A new worktree takes it over in about 0.2 s instead of starting `mysqld`, and a new spare starts at once. Costs one idle database (about 87 MiB) per seed |

The seed is rebuilt only when its inputs change: the source image, this section,
the skip file or the post-seed files.

## `[[service]]` (any Docker image)

One block per stateful container: Postgres, Redis, OpenSearch, MariaDB, MinIO and so on. lazy-tree runs the image
once, fills it with the `seed` steps, stops it and commits the result as `lazy-tree/<repo>-<name>-seed:<hash>`. Every
linked worktree then runs its own container on that image, and Docker's copy-on-write layer holds only what the
worktree changes. Works with or without DDEV.

| Key | Default | Meaning |
|---|---|---|
| `name` | required | Lowercase letters, digits and dashes. The container is `lt-<repo>-<worktree>-<name>` |
| `image` | required | The server image |
| `data` | required | Where the server keeps its state. Must be outside every `VOLUME` the image declares, or each worktree would get a full copy; lazy-tree refuses that with an explanation. Point the server at it, e.g. `PGDATA` |
| `port` | none | Container port published on `127.0.0.1` with a free host port |
| `env` | `{}` | Container environment |
| `command` | the image's | Container command |
| `ready` | running | Command run in the container until it exits 0 |
| `seed_files` | `[]` | Repo files copied to `/lazy-tree/seed/` for the seed steps |
| `seed_from` | none | `{ image, path }`: a directory copied out of another image to `/lazy-tree/seed/from`, e.g. a dump image |
| `seed` | `[]` | Commands run in the container, in order, to fill it. `/lazy-tree/seed` is removed before the commit |
| `export` | `{}` | Env vars written to `env_file`. `{{host}}` is the container name (for other containers on `ddev_default`), `{{port}}` the container port, `{{host_port}}` the published port on `127.0.0.1` |
| `env_file` | `db.env_file`, else `.env` | Where `export` goes |
| `web_env` | `{}` | DDEV only: set in the worktree's web container through `web_environment`. Real env vars win over `.env` in Symfony and Laravel, so DDEV's own `.env` handling cannot undo them. Use `{{host}}:{{port}}` here |
| `ddev_replaces` | `[]` | DDEV only: DDEV services this one takes over in a worktree, such as `["db"]` or `["redis"]`. They are switched off there; `db` also turns off DDEV's settings management |
| `mode` | `layer` | `layer` or `off` |
| `cpus`, `memory` | `"2"`, none | Docker limits per worktree |
| `ready_timeout_secs` | `120` | |
| `seed_timeout_minutes` | `60` | Per seed step |

The seed is rebuilt only when its recipe changes: the image, `data`, `env`, `command`, the seed steps, the
`seed_from` image or a seed file. `lazy-tree ddev apply` starts every `layer` service in a linked worktree;
`lazy-tree service up|stop|rm|reclone|seed|list [name]` works in any checkout.

### Idle stop

`lazy-tree idle --minutes 20 --apply` stops lazy-tree containers whose network and disk counters have not moved and
whose worktree's git index has not changed for that long. Their data stays in the container. `--watch` checks every
minute. `lazy-tree service up`, `lazy-tree ddev apply` and so `ddev start` through the hook start them again in well
under a second (0.75 s for a shop database, 0.2 s for Postgres), and rewrite `export`, because the host port can change.

`--prune` (with `--watch --apply`) also runs `lazy-tree prune --apply` every hour, so what a deleted worktree left
behind is removed without anyone asking. `brew services start lazy-tree` runs exactly that in the background.

### Stopping and removing one worktree

- `lazy-tree down [dir]` stops the checkout's lazy-tree containers (label `lazy-tree.worktree`, the image-mode and
  clone-mode database) and its DDEV project. Data is kept.
- `lazy-tree rm [dir]` removes them with their volumes and deletes the DDEV project. `--worktree` then runs
  `git worktree remove`, which refuses uncommitted or untracked changes. The primary checkout is always refused.
- The Claude Code plugin runs `lazy-tree down` when a session whose working directory is a linked worktree ends,
  except after `/clear`.

## `[domains]` (a worktree's own hostnames, anywhere)

Every linked worktree answers on its own hostnames: with DDEV `<project>-<slug>.ddev.site` and one per storefront
domain, or the ones `hosts` gives. `[domains]` puts those hostnames where the project keeps its URLs: in files and in
the worktree's own database. It works for any project, with or without DDEV. Shopware's `sales_channel_domain` and
Magento's base URLs are already handled without it.

```toml
[domains]
hosts = { "api.shop.test" = "api-{{slug}}.shop.test" }
files = [".env.local", "config/packages/local.yaml"]
sql = ["UPDATE core_config_data SET value = REPLACE(value, '{{from}}', '{{to}}') WHERE path LIKE 'web/%'"]
```

| Key | Default | Meaning |
|---|---|---|
| `hosts` | DDEV's map | Extra pairs, primary host to worktree host. `{{slug}}` is the worktree's slug, `{{project}}` its project name. They add to, and win over, the pairs DDEV's `additional_hostnames` and `additional_fqdns` give |
| `files` | `[]` | Files in the worktree where every primary host becomes the worktree's host. Only whole hostnames are replaced: `cdn.shop.test` and `shop.test.example` stay when `shop.test` moves. Files tracked by git are skipped with a warning, because the change would be committed; use an ignored file such as `.env.local` |
| `sql` | `[]` | Statements run once per host pair, with `{{from}}` and `{{to}}`, in the worktree's own database: the `image` database in DDEV, or the service below |
| `service` | none | Run `sql` in this `[[service]]` instead, for Postgres, a second MySQL or anything with a shell |
| `exec` | none | With `service`: the command that takes the sql as its last argument, such as `["psql", "-U", "app", "-d", "app", "-c"]` |

What lazy-tree guarantees:

- **Runs once per database.** The sql runs again only when the container is new (a reclone) or the statements
  change. Files are rewritten on every run, and a second run finds nothing left to replace.
- **Never in a shared database.** With `primary-ddev`, `primary`, `isolated` or `clone`, `sql` is skipped with a
  warning: one worktree's hostnames would land in a database others use, or the database is not running yet.
- **Only hostnames go into sql.** Every `{{from}}` and `{{to}}` is checked to be letters, digits, dots and dashes.
- **The primary checkout is never changed.**

## `[services]`

| Key | Default | Meaning |
|---|---|---|
| `share_redis` | `auto` | Use the primary's redis with a free pair of database numbers |
| `redis_databases` | `16` | Database numbers the primary's redis has |
| `share_rabbitmq` | `auto` | Use the primary's rabbitmq with an own vhost |
| `search` | `auto` | `off` keeps the worktree's own search service |
| `reset_ports` | `true` | Drop fixed host ports of add-ons in linked worktrees |
| `magento_reindex` | `["catalogsearch_fulltext"]` | Indexers reindexed once per fresh Magento database |

## `[store]`

| Key | Default | Meaning |
|---|---|---|
| `root` | `~/.cache/ddev-worktree-deps` | Where shared dependency dirs live. `~` is expanded |

## Agent guide

`lazy-tree init` also writes the section `## Worktrees with lazy-tree` (the text of
`docs/agents.md`) into `AGENTS.md` and adds `@AGENTS.md` to `CLAUDE.md`, creating either
file when it is missing. Only that section is replaced on a later run.
`lazy-tree agents --write` refreshes it; `lazy-tree agents` prints it.

## Machine-level settings

These are environment variables, not repo settings, because they decide what one
machine keeps:

| Variable | Meaning |
|---|---|
| `WTO_PRUNE_DOMAINS`, `WTO_PRUNE_REDIS`, `WTO_PRUNE_SEARCH`, `WTO_PRUNE_THEMES`, `WTO_PRUNE_VOLUMES`, `WTO_PRUNE_PROJECTS`, `WTO_PRUNE_SEEDS`, `LAZY_TREE_PRUNE_IMAGE_DBS` | `0` turns that prune pass off |
| `WTO_PRUNE_KEEP_PROJECTS` | DDEV projects whose volumes prune never touches |
| `WTO_LOCK_WAIT` | Seconds to wait for a store or project-list lock (default 120) |
| `WTO_DDEV_PROJECT_LIST` | DDEV's project list, for tests |
| `LAZY_TREE_QUIET` or `WTO_QUIET` | `1` hides progress messages |
| `LAZY_TREE_FOREIGN_MARKERS` | Colon-separated files, relative to the checkout, that mark a checkout another worktree tool manages. lazy-tree leaves such a checkout alone, as it does one with a `.lazy-tree-ignore` file |
| `LAZY_TREE_FORCE` | `1` lets `lazy-tree db import/copy/drop` touch a database every worktree shares |
