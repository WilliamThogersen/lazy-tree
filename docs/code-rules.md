# Code rules

lazy-tree follows the same rules as Loqui. Those are NASA/JPL's
["Power of 10"](https://spinroot.com/gerard/pdf/P10.pdf), read for a CLI that drives
git, docker, ddev and mysql as child processes.

The lints in `[lints]` in `Cargo.toml` and the thresholds in `clippy.toml` enforce
the rules. Both of these must pass:

- `cargo clippy --all-targets -- -D warnings`
- `cargo fmt --check`

A lint may be switched off only in one place, and only with
`#[expect(lint, reason = "...")]`. Right now nothing is switched off.

## No comments

There are no `//`, `/* */` or `///` comments in Rust, and none in the generated files
or the bundled scripts under `src/assets/`. Names carry the what. The why goes in
`CLAUDE.md` or these docs. `scripts/check-no-comments.sh` checks this.

`unsafe_code` is forbidden.

## Rules

| # | Rule | In lazy-tree | Checked by |
|---|------|--------------|------------|
| 1 | Simple control flow, no recursion | No recursion. The directory walk in `fsx::size_kb` keeps a list of what is left to visit. Copies go through `cp`. No `unwrap`, `expect`, `panic!`, `unreachable!`, `todo!` or indexing that can fail, outside tests | clippy lints; recursion by review |
| 2 | Every loop has a provable limit | Loops run over a finite collection or range, or carry their limit in the condition. The exceptions are listed below | `infinite_loop`; the list by review |
| 3 | Everything read from outside has a cap | See the cap table below. Every child process has a timeout | Review; tests for caps |
| 4 | Functions fit on a page | At most 60 lines per function and at most 7 arguments | `too_many_lines`, `too_many_arguments` |
| 5 | Check assumptions | An invariant the types cannot hold becomes an error the caller handles (`bail!`, `ok_or_else`), never a crash | Review |
| 6 | Smallest scope | No global mutable state. Settings are loaded per checkout and passed down | Review |
| 7 | Check inputs and return values | JSON from `docker`, `ddev` and the hook is parsed into typed values. The project file is parsed into a typed table, and unknown keys are an error. A `Result` is dropped only with `let _ =`, and every kind of drop has its reason in `CLAUDE.md` | `unused_must_use`; review |
| 8 | Little preprocessor use | No `macro_rules!`. Library macros (`derive`, `json!`, `format!`) are fine | Review |
| 9 | Restricted pointer use | No `unsafe`. Hashing goes through `sha2`, `md-5` and `xxhash-rust` | `unsafe_code = "forbid"` |
| 10 | Zero warnings | `clippy::pedantic` plus the lints above, 0 warnings, `cargo fmt --check` | `scripts/check.sh` |

Release builds keep overflow checks on.

## Loops whose bound is not in their condition (rule 2)

| Where | Bound |
|-------|-------|
| `proc.rs` waiting for a child | Ends at the child's exit or its deadline. At the deadline the child is killed |
| `proc.rs` reading a child's output | Each turn reads at least one byte and stops at the end of the output. The kill at the deadline ends the output |
| `docker.rs` `wait_mysql`, `wait_until` | At most `secs` turns of one second |
| `lock.rs` `lock_entry` | At most `2 × (wait + 1)` tries, half a second apart |
| `fsx.rs` `size_kb` | At most 5 000 000 entries |
| `glob.rs` `matches` | At most `(pattern + 1) × (text + 1)` steps |
| `measure.rs` finding the nearest existing directory | 256 parent steps |
| `shellscan.rs` segments, heredocs and words | Each turn consumes at least one character of the command, which the hook caps |
| `envfile.rs` `sets_key` | Each turn moves the start past the last match |

## Caps on outside input (rule 3)

| What | Cap |
|------|-----|
| Kept stdout of a child process | 64 MB |
| Kept stderr of a child process | its last 8 KB |
| A short child process (git, docker inspect, ddev list) | 60 s |
| A long child process (mysql import, dump, volume copy, seed build steps) | 2 h |
| An interactive child process (`lazy-tree db cli`) | 24 h |
| `myloader` loading a seed | `image.load_timeout_minutes`, default 90 min |
| Hook payload read from stdin | 1 MB |
| A file read from disk (configs, env files, registries, project list) | 16 MB |
| Entries visited by one directory walk | 5 000 000 |
| Lines read from a dump listing | 200 000 |
| DDEV project and host names | 63 characters, the DNS label limit |
