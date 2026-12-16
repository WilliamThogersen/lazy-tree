# `.lazy-tree.toml`

One file at the root of the repo says what a worktree shares with the primary checkout and what it gets for itself.
Commit it, so every worktree and every colleague gets the same setup.

- [How the file is read](#how-the-file-is-read)
- [Start here](#start-here)
- [What happens when it runs](#what-happens-when-it-runs)
- Sections: [`[deps]`](#deps), [`[files]`](#files), [`[db]`](#db), [`[image]`](#image), [`[[service]]`](#service),
  [`[domains]`](#domains), [`[services]`](#services), [`[store]`](#store)
- [When a change takes effect](#when-a-change-takes-effect)
- [Stopping and cleaning up](#stopping-and-cleaning-up)
- [Agent guide](#agent-guide)
- [Machine-level settings](#machine-level-settings)
- [Errors and what they mean](#errors-and-what-they-mean)

Two words used throughout: the *primary* is the checkout you cloned, and a *linked worktree* is one made with
`git worktree add`.

## How the file is read

- **Every section is optional.** An empty file is valid and turns lazy-tree on with the defaults below.
- **A worktree reads its own copy.** When it has none, it reads the primary's. The two are never merged, so a branch
  with an old `.lazy-tree.toml` runs with the old settings. Files the config names, such as `skip_data_file`, also come
  from the primary when the branch lacks them.
- **The legacy file comes last.** `.ddev/worktree-optimizer.env` counts only when neither the worktree nor the primary
  has a `.lazy-tree.toml`.
- **Unknown keys are an error.** A typo stops the run with the name of the key.
- **Paths are relative to the repo root**, unless the key says otherwise.
- **No spaces inside list items** in `[deps]`, `[files]`, `[db]` and `[services]`. `"my dir"` is read as two items.
- **`enabled = false`** at the top of the file, above every section, turns the config off. The default is `true`.

Without the file (and without the legacy `.ddev/worktree-optimizer.env`) the primary is left alone. A linked worktree
of a DDEV project still gets its own project name and hostnames. A checkout with a `.lazy-tree-ignore` file is always
left alone.

## Start here

`lazy-tree init` writes a starter file from the lockfiles it finds, and converts `.ddev/worktree-optimizer.env` when
the repo still has one. Then pick the recipe closest to the project.

| The project | Use |
|---|---|
| DDEV, and worktrees never change the schema | `[db] mode = "primary-ddev"`. Nothing is copied |
| DDEV with MySQL, and a dump image exists | `[db] mode = "image"` and [`[image]`](#image) |
| DDEV with MySQL, no dump image, on OrbStack or another disk with reflinks | `[db] mode = "clone"` |
| Postgres, Redis or anything else, with or without DDEV | [`[[service]]`](#service) |
| Only `vendor/` and `node_modules/` | [`[deps]`](#deps) alone |

`lazy-tree doctor` says which database mode fits the machine.

### Laravel on DDEV, sharing the primary's database

```toml
[deps]
share = true
dirs = ["vendor:composer.lock", "node_modules:package-lock.json"]

[files]
copy = [".env"]
link = ["storage/app/public"]

[db]
mode = "primary-ddev"
```

### Shopware with its own database per worktree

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
schema_only = ["order*", "customer*", "!customer_group*", "cart", "log_entry", "enqueue", "messenger_messages"]
post_seed_files = ["db/local.sql"]
spare = true
```

### Postgres without DDEV

```toml
[deps]
share = true
dirs = ["node_modules:pnpm-lock.yaml"]

[files]
copy = [".env"]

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

More, with Redis, DDEV and domains, in [`examples.md`](examples.md).

## What happens when it runs

`lazy-tree up`, `lazy-tree ddev apply` and the Claude Code hook before `ddev start` do the same steps in this order.
Running them again is safe.

| Step | Config | Primary | Linked worktree |
|---|---|---|---|
| 1. DDEV project name and hostnames | none | keeps its own | `<project>-<slug>` |
| 2. Dependency dirs | `[deps]` | yes | yes |
| 3. Files from the primary | `[files]` | no | yes |
| 4. Database and its credentials | `[db]`, `[image]` | only `isolated` and `primary` | yes |
| 5. Shared redis, rabbitmq and search | `[services]` | no | with `primary-ddev`, `clone` or `image` |
| 6. Service containers | `[[service]]` | no | yes |
| 7. Hostnames in files and database | `[domains]` | no | yes |

`<slug>` is the name git gave the worktree, usually its directory name. Steps 1, 4 and 5 need DDEV. Without it,
`db.mode` gives a warning and the database belongs in a `[[service]]`.

<a id="deps"></a>

## `[deps]`

Stores each dependency dir once per lockfile and clones it copy-on-write into every checkout with the same lockfile.

```toml
[deps]
share = true
dirs = ["vendor:composer.lock", "app/node_modules:app/package-lock.json"]
```

| Key | Default | Meaning |
|---|---|---|
| `share` | `false` | Turn the shared store on |
| `dirs` | `[]` | `"<dir>:<lockfile>"` pairs |
| `spare` | `false` | Keep one ready copy per lockfile. A new worktree gets it by rename, and the next copy is made in the background. Costs one extra set of file entries per lockfile, not the file contents |
| `upload_dirs` | `[]` | With `share`: replaces DDEV's `upload_dirs` in the generated config. Empty writes an empty list |
| `mount` | `false` | Without `share`: bind-mount the checkout's own dirs and keep Mutagen off them. DDEV only |
| `mount_dirs` | `["vendor", "node_modules"]` | Dirs for `mount` |

- A dir that already exists in the checkout is never overwritten. A missing one is cloned from the store.
- The store is filled from a checkout that has finished installing the dir for that exact lockfile. If none has, the
  worktree gets an empty dir and the package manager fills it.
- Finished means the file the package manager writes last is there: `autoload.php` for `composer.lock`, and
  `.package-lock.json` (npm 7 and newer), `.modules.yaml` (pnpm) or `.yarn-integrity` or `.yarn-state.yml` (yarn) for
  the JavaScript lockfiles. For any other lockfile a dir with content counts.
- On macOS a whole package is cloned with one call, about 20 times faster than file by file. Other systems, and any
  clone that fails, use `cp`.
- A checkout can install, patch or delete packages freely. Other checkouts do not see it.

<a id="files"></a>

## `[files]`

Brings files git ignores from the primary into a linked worktree. The four keys differ in who sees a change:

| Key | Default | What the worktree gets | A change in the worktree |
|---|---|---|---|
| `copy` | `[]` | A copy of each file, when missing. Never overwritten | stays there |
| `clone` | Shopware: `public/theme`, `public/bundles`, `public/css`, `public/js`, `public/fonts`. Others: `[]` | A copy-on-write clone of each dir, when missing or holding only placeholders | stays there |
| `link` | `[]` | A symlink to the primary's dir | **changes the primary's files** |
| `mount` | Shopware in `primary-ddev`: `["public/theme"]`. Others: `[]` | The primary's dir bind-mounted into the web container. DDEV only | **changes the primary's files** |

```toml
[files]
copy = [".env.local", "auth.json"]
clone = ["public/build"]
link = ["public/media"]
```

- Put the env file in `copy`. Outside Shopware, database credentials are only written to a file that exists.
- Use `link` for large data nobody edits, such as media, and `clone` for build output.
- `clone = []` turns the Shopware default off. A dir in both `link` and `clone` is linked.
- A dir in the worktree that holds real files is left alone, with a message.

<a id="db"></a>

## `[db]`

Decides which MySQL database a DDEV worktree uses. For other databases, use [`[[service]]`](#service).

### Database modes

| Mode | What each linked worktree gets | Extra disk | Migrations | Needs |
|---|---|---|---|---|
| `off` | DDEV's own database container | full copy each | private | an import per worktree |
| `primary-ddev` | the primary checkout's own DDEV database | none | hit everyone | the primary has been started once |
| `clone` | DDEV's own database on a copy-on-write clone of the primary's volume | the pages it changes | private | a Docker disk with reflinks |
| `image` | its own container on a seed image built from a dump | the files it changes | private | an [`[image]`](#image) section |
| `isolated` | its own empty database in one shared container | full copy each | private | an import per worktree |
| `primary` | the primary's database, in one shared container | none | hit everyone | an import once |

`image` does not need the primary to be running and works on every Docker runtime, because the seed is an ordinary
image layer.

One checkout can use another mode than the repo, for example before a migration:

```sh
lazy-tree ddev apply --db-mode image
lazy-tree ddev apply --db-mode default    # back to the repo's mode
```

The choice is saved in that checkout's git dir and wins over the file until `default` removes it.

### Keys

| Key | Default | Used by | Meaning |
|---|---|---|---|
| `mode` | `"off"` | | One of the modes above |
| `env_file` | `".env"` | all but `off` | File the credentials are written to |
| `env_style` | `"laravel"` | all but `off` | `url` writes `DATABASE_URL`. `laravel` writes `DB_CONNECTION`, `DB_HOST`, `DB_PORT`, `DB_DATABASE`, `DB_USERNAME` and `DB_PASSWORD` |
| `name` | `"db"` | `primary-ddev`, `clone` | Database inside the primary's container |
| `container` | `ddev-<project>-db`, or `<project>-shared-db` | all but `off`, `image` | Database container to use |
| `schema_only` | `[]` | `clone` | Tables that keep their structure but no rows. See [patterns](#table-patterns) |
| `seed_max_age` | `"7d"` | `clone` with `schema_only` | Rebuild the trimmed seed when it is older. `30m`, `24h`, `3d`, `2w`; a bare number is hours and `0` is never |
| `full_copy` | `false` | `clone` | Make a full copy when the disk has no reflinks, instead of stopping |
| `image` | `"ddev/ddev-dbserver-mysql-8.0:v1.25.3"` | `isolated`, `primary` | Image of the shared container |
| `user`, `password` | `"db"` | `isolated`, `primary` | Account in the shared container |
| `phpmyadmin` | `true` | `isolated`, `primary` | Start phpMyAdmin for the shared container, when its image is already on the machine |
| `phpmyadmin_image` | `"phpmyadmin:5"` | `isolated`, `primary` | |
| `phpmyadmin_port` | `8136` | `isolated`, `primary` | Port on `localhost` |

In a DDEV project of type `shopware6`, the modes `primary-ddev`, `clone` and `image` always use `env_style = "url"` and
turn the env file `.env` into `.env.local`. They create the file when it is missing and also set `APP_URL`. Set both
keys anyway, so every command and every mode uses the same file.

### Table patterns

`schema_only` in `[db]` and `[image]` takes table names where `*` matches anything and `?` one character. A leading
`!` keeps a table's rows, and always wins:

```toml
[image]
source = "registry.example.com/shop:db-mydumper"
schema_only = ["order*", "customer*", "!customer_group*"]
```

Leave out the rows that make a dump large and that nobody needs locally: orders, carts, logs and queues.
`lazy-tree db sizes` lists the tables of an `[image]` seed, largest first. Trimming matters for every worktree, not only
for the seed: on ext4 a table is copied into the worktree's layer the first time it is opened, also by a `SELECT`.

<a id="image"></a>

## `[image]`

The seed for `db.mode = "image"`: a MySQL image built once from a [mydumper](https://github.com/mydumper/mydumper)
dump. The dump must hold exactly one database and sit in a directory of a Docker image, next to mydumper's `metadata`
file.

| Key | Default | Meaning |
|---|---|---|
| `source` | required | Image that holds the dump. Log in to its registry first. When lazy-tree pulled it, it is removed again after the build and not pulled again until `lazy-tree db reseed` or a config change needs it |
| `source_dir` | found in the image's declared volumes | Directory of the dump in `source`. Required when the image declares no volume |
| `engine` | `"mirror.gcr.io/library/mysql:8.0"` | Server image for the seed and every worktree |
| `loader` | `"mydumper/mydumper:latest"` | Image that runs `myloader` |
| `loader_args` | `["--skip-triggers", "--skip-post"]` | Extra `myloader` arguments. Your list replaces the default |
| `load_timeout_minutes` | `90` | The load is stopped after this long |
| `name`, `user`, `password` | `"db"` | Database and account in the seed. `[db]`'s own are not used |
| `schema_only` | `[]` | Tables loaded without rows. See [patterns](#table-patterns) |
| `skip_data_file` | none | Repo file with one exact table name per line, added to `schema_only`. No wildcards |
| `post_seed` | `[]` | SQL statements run once on the seed |
| `post_seed_files` | `[]` | Repo SQL files run once on the seed, after `post_seed` |
| `buffer_pool` | `"32M"` | InnoDB buffer pool per worktree. A bigger one mostly duplicates the page cache all worktrees share, see [benchmarks](benchmarks.md#buffer-pool) |
| `cpus` | `"2"` | CPU limit per worktree database. A string |
| `spare` | `false` | `true` keeps one ready database per seed, a number keeps that many, at most 10. A new worktree takes one over in about 0.15 s, and the next starts a second later. Each costs about 87 MiB of RAM. Use as many as the agents you start at the same moment |

Use `post_seed` for what every worktree needs locally, such as a test login or sandbox payment keys. Hostnames do not
belong there: they differ per worktree, see [`[domains]`](#domains).

<a id="service"></a>

## `[[service]]`

One block per stateful container: Postgres, Redis, OpenSearch, MariaDB, MinIO and so on. Note the double brackets.
lazy-tree runs the image once, fills it with the `seed` steps, stops it and commits the result as
`lazy-tree/<repo>-<name>-seed:<hash>`. Every linked worktree then runs its own container on that image, and Docker's
copy-on-write layer holds only what the worktree changes. Works with or without DDEV. At most 16 blocks.

**The container**

| Key | Default | Meaning |
|---|---|---|
| `name` | required | Lowercase letters, digits and dashes, at most 32. The container is `lt-<repo>-<worktree>-<name>` |
| `image` | required | The server image |
| `data` | required | Absolute path where the server keeps its state. See below |
| `port` | none | Container port, published on `127.0.0.1` with a free host port |
| `env` | `{}` | Container environment |
| `command` | the image's | Container command, as a list |
| `cpus` | `"2"` | CPU limit. A string |
| `memory` | none | Memory limit, such as `"512m"` |
| `mode` | `"layer"` | `"off"` keeps the block but does not start it with the worktree |

`data` must be outside every `VOLUME` the image declares, because Docker does not put volumes in an image. lazy-tree
refuses such a path. Use `/lazy-tree/data` and point the server at it, with `PGDATA` for Postgres or `--dir` for Redis.

**The seed**

| Key | Default | Meaning |
|---|---|---|
| `ready` | running | Command run in the container until it exits 0 |
| `ready_timeout_secs` | `120` | How long to wait for `ready` |
| `seed_files` | `[]` | Repo files copied to `/lazy-tree/seed/<file name>`, without their directory |
| `seed_from` | none | `{ image = "...", path = "..." }`: a path copied out of another image to `/lazy-tree/seed/from` |
| `seed` | `[]` | Commands run in order to fill the server, each a list. `/lazy-tree/seed` is removed afterwards |
| `seed_timeout_minutes` | `60` | Limit per seed command |

Commands are not run through a shell. For pipes and redirects, use `["sh", "-c", "..."]`.

**The connection**

| Key | Default | Meaning |
|---|---|---|
| `export` | `{}` | Variables written to `env_file` |
| `env_file` | `db.env_file` | File `export` is written to. Created when missing |
| `web_env` | `{}` | DDEV only: variables set in the worktree's web container. They win over `.env` in Symfony and Laravel |
| `ddev_replaces` | `[]` | DDEV only: DDEV services to switch off in the worktree, such as `["db"]` or `["redis"]`. `db` also turns off DDEV's settings management |

`export` and `web_env` fill in these placeholders:

| Placeholder | Value | Use it from |
|---|---|---|
| `127.0.0.1:{{host_port}}` | the published port, different per worktree | your own machine |
| `{{host}}:{{port}}` | the container name and `port` | other containers, so always in `web_env` |

<a id="domains"></a>

## `[domains]`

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
| `hosts` | `{}` | Extra pairs, primary host to worktree host. `{{slug}}` is the worktree's slug, `{{project}}` its project name. Required without DDEV. With DDEV they add to, and win over, the pairs its `additional_hostnames` and `additional_fqdns` give |
| `files` | `[]` | Files in the worktree where every primary host becomes the worktree's host. Only whole hostnames are replaced: `cdn.shop.test` and `shop.test.example` stay when `shop.test` moves. Files tracked by git are skipped with a warning, because the change would be committed; use an ignored file such as `.env.local` |
| `sql` | `[]` | Statements run once per host pair, with `{{from}}` and `{{to}}`, in the worktree's own database: the `image` database in DDEV, or the service below |
| `service` | none | Run `sql` in this `[[service]]` instead, for Postgres, a second MySQL or anything with a shell |
| `exec` | none | With `service`: the command that takes the sql as its last argument, such as `["psql", "-U", "app", "-d", "app", "-c"]` |

Rules and guarantees:

- **Limits.** `service` and `exec` must be set together. At most 64 files, 32 statements and 32 hosts.
- **Runs once per database.** The sql runs again only when the container is new (a reclone) or the statements
  change. Files are rewritten on every run, and a second run finds nothing left to replace.
- **Never in a shared database.** With `primary-ddev`, `primary`, `isolated` or `clone`, `sql` is skipped with a
  warning: one worktree's hostnames would land in a database others use, or the database is not running yet.
- **Only hostnames go into sql.** Every `{{from}}` and `{{to}}` is checked to be letters, digits, dots and dashes.
- **The primary checkout is never changed.**

<a id="services"></a>

## `[services]`

How a DDEV worktree shares the primary's redis, rabbitmq and search instead of starting its own. Not the same as
`[[service]]`. The sharing keys work with `db.mode` `primary-ddev`, `clone` and `image`; `reset_ports` with every mode.

| Key | Default | Meaning |
|---|---|---|
| `share_redis` | `"auto"` | Use the primary's redis with an own pair of database numbers. `auto` does it when the env file has `REDIS_CACHE_HOST`, `REDIS_CACHE_DATABASE` or `REDIS_HTTP_CACHE_DATABASE` |
| `redis_databases` | `16` | Database numbers the primary's redis has. Each worktree takes two, and 0 and 1 are the primary's, so 16 is room for seven worktrees |
| `share_rabbitmq` | `"auto"` | Use the primary's rabbitmq with an own vhost. Needs a `MESSENGER_*DSN` with `amqp://` in the env file |
| `search` | `"auto"` | See below |
| `reset_ports` | `true` | Drop fixed host ports of add-ons in linked worktrees, so they do not collide with the primary's |
| `magento_reindex` | `["catalogsearch_fulltext"]` | Indexers run once per fresh Magento database, with `clone` or `image` |

`share_redis` and `share_rabbitmq` take `"auto"`, `"on"` or `"off"`. When sharing is not possible, the worktree keeps
its own service and says why.

`search` depends on the project:

| Value | Shopware and others | Magento |
|---|---|---|
| `"auto"` | Uses the primary's search. Switched off when `SHOPWARE_ES_ENABLED` is off in the env files | Uses the primary's search with an own index prefix |
| `"on"` | Uses the primary's search, whatever the env files say | As `auto` |
| `"off"` | Search containers are switched off in the checkout | The worktree keeps its own search container |

<a id="store"></a>

## `[store]`

| Key | Default | Meaning |
|---|---|---|
| `root` | `"~/.cache/ddev-worktree-deps"` | Where shared dependency dirs live. `~` is expanded |

Keep it on the same disk as the checkouts, or cloning becomes copying. `lazy-tree prune` covers every repo and does not
read this key: with another root, also set the environment variable `WTO_STORE_ROOT` to it, or the store is never
pruned.

## When a change takes effect

Run `lazy-tree up` after editing the file. Containers that already exist keep their data, so some changes need more:

| Changed | Needed after `lazy-tree up` |
|---|---|
| `[deps]`, `[files]`, `[domains]`, `[services]`, `export` | Nothing. In DDEV, `ddev restart` |
| What an `[image]` seed is made of: `source`, `source_dir`, `engine`, `name`, `user`, `schema_only`, `skip_data_file`, `post_seed`, `post_seed_files`, `loader_args` | `lazy-tree db reclone` in each worktree that wants the new seed. New worktrees get it by themselves |
| `[image]` `buffer_pool`, `cpus` | `lazy-tree db reclone` |
| `[image]` `password`, `loader` | `lazy-tree db reseed`, then `lazy-tree db reclone` |
| What a `[[service]]` seed is made of: `image`, `data`, `env`, `command`, `seed`, `seed_files`, `seed_from` | `lazy-tree service reclone <name>` |
| `[[service]]` `port`, `cpus`, `memory` | `lazy-tree service reclone <name>` |

A reclone throws away what the worktree changed in that database. A spare started before a change to `buffer_pool` or
`cpus` still has the old values.

## Stopping and cleaning up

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

## Agent guide

`lazy-tree init` also writes the section `## Worktrees with lazy-tree` (the text of
`docs/agents.md`) into `AGENTS.md` and adds `@AGENTS.md` to `CLAUDE.md`, creating either
file when it is missing. Only that section is replaced on a later run.
`lazy-tree agents --write` refreshes it; `lazy-tree agents` prints it.

The Claude Code plugin adds the same knowledge without any file in the repo. At the start of a session and of every
subagent it tells Claude whether the checkout is the primary or a worktree and what to run, and after a
`git worktree add` it reminds Claude to run `lazy-tree up`. A DDEV project without a config only gets a suggestion to
run `lazy-tree init`. A `.lazy-tree-ignore` file turns it off for a checkout.

## Machine-level settings

These are environment variables, not repo settings, because they decide what one
machine keeps:

| Variable | Meaning |
|---|---|
| `WTO_PRUNE_DOMAINS`, `WTO_PRUNE_REDIS`, `WTO_PRUNE_SEARCH`, `WTO_PRUNE_THEMES`, `WTO_PRUNE_VOLUMES`, `WTO_PRUNE_PROJECTS`, `WTO_PRUNE_SEEDS`, `LAZY_TREE_PRUNE_IMAGE_DBS` | `0` turns that prune pass off |
| `WTO_PRUNE_KEEP_PROJECTS` | DDEV projects whose volumes prune never touches |
| `WTO_STORE_ROOT` | The store `prune` cleans, and the default for [`store.root`](#store) |
| `WTO_LOCK_WAIT` | Seconds to wait for a store or project-list lock (default 120) |
| `WTO_DDEV_PROJECT_LIST` | DDEV's project list, for tests |
| `LAZY_TREE_QUIET` or `WTO_QUIET` | `1` hides progress messages |
| `LAZY_TREE_FOREIGN_MARKERS` | Colon-separated files, relative to the checkout, that mark a checkout another worktree tool manages. lazy-tree leaves such a checkout alone, as it does one with a `.lazy-tree-ignore` file |
| `LAZY_TREE_FORCE` | `1` lets `lazy-tree db import/copy/drop` touch a database every worktree shares |

## Errors and what they mean

| Message | Fix |
|---|---|
| `unknown keys in .lazy-tree.toml: ...` | A typo, or a key in the wrong section |
| `... in .lazy-tree.toml has the wrong type` | A list where a single value belongs, or the other way round |
| `invalid [image] section`, `invalid [[service]]` or `invalid [domains]` | The line below it names the key. `cpus` must be a string |
| `db.mode = "image" needs an [image] section` | Add `[image]` with `source` |
| `cannot find ...; log in to its registry` | `docker login`, or correct `image.source` |
| `... declares no volume; set image.source_dir` | Set `source_dir` to the directory with the dump |
| `expected one database in the dump` | Dump one database, or point `source_dir` at one dump |
| `... is inside the volume ...` | Move the service's `data` to `/lazy-tree/data` and point the server at it |
| `db clone: could not clone ...` | The Docker disk has no reflinks. Use `image`, or `full_copy = true` |
| `no .env yet — database credentials not written` | Add the env file to `files.copy` |
| `db.mode = "..." needs DDEV` | Without DDEV, add the database as a `[[service]]` |
