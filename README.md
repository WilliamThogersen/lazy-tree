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

A git worktree copies the code, but not what the code needs: `vendor/`, `node_modules/`, the database, `.env`, media,
Redis, search. Ten agents on ten worktrees of one shop means ten 14 GB databases and ten sets of containers, most of
them doing nothing.

lazy-tree builds the expensive parts once and gives every worktree a copy that costs only its changes. Measured on a
production Shopware 6 shop and a synthetic test shop:

| Per extra worktree | Without lazy-tree | With lazy-tree |
|---|---|---|
| Database on disk, production shop | 14.3 GB | **102 MB** at the start, on a shared 1 GB seed |
| Time to a ready database, test shop | 18.0 s | **0.13 s**, with a warm spare |
| RAM when nobody uses it | 56 to 122 MiB | **0**, back in 0.75 s |
| `vendor/` of 318,000 files | 63 s, file by file | **3 s**, or a rename with `[deps] spare` |
| DDEV name and URLs | collide with the primary | its own, one per storefront |

Method, floors and scripts: [`docs/benchmarks.md`](docs/benchmarks.md).

## Quick start

```sh
brew install WilliamThogersen/tap/lazy-tree
```

Or from source: `cargo install --git https://github.com/WilliamThogersen/lazy-tree`.

In the project, write the config and a guide for agents:

```sh
lazy-tree init
```

Fit `.lazy-tree.toml` to the project ([Configure](#configure)) and commit it. Then make a worktree:

```sh
git worktree add ../shop-feature-a -b feature-a
cd ../shop-feature-a
lazy-tree up                                 # deps, files, database, services, hostnames
ddev start                                   # only in a DDEV project
```

<details>
<summary><b>Or let an agent set it up</b>: paste this into Claude Code, Codex, Cursor or another agent</summary>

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

</details>

## How it works

<p align="center"><img src="docs/media/how.svg" alt="seed image, copy-on-write layers per worktree" width="760"></p>

1. **Seed.** The database is loaded from the project's dump once, trimmed (orders, carts and logs come along as empty
   tables) and frozen as a Docker image.
2. **Copy-on-write.** Each worktree runs its own server on top of the seed. Docker stores only the tables that
   worktree opens, so a migration never reaches another worktree.
3. **Spare.** With `[image] spare = true`, one ready server waits. A new worktree takes it over, and the next spare
   starts in the background.
4. **Shared files.** `vendor/` and `node_modules/` are stored once per lockfile and cloned copy-on-write. Media is
   linked.
5. **Idle stop.** Databases nobody uses are stopped. Their data stays, and they start again on demand.

It works with any Docker image that keeps its state in a directory (MySQL, Postgres, Redis and others), with or
without DDEV, on every Docker runtime.

## Configure

One file at the repo root, `.lazy-tree.toml`:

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

Every key is in [`docs/config.md`](docs/config.md). Postgres, Redis, projects without DDEV and per-worktree domains are
in [`docs/examples.md`](docs/examples.md).

### Database modes

| Mode | Each worktree gets | Extra disk | A migration |
|---|---|---|---|
| `image` | its own server on the shared seed image | only what it changes | stays in the worktree |
| `clone` | a copy-on-write clone of the primary's volume | only what it changes, with reflinks | stays in the worktree |
| `primary-ddev` | the primary's own DDEV database | none | hits every worktree |
| `isolated` | its own database in one shared container | full copy | stays in the worktree |
| `primary` | the primary's database in one shared container | none | hits every worktree |
| `off` | DDEV's own database container | full copy | stays in the worktree |

<p align="center"><img src="docs/media/db.gif" alt="A migration in one worktree, a fresh database in another" width="820"></p>

## Commands

| Command | Does |
|---|---|
| `lazy-tree init` | Write `.lazy-tree.toml` and the agent guide, or convert a `ddev-worktree-optimizer` config |
| `lazy-tree up` | Prepare a checkout: names, hostnames, deps, files, database and services |
| `lazy-tree down` | Stop its databases, services and DDEV project. Data is kept |
| `lazy-tree rm [--worktree]` | Remove its containers, volumes and DDEV project, and with `--worktree` the checkout |
| `lazy-tree status` | Every checkout with its database, state and port |
| `lazy-tree db cli\|dump\|import\|reclone\|reseed\|sizes\|port` | Work with the checkout's database |
| `lazy-tree service up\|stop\|rm\|reclone\|seed\|list` | Work with its `[[service]]` containers |
| `lazy-tree ddev apply [--db-mode M]` | DDEV setup with a one-off database mode |
| `lazy-tree idle [--apply] [--watch]` | Stop databases and services nobody uses |
| `lazy-tree prune [--apply]` | Remove what deleted worktrees left behind |
| `lazy-tree doctor`, `lazy-tree measure` | The best mode for this machine, and disk used |

`idle` and `prune` only show what they would do until you add `--apply`. `lazy-tree <command> --help` lists every
option.

## Cleanup

Let it run in the background, also after a reboot:

```sh
brew services start lazy-tree
```

It stops worktrees that have been quiet for 20 minutes, and every hour removes what deleted worktrees left behind.
When a worktree is done, `lazy-tree rm --worktree` removes it and everything it started. It refuses the primary
checkout and any checkout with uncommitted changes.

## With AI agents

`lazy-tree init` writes a short guide into `AGENTS.md` and imports it in `CLAUDE.md`, so agents know how to start, use
and remove a worktree.

With the Claude Code plugin nobody has to mention lazy-tree. Claude and its subagents are told at the start that the
repo uses it, worktrees are prepared before every `ddev start`, and they stop when the session ends:

```sh
claude plugin marketplace add WilliamThogersen/lazy-tree
claude plugin install lazy-tree@lazy-tree
```

## Docs

- [Config reference](docs/config.md)
- [Examples](docs/examples.md)
- [Benchmarks](docs/benchmarks.md)
- [Design](DESIGN.md)
- [Code rules](docs/code-rules.md)

Run `scripts/check.sh` before sending a change.

## License

[MIT](LICENSE)
