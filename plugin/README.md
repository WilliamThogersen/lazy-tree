# lazy-tree plugin

This plugin is a Claude Code wrapper around the `lazy-tree` binary. It replaces
`ddev-worktree-optimizer` 1.x.

- `hooks/hooks.json` runs `bin/lazy-tree-hook` before every Bash tool call. The
  launcher finds the binary in this order:
  1. `$LAZY_TREE_BIN`
  2. `lazy-tree` on `PATH`
  3. `~/.cargo/bin/lazy-tree`

  It execs `lazy-tree hook`, which prepares the checkout on `ddev start`, `ddev restart` and
  `ddev config`. When the binary is missing, the hook warns and lets the command
  through.
- The same launcher with `--context` runs at `SessionStart` and `SubagentStart`. It tells
  Claude whether the checkout uses lazy-tree and what to run, so nobody has to ask for
  it. After `git worktree add` the Bash hook adds a reminder to run `lazy-tree up`.
- `skills/lazy-tree/SKILL.md` tells agents how to choose a database mode and use the
  `lazy-tree db` commands.

## Install the binary

```
cargo install --path /path/to/lazy-tree
```

## Moving a repo from the old plugin

```
lazy-tree init
```

Run it at the repo root. It turns `.ddev/worktree-optimizer.env` into
`.lazy-tree.toml`. The old file keeps working until it is deleted. A checkout uses
`.lazy-tree.toml` first, then the legacy file, then the primary checkout's files.

Old commands map like this:

| Old | New |
|---|---|
| `scripts/apply.sh [--db-mode X] [dir]` | `lazy-tree ddev apply [--db-mode X] [dir]` |
| `scripts/hub-db <cmd>` | `lazy-tree db <cmd>` |
| `scripts/prune.sh [--apply]` | `lazy-tree prune [--apply]` |
| `scripts/measure.sh` | `lazy-tree measure` |
| `HUB_DB_FORCE=1` | `LAZY_TREE_FORCE=1` (the old name still works) |
