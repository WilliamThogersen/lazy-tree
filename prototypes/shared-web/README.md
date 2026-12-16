# Prototype: one web container for every worktree

Not part of `lazy-tree`. It tests whether a worktree needs a web container of its own.

One nginx and PHP-FPM container, from DDEV's own webserver image, mounts the folder that holds the primary and its
worktrees. The hostname picks the folder: `http://<worktree folder>.localhost:<port>`. A new worktree needs no new
container, no image build and no router change.

```sh
bench/fixture.sh /tmp/shared-web
prototypes/shared-web/shared-web.sh up /tmp/shared-web/ltbench
prototypes/shared-web/shared-web.sh url /tmp/shared-web/<worktree>
prototypes/shared-web/shared-web.sh down /tmp/shared-web/ltbench
```

## Measured, 2026-12-16

From `git worktree add` to a PHP page that has queried the worktree's own database, with a warm spare:

| | p50 | Runs |
|---|---|---|
| Shared web container | **0.27 s** (0.23 to 0.29) | 10 |
| `ddev start` per worktree, as measured | 84 s (76 to 86) | 3 |
| The same `ddev start` without the router wait below | about 21 s | from the log of one start |

So about **77x**, not 308x: 62 of the 84 seconds were DDEV's router waiting for routes that never came, because another
project on the machine held a copy of the primary's route file. `lazy-tree doctor` now finds such files, and
`lazy-tree up` removes them from worktrees. Most of the other 21 seconds are the image build (9 s) and the health
check (7 s). A DDEV project that was built before starts in about 14 s.

The page is one small PHP file. A real shop spends longer on its first request in both setups.

## What is missing before this could be a feature

- HTTPS and the worktree's normal hostnames, so through DDEV's router instead of a port.
- PHP reads the checkout through the bind mount, without Mutagen. A Shopware page reads thousands of files, so this
  may be slower per request on macOS. Not measured.
- One PHP version, one `php.ini` and one set of extensions for every worktree.
- Cron jobs, queue workers and `ddev exec` per worktree.
- A crash or a runaway request in one worktree reaches the others.
