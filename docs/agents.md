## Worktrees with lazy-tree

This repo uses [lazy-tree](https://github.com/WilliamThogersen/lazy-tree), so many git
worktrees of it can run at once. Each worktree gets its own hostnames, the shared
dependency directories, and its own database and services, which cost only what the
worktree changes. `.lazy-tree.toml` at the repo root configures it.

Start work in a new worktree:

1. `git worktree add ../<repo>-<task> -b <branch>`
2. In the new worktree: `lazy-tree up`. In a DDEV project, then `ddev start`.
3. `lazy-tree status` shows the worktree's database, port and state.

Use it without being asked: for separate branches, parallel agents, risky migrations and throwaway databases.

Rules:

- Run `lazy-tree up` again after changing `.lazy-tree.toml` or a lockfile.
- Use `lazy-tree db cli`, `db import`, `db dump` and `db port` for the database, not
  `ddev mysql`, `ddev import-db` or a hard-coded port.
- Migrations and test data stay in this worktree when the database mode is `image` or
  `clone`. With `primary` or `primary-ddev` every worktree shares one database: run
  `lazy-tree ddev apply --db-mode image .` before a migration.
- `lazy-tree db reclone` gives the worktree a fresh database from the seed in seconds.
- Leave `vendor`, `node_modules` and generated files under `.ddev/` to lazy-tree.
- When you are done with a worktree for now: `lazy-tree down` stops its databases,
  services and DDEV project and keeps the data.
- When the work is merged or abandoned: `lazy-tree rm --worktree` removes its
  containers, volumes and DDEV project, then the checkout. It refuses a checkout with
  uncommitted changes and the primary checkout.

`lazy-tree --help` and `lazy-tree <command> --help` list everything.
