#!/usr/bin/env bash
# hook.sh — Claude Code PreToolUse hook (Bash matcher).
#
# Fires before `ddev start` / `ddev restart` / `ddev config` and prepares the
# checkout that command will run in: unique project name, shared dependency
# store, shared database. See apply.sh.
#
# Register it once, globally, in ~/.claude/settings.json:
#
#   "hooks": { "PreToolUse": [ { "matcher": "Bash", "hooks": [
#     { "type": "command",
#       "command": "$HOME/.claude/scripts/ddev-worktree/hook.sh",
#       "timeout": 120 } ] } ] }
#
# Why a PreToolUse hook and not WorktreeCreate: registering a WorktreeCreate
# hook REPLACES the harness's own worktree creation — the hook then has to
# create the worktree and echo its path back. Worse, the WorktreeCreate payload
# carries no path field, only `cwd` (the PRIMARY checkout's root), so a naive
# hook rewrites the main checkout's ddev config instead of the worktree's.
# Firing before `ddev` instead, keyed off the directory parsed out of the
# command itself, avoids both problems.
set -euo pipefail

payload="$(cat)"

# Fast path. This hook runs on EVERY Bash tool call, so reject the ~99% that
# never mention ddev before paying for jq.
case "$payload" in *ddev*) ;; *) exit 0 ;; esac

WTO_HOME="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
# shellcheck source=lib.sh
. "$WTO_HOME/lib.sh"

# wto_resolve_target_dir needs python3 to parse the command safely (see its
# own comment in lib.sh). Missing python3 means we can't tell a real `ddev
# start` from text that only mentions one — fail OPEN (let the command run
# unprepared) rather than either guessing with an unsafe parser again or
# blocking every ddev command on this machine.
command -v python3 >/dev/null 2>&1 || exit 0

target="$(wto_resolve_target_dir "$payload")" || exit 0

if ! out="$("$WTO_HOME/apply.sh" "$target" 2>&1)"; then
  # Block the command rather than let it run. An unprepared linked worktree
  # claims the primary checkout's ddev project name, and the primary can then
  # no longer start. Failing loudly is much cheaper than untangling that.
  printf 'ddev-worktree: refusing to run `ddev` in %s\n%s\n' "$target" "$out" >&2
  exit 2
fi

[ -z "$out" ] || printf '%s\n' "$out" >&2
exit 0
