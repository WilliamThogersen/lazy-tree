# lazy-tree

Rust CLI that makes many git worktrees of one DDEV project cheap: own DDEV names and
hostnames, shared dependency dirs per lockfile, and a database per worktree that costs
only what the worktree changes. It replaces the bash plugin `ddev-worktree-optimizer`
1.15.0; the last commit with the bash version under `legacy/` is tagged `v0.1.2`.

- Config reference: `docs/config.md`
- Coding rules: `docs/code-rules.md`
- Design and measurements: `DESIGN.md`

## Checks

`scripts/check.sh` runs everything and must pass before a change is done:

1. `cargo fmt --check`
2. `cargo clippy --all-targets -- -D warnings`
3. `cargo test`
4. `scripts/check-no-comments.sh` on `src` and `tests`

`tests/it/` is the behaviour contract: the bash plugin's own suites (`test.sh`,
`test-prune.sh`, 696 checks), ported to Rust. Each assertion message names the bash
check it came from. The checks that tested a bash function with no CLI surface are unit
tests in the `mod tests` of the module that replaced it.

- `tests/it/common.rs` builds the fixture: a temp root, the suite's environment and a
  fake `ddev` on `PATH`. Fakes for `docker`, `mysql` and `magento` live in `tests/fakes/`.
  No test reaches the real Docker daemon or ddev.
- Change a ported assertion only where lazy-tree deliberately differs. Record each
  difference below.

## Deliberate differences from the bash plugin

- Messages name `lazy-tree db ...` instead of `hub-db ...`. The tests match the new
  wording.
- A linked worktree of a repo that has not opted in gets the same defaults as an
  opted-in repo, minus shared deps and the shared database. Bash got the same through
  `wto_load_config` setting defaults before it failed.
- `.ddev/worktree-optimizer.env` is parsed, never sourced. Only `KEY=value` lines
  count, with shell quoting and `$HOME`. Nothing in the file runs.
- Generated files carry no header comment, because of the no-comments rule. The file
  names (`docker-compose.zz-worktree-*.yaml`, `config.worktree-optimizer.local.yaml`)
  say where they come from.
- An `additional_fqdns` entry whose first label is not the project name gets its own
  worktree hostname (`<slug>-<label>.<tld>`). Bash mapped every fqdn to the main
  worktree host, which left multi-storefront shops with one reachable storefront.
- A checkout another worktree tool manages is left alone when it has a
  `.lazy-tree-ignore` file or a file listed in `LAZY_TREE_FOREIGN_MARKERS`. Bash
  hard-coded one company tool's marker file; the repo names no company.
- A `.lazy-tree.toml`, the worktree's or the primary's, wins over every
  `.ddev/worktree-optimizer.env`. Otherwise a branch from before the switch would run on
  the primary's database and write its domains there.
- The domain prune pass runs in every database mode when the registry has hosts. The
  bash plugin ran it only in `primary-ddev`, so a repo that changed mode kept them.
- Only a finished install fills the dependency store (`deps::finished`), judged by the file
  the package manager writes last. Bash took any dir with content, so a worktree made
  during an install shared half a `vendor`. The fixtures carry those files.
- The dependency store lock is released before a finished entry is cloned, so worktrees
  made at the same time do not wait for each other.
- A spare is claimed under a machine-wide lock. Docker lets two renames of one container
  both succeed, and the loser ended without a database.
- A linked worktree loses DDEV route files generated for another project. They make every
  `ddev start` on the machine wait a minute for the router.
- The hook follows `cd` through variables and several steps. A folder it cannot find
  blocks `ddev` with the command to run instead.
- `.lazy-tree.toml` rejects unknown keys. The prune toggles are environment variables
  only, because they belong to the machine, not the repo.
- `docker::text` keeps stdout when docker exits non-zero, like `$(docker ...)` in bash.
  List commands print what they found and still exit 1.
- New database mode `image` (`src/imagedb.rs`). New prune pass for its containers and
  for replaced seed images (`LAZY_TREE_PRUNE_IMAGE_DBS`).
- Shopware theme hashes are computed in Rust (xxh3-128 and md5), with no PHP
  container call.
- Every child process has a timeout (`src/proc.rs`). `myloader` used to hang forever
  on a dump it could not read.

## Why some results are dropped

The only way a `Result` is discarded is `let _ =`, and only for these:

- Writes to generated helper files whose absence the next run repairs, such as the host
  map, registries and the hook config.
- Best-effort cleanup: removing a temporary container, volume, file or lock directory.
  A failure leaves something for `lazy-tree prune` and never breaks the run.
- `docker start` or `rm` on a container that is checked again right after.
- `write!` into a `String`, which cannot fail.
- Shrinking the undo tablespaces before a seed is frozen. A seed that keeps them large
  still works; each worktree only copies more.
