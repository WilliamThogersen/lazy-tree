## Worktrees with lazy-tree

This repo uses [lazy-tree](https://github.com/WilliamThogersen/lazy-tree), so many git
worktrees of it can run at once. Each worktree gets its own hostnames, the shared
dependency directories, and its own database and services, which cost only what the
worktree changes. `.lazy-tree.toml` at the repo root configures it.

Start work in a new worktree:

1. `git worktree add ../<repo>-<task> -b <branch>`
2. In the new worktree: `lazy-tree up`. In a DDEV project, then `ddev start`.
3. `lazy-tree status` shows the worktree's database, port and state.

Rules:

- Run `lazy-tree up` again after changing `.lazy-tree.toml` or a lockfile.
- Use `lazy-tree db cli`, `db import`, `db dump` and `db port` for the database, not
  `ddev mysql`, `ddev import-db` or a hard-coded port.
- Migrations and test data stay in this worktree when the database mode is `image` or
  `clone`. With `primary` or `primary-ddev` every worktree shares one database: run
  `lazy-tree ddev apply --db-mode image .` before a migration.
- `lazy-tree db reclone` gives the worktree a fresh database from the seed in seconds.
- Leave `vendor`, `node_modules` and generated files under `.ddev/` to lazy-tree.
- After removing a worktree: `lazy-tree prune --apply`.

`lazy-tree --help` and `lazy-tree <command> --help` list everything.
