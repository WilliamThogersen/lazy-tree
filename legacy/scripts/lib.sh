#!/usr/bin/env bash
# lib.sh — shared helpers for the ddev-worktree optimizer.
#
# The optimizer makes many git worktrees of one DDEV project cheap:
#   * each linked worktree gets its own ddev project name (no collisions)
#   * vendor/ and node_modules/ are seeded ONCE per lockfile hash under
#     $WTO_STORE_ROOT, and each checkout gets its own copy-on-write clone
#   * every checkout can share a single database container
#
# This file only defines functions. Source it; do not run it.

wto_die() { printf 'ddev-worktree: %s\n' "$*" >&2; exit 1; }
wto_log() { [ "${WTO_QUIET:-0}" = "1" ] || printf 'ddev-worktree: %s\n' "$*" >&2; }

# ---- path helpers -----------------------------------------------------------

# wto_abs <path> <base> — absolute, symlink-preserving path.
wto_abs() {
  local p="$1" base="${2:-$PWD}"
  case "$p" in
    "~") p="$HOME" ;;
    "~/"*) p="$HOME/${p#\~/}" ;;
    /*) ;;
    *) p="$base/$p" ;;
  esac
  # Normalise without resolving the final symlink (we create symlinks here).
  local dir leaf
  dir="$(dirname "$p")"
  leaf="$(basename "$p")"
  if [ -d "$dir" ]; then
    printf '%s/%s' "$(cd "$dir" && pwd -P)" "$leaf"
  else
    printf '%s' "$p"
  fi
}

# wto_resolve_target_dir <payload-json> — the directory the ddev command will
# ACTUALLY run in, but ONLY if the payload's command genuinely invokes
# `ddev start`/`restart`/`config`. Returns non-zero (no output) otherwise —
# this is both the gate ("should we act at all") and the resolve step
# ("where"), because both need the same fix — see resolve_ddev_target.py.
#
# The directory-resolution half is the fix for the original hook's central
# bug. Claude Code runs a PreToolUse hook in the SESSION cwd, not in the
# directory the command changes into. A call like `cd .claude/worktrees/foo
# && ddev start`, issued from the primary checkout, made the old hook inspect
# the primary checkout, decide "not a linked worktree", exit 0 — and `ddev
# start` then claimed the base project name for the worktree. Observed in the
# wild: project `wexo-hub-template` re-registered with its approot inside
# .claude/worktrees/task-1652-4a1000.
#
# The gating half fixes that first fix's own follow-on bug: an earlier
# version of both this function and a separate "does it even target ddev"
# check scanned the raw command text with plain substring/regex matching —
# no awareness of quoting or heredocs. Text that only MENTIONS "ddev start"
# or "cd <path>" — a commit message, a doc's code sample, the body of a
# `cat > file <<'EOF'` heredoc — could still be misread as a real command.
# Observed in the wild: drafting a PR body through a heredoc whose prose read
# "a `cd <path> && ddev start` command actually targets" tripped the hook and
# blocked the (unrelated) file-writing command it was wrapped in.
#
# Both problems need the same fix: know what's quoted/heredoc text BEFORE
# looking for command words, not after. That parsing lives in
# resolve_ddev_target.py (a whole file, not a one-liner, because doing it
# correctly needs a real scanner) — this function calls it and, on a hit,
# normalizes whatever raw path it returned relative to the payload cwd.
wto_resolve_target_dir() {
  local payload="$1" cmd cwd dir raw
  cwd="$(printf '%s' "$payload" | jq -r '.cwd // empty' 2>/dev/null || true)"
  cmd="$(printf '%s' "$payload" | jq -r '.tool_input.command // empty' 2>/dev/null || true)"
  dir="${cwd:-$PWD}"

  raw="$(printf '%s' "$cmd" | python3 "$WTO_HOME/resolve_ddev_target.py")" || return 1

  [ -n "$raw" ] && dir="$(wto_abs "$raw" "$dir")"
  printf '%s' "$dir"
}

# ---- git helpers ------------------------------------------------------------

# wto_repo_root <dir> — the working-tree root of <dir>, or empty.
wto_repo_root() { git -C "$1" rev-parse --show-toplevel 2>/dev/null || true; }

# wto_is_linked_worktree <dir> — true for a linked worktree, false for the
# primary checkout and for submodules.
wto_is_linked_worktree() {
  local d="$1" g c s
  g="$(git -C "$d" rev-parse --git-dir 2>/dev/null || true)"
  c="$(git -C "$d" rev-parse --git-common-dir 2>/dev/null || true)"
  [ -n "$g" ] && [ -n "$c" ] && [ "$g" != "$c" ] || return 1
  s="$(git -C "$d" rev-parse --show-superproject-working-tree 2>/dev/null || true)"
  [ -z "$s" ]
}

# wto_worktree_slug <dir> — a stable, unique slug for a linked worktree.
#
# Keyed off basename(git-dir) — the .git/worktrees/<id> folder — not the
# worktree path's own basename. Git only requires distinct worktree PATHS, so
# `../feature/hub` and `../hotfix/hub` both end in "hub"; git disambiguates
# their <id> ("hub" and "hub1"). Keying off <id> is what actually guarantees
# uniqueness. Three sibling repos still ship an older hook that keys off the
# path basename and has this collision.
wto_worktree_slug() {
  local g
  g="$(git -C "$1" rev-parse --git-dir 2>/dev/null)" || return 1
  basename "$g" | tr '[:upper:]' '[:lower:]' | sed -E 's/[^a-z0-9]+/-/g; s/^-+|-+$//g'
}

# wto_primary_root <dir> — the primary checkout of the repo <dir> belongs to.
wto_primary_root() {
  local c
  c="$(git -C "$1" rev-parse --git-common-dir 2>/dev/null)" || return 1
  case "$c" in /*) ;; *) c="$(cd "$1" && cd "$c" && pwd -P)" ;; esac
  dirname "$(cd "$c" && pwd -P)"
}

# wto_dir_has_real_files <dir>: true when <dir> holds anything besides the
# tracked placeholders (.gitkeep, .gitignore). A missing dir has none.
wto_dir_has_real_files() {
  [ -d "$1" ] && [ -n "$(find "$1" -mindepth 1 -maxdepth 1 ! -name '.gitkeep' ! -name '.gitignore' -print -quit)" ]
}

# wto_clone_marker <root> <rel>: the file recording that this tool cloned <rel>
# into the worktree at <root>. Lives in the worktree's own git dir, so it is
# never tracked and disappears with the worktree.
wto_clone_marker() {
  local g
  g="$(git -C "$1" rev-parse --absolute-git-dir 2>/dev/null)" || return 1
  printf '%s/wto-cloned/%s' "$g" "$(printf '%s' "$2" | tr '/' '_')"
}

# wto_cp_clone <src> <dst>: cp -R, copy-on-write where the filesystem can.
wto_cp_clone() {
  if [ "$(uname -s)" = "Darwin" ]; then
    cp -c -R "$1" "$2" 2>/dev/null || { rm -rf "$2"; cp -R "$1" "$2"; }
  else
    cp -R --reflink=auto "$1" "$2" 2>/dev/null || { rm -rf "$2"; cp -R "$1" "$2"; }
  fi
}

# wto_clone_dir <src> <dst> [keep-file]: copy-on-write clone of <src>'s contents into <dst>
# (created when missing). APFS clonefile via cp -c on macOS, reflink on
# filesystems that have it, a plain copy otherwise.
#
# Copies into a staging dir next to <dst> and moves entries in only after the
# whole copy succeeded, so a failed cp leaves <dst> untouched and the next run
# retries. Entries <dst> already has (tracked .gitkeep / .gitignore) are kept.
# With <keep-file> only the top-level entries named in it (plus dotfiles) are
# cloned; the number left out ends up in WTO_CLONE_SKIPPED.
wto_clone_dir() {
  local src="$1" dst="$2" keep="${3:-}" stage entry name
  stage="$(dirname "$dst")/.$(basename "$dst").wto-tmp"
  WTO_CLONE_SKIPPED=0
  mkdir -p "$(dirname "$dst")" || return 1
  rm -rf "$stage"
  if [ -z "$keep" ]; then
    wto_cp_clone "$src/." "$stage/" || { rm -rf "$stage"; return 1; }
  else
    # <keep> lists the top-level entry names to clone, one per line. Dotfiles
    # (.gitkeep) always come along; everything else is skipped and counted.
    mkdir -p "$stage" || return 1
    for entry in "$src"/* "$src"/.[!.]* "$src"/..?*; do
      [ -e "$entry" ] || [ -L "$entry" ] || continue
      name="$(basename "$entry")"
      case "$name" in .*) ;; *) grep -qxF -- "$name" "$keep" || { WTO_CLONE_SKIPPED=$((WTO_CLONE_SKIPPED + 1)); continue; } ;; esac
      wto_cp_clone "$entry" "$stage/$name" || { rm -rf "$stage"; return 1; }
    done
  fi
  if [ ! -e "$dst" ]; then
    mv "$stage" "$dst" || { rm -rf "$stage"; return 1; }
    return 0
  fi
  for entry in "$stage"/* "$stage"/.[!.]* "$stage"/..?*; do
    [ -e "$entry" ] || [ -L "$entry" ] || continue
    name="$(basename "$entry")"
    if [ -e "$dst/$name" ] || [ -L "$dst/$name" ]; then continue; fi
    mv "$entry" "$dst/$name" || { rm -rf "$stage"; return 1; }
  done
  rm -rf "$stage"
}

# wto_all_checkouts <dir> — every checkout of this repo, one path per line.
wto_all_checkouts() {
  git -C "$1" worktree list --porcelain 2>/dev/null | sed -nE 's/^worktree (.*)$/\1/p'
}

# ---- project config ---------------------------------------------------------

# wto_base_name <root> — the ddev project name from the checked-in config.
wto_base_name() {
  local n
  n="$(awk -F': *' '/^name:/ {print $2; exit}' "$1/.ddev/config.yaml" 2>/dev/null | tr -d '"'"'"'')"
  printf '%s' "${n:-$(basename "$1")}"
}

# wto_load_config <root> — set WTO_* defaults, then apply the per-project
# opt-in file. Returns non-zero when the project has not opted in.
#
# The mechanism is global; the policy is per project. A repo opts in by
# committing .ddev/worktree-optimizer.env.
wto_load_config() {
  local root="$1"

  WTO_ENABLED=0
  WTO_SHARE_DEPS=0
  WTO_DEPS=""
  # 1 = bind-mount this checkout's own vendor/node_modules into the web
  # container and have Mutagen ignore them, without the dependency store.
  # WTO_MOUNT_DEPS_DIRS lists the dirs (default "vendor node_modules").
  WTO_MOUNT_DEPS=0
  WTO_MOUNT_DEPS_DIRS="vendor node_modules"
  WTO_UPLOAD_DIRS=""

  # Gitignored files a linked worktree cannot get from git but cannot run
  # without. Copied from the primary checkout when missing. Space-separated,
  # repo-relative. Example: ".env.local auth.json"
  WTO_COPY_FROM_PRIMARY=""

  # Gitignored build output (Shopware's public/theme and public/bundles, for
  # instance) cloned from the primary into a linked worktree whose directory is
  # missing or holds only placeholders (.gitkeep, .gitignore). A real copy made
  # cheap by copy-on-write (cp -c on APFS, --reflink=auto elsewhere), so a
  # worktree that recompiles never touches the primary's files. Unlike
  # WTO_LINK_TO_PRIMARY nothing is shared. Space-separated, repo-relative.
  # Left unset on purpose: unset means "the project type's default" (build
  # output for Shopware in wto_default_clone_dirs, empty for anything else), an
  # explicit value, including "", wins. A dir also in WTO_LINK_TO_PRIMARY is
  # never cloned; the link wins.
  unset WTO_CLONE_FROM_PRIMARY

  # Directories a linked worktree should SHARE with the primary rather than own
  # (user-uploaded media referenced by a shared database, for instance).
  # Replaced with a symlink to the primary. Space-separated, repo-relative.
  WTO_LINK_TO_PRIMARY=""

  # WTO_MOUNT_FROM_PRIMARY — directories bind-mounted from the primary into a
  # linked worktree's web container (see apply.sh 1c). Left unset on purpose:
  # unset means "the mode's default", an empty string means none.

  # Database strategy:
  #   off       leave DDEV's own per-project db container alone (default)
  #   isolated  one shared container, a SEPARATE database per checkout
  #   primary   one shared container, every worktree uses the PRIMARY
  #             checkout's database — no import, and the shop data is already
  #             there. Schema changes hit every checkout at once.
  #   primary-ddev
  #             no extra container: every linked worktree uses the primary
  #             checkout's OWN DDEV db container (ddev-<base>-db, database db),
  #             the one the primary itself runs on. Nothing to import and no
  #             drift. The primary checkout is never changed.
  #   clone     every linked worktree runs DDEV's own db on a copy-on-write
  #             clone of the primary's datadir, made in seconds before its
  #             first start (lib-clonedb.sh). Migrations stay in the worktree.
  WTO_DB_MODE="off"
  WTO_SHARED_DB=0          # legacy alias for WTO_DB_MODE=isolated
  WTO_SHARED_DB_CONTAINER=""
  WTO_DB_NAME=""           # primary-ddev only: the database inside the container (default db)
  # clone only: tables (space-separated, * wildcards) a worktree's db gets with
  # their structure but no rows. Setting it switches clone mode to one seed per
  # repo, dumped from the primary without pausing it (lib-clonedb.sh).
  WTO_DB_CLONE_SCHEMA_ONLY=""
  # How old the seed may get before the next clone rebuilds it: 24h, 3d, 2w,
  # a bare number of hours, or 0 for never.
  WTO_DB_SEED_MAX_AGE="7d"

  # How to write credentials into the env file. Laravel reads discrete DB_*
  # keys; Shopware reads a single DATABASE_URL.
  WTO_DB_ENV_STYLE="laravel"    # laravel | url
  # primary-ddev worktrees only: use the primary's redis with a db number pair of
  # their own instead of starting one. auto = when the env file has a
  # REDIS_CACHE_* key, 1 = always, 0 = never. WTO_REDIS_DATABASES is the number
  # of databases the redis serves (its default is 16).
  WTO_SHARE_REDIS="auto"
  WTO_REDIS_DATABASES=16
  # primary-ddev and clone worktrees only: use the primary's rabbitmq on a vhost
  # of their own. auto = when the env file has an amqp:// MESSENGER_*DSN.
  WTO_SHARE_RABBITMQ="auto"

  # Linked worktrees only: drop the fixed host ports of every add-on service
  # they still run (`ports: !reset []`), since the primary already publishes
  # them. 0 keeps them.
  WTO_RESET_PORTS=1
  # Magento clone worktrees on the primary's search: the indexers reindexed
  # once per fresh database. Add custom indexers that write to search here.
  WTO_MAGENTO_REINDEX="catalogsearch_fulltext"

  WTO_DB_ENV_FILE=".env"        # Shopware projects usually want .env.local
  # Default to DDEV's own dbserver image: a DDEV machine already has it, so
  # there is no registry pull, and it boots in about 5 seconds.
  WTO_SHARED_DB_IMAGE="ddev/ddev-dbserver-mysql-8.0:v1.25.3"
  WTO_SHARED_DB_USER="db"
  WTO_SHARED_DB_PASSWORD="db"
  WTO_STORE_ROOT="${WTO_STORE_ROOT:-$HOME/.cache/ddev-worktree-deps}"

  # THIS checkout's opt-in wins; the primary's is only a fallback.
  #
  # The fallback exists so a linked worktree sitting on an older commit does
  # not miss a freshly ADDED opt-in file and silently drop to name-only mode.
  # It used to be the other way round — the primary's file won whenever it
  # existed — which made a worktree unable to change policy at all. A repo
  # that had switched WTO_SHARE_DEPS off on a newer commit still got the
  # primary's stale WTO_SHARE_DEPS=1, so vendor/ and node_modules/ were
  # symlinked into the shared store against the checkout's own instruction.
  # Both documented store failures then fire: Mutagen discards writes to a
  # symlinked node_modules (pnpm reports success, the directory stays empty,
  # `tsc: not found`), and Pest's dirname-hop root derivation lands on a
  # nonexistent tests/ path inside the store.
  #
  # Reading the file this checkout actually has is also the only behaviour
  # that lets a worktree be used to TEST a change to the opt-in itself.
  local primary cfg
  primary="$(wto_primary_root "$root" 2>/dev/null || true)"
  cfg="$root/.ddev/worktree-optimizer.env"
  if [ ! -f "$cfg" ] && [ -n "$primary" ] && [ -f "$primary/.ddev/worktree-optimizer.env" ]; then
    cfg="$primary/.ddev/worktree-optimizer.env"
  fi

  [ -f "$cfg" ] || return 1
  # shellcheck disable=SC1091
  . "$cfg"
  [ "${WTO_ENABLED:-0}" = "1" ] || return 1
  # A trailing slash would put "<store>//<project>" into every symlink and
  # mount; keep one spelling so prune.sh and the reconcile case-match agree.
  WTO_STORE_ROOT="${WTO_STORE_ROOT%/}"

  if [ -z "${WTO_CLONE_FROM_PRIMARY+x}" ]; then
    WTO_CLONE_FROM_PRIMARY="$(wto_default_clone_dirs "$root")"
  fi

  # Back-compat: WTO_SHARED_DB=1 predates WTO_DB_MODE and meant "isolated".
  # An explicit WTO_DB_MODE always wins.
  if [ "$WTO_DB_MODE" = "off" ] && [ "${WTO_SHARED_DB:-0}" = "1" ]; then
    WTO_DB_MODE="isolated"
  fi
  # A mode chosen for this checkout (apply.sh --db-mode) beats the repo's.
  local own
  own="$(wto_checkout_mode "$root")"
  [ -z "$own" ] || WTO_DB_MODE="$own"
  case "$WTO_DB_MODE" in
    off|isolated|primary|primary-ddev|clone) ;;
    *) wto_die "WTO_DB_MODE must be off, isolated, primary, primary-ddev or clone (got: $WTO_DB_MODE)" ;;
  esac

  local base
  base="$(wto_base_name "$root")"
  if [ "$WTO_DB_MODE" = "primary-ddev" ] || [ "$WTO_DB_MODE" = "clone" ]; then
    WTO_SHARED_DB_CONTAINER="${WTO_SHARED_DB_CONTAINER:-$(wto_primary_container "$root" db)}"
  else
    WTO_SHARED_DB_CONTAINER="${WTO_SHARED_DB_CONTAINER:-${base}-shared-db}"
  fi
  return 0
}

# wto_checkout_mode_file <root> - where apply.sh --db-mode saves this
# checkout's own choice: its own git dir (.git/worktrees/<id>/ for a linked
# worktree), so the choice survives every later ddev start and goes away with
# the worktree.
wto_checkout_mode_file() {
  local g
  g="$(git -C "$1" rev-parse --absolute-git-dir 2>/dev/null)" || return 1
  printf '%s/wto-db-mode' "$g"
}

# wto_checkout_mode <root> - this checkout's saved mode, empty when none.
wto_checkout_mode() {
  local f
  f="$(wto_checkout_mode_file "$1")" || return 0
  [ -f "$f" ] && tr -d '[:space:]' < "$f"
  return 0
}

# wto_save_checkout_mode <root> <mode|default> - save it; "default" forgets it.
wto_save_checkout_mode() {
  local f
  f="$(wto_checkout_mode_file "$1")" || return 0
  if [ "$2" = "default" ]; then rm -f "$f"; else printf '%s\n' "$2" > "$f"; fi
}

# wto_db_name <root> — the database this checkout must use, given the mode.
#
# isolated     -> one per checkout, keyed on the ddev project name.
# primary      -> the primary checkout's database, shared by every worktree.
# primary-ddev -> "db" (or WTO_DB_NAME), inside the primary's own DDEV db container.
wto_db_name() {
  local root="$1" src
  # DDEV's own db container always holds a database called "db" unless the
  # repo names another one.
  case "${WTO_DB_MODE:-off}" in primary-ddev|clone) printf '%s' "${WTO_DB_NAME:-db}"; return ;; esac
  if [ "${WTO_DB_MODE:-off}" = "primary" ]; then
    src="$(wto_primary_root "$root" 2>/dev/null || true)"
    [ -n "$src" ] || src="$root"
  else
    src="$root"
  fi
  wto_project_name "$src" | tr '-' '_' | cut -c1-60
}

# wto_pma_override_path <root> — where the phpmyadmin repoint override lives.
wto_pma_override_path() { printf '%s/.ddev/docker-compose.zz-worktree.yaml' "$1"; }

# wto_write_pma_override <root> <container> — point this repo's OWN
# phpmyadmin add-on (docker-compose.phpmyadmin.yaml), if it has one, at the
# shared database container instead of its default, local, idle "db". Compose
# merges `environment:` per key across files — unlike `depends_on:`, which
# unions the arrays instead of replacing them — so this file does not disturb
# the add-on's own `depends_on: db`, and the add-on never has to be removed.
#
# Returns 0 and writes the override when a local phpmyadmin add-on exists.
# Returns 1 and removes any stale override otherwise — the caller then knows
# to fall back to its own standalone phpmyadmin, or that none is needed.
wto_write_pma_override() {
  local root="$1" container="${2:-}" local_pma override
  local_pma="$root/.ddev/docker-compose.phpmyadmin.yaml"
  override="$(wto_pma_override_path "$root")"
  if [ -n "$container" ] && [ -f "$local_pma" ] && grep -qE '^\s*phpmyadmin\s*:' "$local_pma"; then
    {
      echo "# Generated by the ddev-worktree-optimizer plugin (apply.sh) — do not edit."
      echo "# Points this repo's own phpmyadmin add-on at the shared database instead"
      echo "# of the local, idle one. Delete it and re-run apply.sh to regenerate."
      echo "services:"
      echo "  phpmyadmin:"
      echo "    environment:"
      echo "      - PMA_HOST=${container}"
    } > "$override"
    return 0
  fi
  rm -f "$override"
  return 1
}

# The repo's own add-on compose files; the plugin's generated ones are skipped.
wto_compose_files() {
  local f
  for f in "$1"/.ddev/docker-compose*.y*ml; do
    [ -f "$f" ] || continue
    case "$(basename "$f")" in docker-compose.zz-worktree*|docker-compose.deps.*) continue ;; esac
    printf '%s\n' "$f"
  done
}

# wto_compose_services <root> — the service names the repo's add-on compose
# files define, one per line.
wto_compose_services() {
  local f
  while IFS= read -r f; do
    awk '
      /^services:/ { s = 1; next }
      /^[^ #]/ { s = 0 }
      s && /^  [A-Za-z0-9_.-]+:/ { n = $1; sub(/:.*/, "", n); print n }
    ' "$f"
  done <<EOF
$(wto_compose_files "$1")
EOF
}

# wto_db_dependents <root> — the services that declare depends_on: db (list,
# map or inline form).
wto_db_dependents() {
  local f
  while IFS= read -r f; do
    awk '
      /^services:/ { s = 1; next }
      /^[^ #]/ { s = 0 }
      !s { next }
      /^  [A-Za-z0-9_.-]+:/ { n = $1; sub(/:.*/, "", n); d = 0; next }
      /^    depends_on:[[:space:]]*\[/ { l = $0; gsub(/["\047 ]/, "", l); if (l ~ /[\[,]db[\],]/) print n; next }
      /^    depends_on:/ { d = 1; next }
      /^    [^ ]/ { d = 0 }
      d && /^      (- *)?["\047]?db["\047]?:?[[:space:]]*(#.*)?$/ { print n }
    ' "$f"
  done <<EOF
$(wto_compose_files "$1")
EOF
}

# wto_idle_override_path <root> — the override that switches idle services off.
wto_idle_override_path() { printf '%s/.ddev/docker-compose.zz-worktree-idle.yaml' "$1"; }

# wto_write_idle_override <root> <service>... — switch the named services off
# with a compose profile nothing activates, so `ddev start` never starts them.
# Only services the repo really defines are listed (the rest are ignored);
# writes nothing and removes a stale file when none is left. Returns 0 when a
# file was written. Prints the services it switched off, one per line.
wto_write_idle_override() {
  local root="$1" override s off=() defined dependents
  shift
  override="$(wto_idle_override_path "$root")"
  defined="$(wto_compose_services "$root")"
  dependents="$(wto_db_dependents "$root")"
  for s in "$@"; do
    printf '%s\n' "$defined" | grep -qx "$s" && off+=("$s")
  done
  if [ "${#off[@]}" -eq 0 ]; then rm -f "$override"; return 1; fi
  {
    echo "# Generated by the ddev-worktree-optimizer plugin (apply.sh) — do not edit."
    echo "# Switches off services that would sit idle in a primary-ddev worktree; the"
    echo "# primary's own ones are used instead. Re-run apply.sh with another"
    echo "# --db-mode to remove it."
    echo "services:"
    for s in "${off[@]}"; do
      echo "  ${s}:"
      echo "    profiles: [wto-disabled]"
      # DDEV validates every service, profiles or not, so a switched-off add-on
      # that keeps depends_on: db breaks the project once the db is omitted.
      printf '%s\n' "$dependents" | grep -qx "$s" && echo "    depends_on: !reset []"
    done
  } > "$override"
  printf '%s\n' "${off[@]}"
}

# wto_ddev_projects — "name<TAB>approot" for every project in ddev's list.
wto_ddev_projects() {
  local list="${WTO_DDEV_PROJECT_LIST:-$HOME/.ddev/project_list.yaml}"
  [ -r "$list" ] || return 0
  awk '
    /^[^[:space:]#][^:]*:/ { k = $0; sub(/:.*/, "", k); gsub(/["\047]/, "", k); next }
    /^[[:space:]]+approot:/ { a = $0; sub(/^[[:space:]]+approot:[[:space:]]*/, "", a); gsub(/^["\047]|["\047][[:space:]]*$/, "", a); print k "\t" a }
  ' "$list"
}

# wto_register_nested <root> <name> — DDEV 1.25 resolves an unregistered project
# that sits inside a registered one to the OUTER project (skipNestedProject), so
# `ddev start` in <primary>/.claude/worktrees/<id> would start the primary. A
# registered nested project is used as itself, so add this checkout to ddev's
# list when a registered project contains it. Never rewrites an existing entry.
# The list is shared by every ddev project on the machine: the check and the
# append run under a lock, and the entry is appended, never written via rename.
wto_register_nested() {
  local root="$1" name="$2" list
  list="${WTO_DDEV_PROJECT_LIST:-$HOME/.ddev/project_list.yaml}"
  [ -w "$list" ] || return 0
  wto_lock_entry "$list" "${WTO_LOCK_WAIT:-120}" \
    || wto_die "cannot lock $list to register ddev project '$name'; without it ddev start here starts the project around it"
  wto_register_nested_locked "$root" "$name" "$list"
  wto_unlock_entry "$list"
}

wto_register_nested_locked() {
  local root="$1" name="$2" list="$3" n a outer=""
  while IFS=$'\t' read -r n a; do
    [ -n "$n" ] || continue
    [ "$a" = "$root" ] && return 0
    [ "$n" = "$name" ] && return 0
    case "$root/" in "${a%/}/"*) outer="$a" ;; esac
  done <<EOF
$(wto_ddev_projects)
EOF
  [ -n "$outer" ] || return 0
  [ -z "$(tail -c 1 "$list")" ] || echo >> "$list"
  printf '%s:\n    approot: %s\n' "$name" "$root" >> "$list"
  wto_log "registered ddev project '$name' at $root: it sits inside $outer, which ddev would start instead"
}

# wto_dotenv_value <root> <key> — the effective value of KEY the way Symfony
# Dotenv resolves it: .env, .env.local, .env.<APP_ENV>, .env.<APP_ENV>.local,
# later files win. APP_ENV comes from the process, else from .env/.env.local,
# else "dev". Prints nothing (rc 1) when no file sets the key.
wto_dotenv_value() {
  local root="$1" key="$2" app_env f v found=1 out=""
  app_env="${APP_ENV:-}"
  if [ -z "$app_env" ]; then
    for f in "$root/.env" "$root/.env.local"; do
      [ -f "$f" ] || continue
      v="$(wto_env_value "$f" APP_ENV)"
      [ -z "$v" ] || app_env="$v"
    done
  fi
  app_env="${app_env:-dev}"
  for f in "$root/.env" "$root/.env.local" "$root/.env.$app_env" "$root/.env.$app_env.local"; do
    [ -f "$f" ] || continue
    grep -qE "^(export[[:space:]]+)?${key}=" "$f" || continue
    v="$(sed -E 's/^export[[:space:]]+//' "$f" | awk -v k="$key" 'index($0, k "=") == 1 { v = substr($0, length(k) + 2) } END { print v }')"
    v="$(printf '%s' "$v" | sed -E "s/[[:space:]]+#.*$//; s/^[\"']//; s/[\"'][[:space:]]*$//")"
    out="$v"; found=0
  done
  [ "$found" = "0" ] && printf '%s' "$out"
  return "$found"
}

# wto_search_unused <root> — 0 when this checkout does not use Elasticsearch/
# OpenSearch, so its search container can go. WTO_SEARCH=off forces that,
# WTO_SEARCH=on forbids it. Otherwise SHOPWARE_ES_ENABLED has to be set and
# falsy and SHOPWARE_ADMIN_ES_ENABLED unset or falsy; anything else keeps it.
wto_search_unused() {
  local root="$1" v
  # Magento 2.4 cannot run without its search engine, so it is never "unused";
  # for magento2 WTO_SEARCH only decides whether a clone worktree shares the
  # primary's (lib-magento.sh).
  [ "$(wto_project_type "$root")" = "magento2" ] && return 1
  case "${WTO_SEARCH:-auto}" in
    off|0|no) return 0 ;;
    on|1|yes) return 1 ;;
  esac
  # A real env var (DDEV web_environment) beats the dotenv files: in doubt, on.
  wto_ddev_sets_env "$root" SHOPWARE_ES_ENABLED && return 1
  wto_ddev_sets_env "$root" SHOPWARE_ADMIN_ES_ENABLED && return 1
  v="$(wto_dotenv_value "$root" SHOPWARE_ES_ENABLED)" || return 1
  wto_env_falsy "$v" || return 1
  v="$(wto_dotenv_value "$root" SHOPWARE_ADMIN_ES_ENABLED)" || return 0
  wto_env_falsy "$v"
}

# wto_ddev_sets_env <root> <key> — 0 when a .ddev/config*.yaml line sets KEY=...
# (web_environment, .ddev/.env, a compose environment). DDEV hands those to the app as real environment variables,
# which Symfony Dotenv lets win over every dotenv file.
wto_ddev_sets_env() {
  local f
  # config*.yaml (web_environment), .ddev/.env and .env.web (`ddev dotenv set`)
  # and a web `environment:` in an add-on compose file. A false match only keeps
  # search on. The plugin's own generated compose files never hold the key.
  for f in "$1"/.ddev/config*.y*ml "$1"/.ddev/.env "$1"/.ddev/.env.* "$1"/.ddev/docker-compose.*.y*ml; do
    [ -f "$f" ] || continue
    case "$(basename "$f")" in docker-compose.zz-worktree*|docker-compose.deps.*) continue ;; esac
    grep -qE "(^|[^A-Za-z0-9_])$2[[:space:]]*=" "$f" && return 0
  done
  return 1
}

# wto_project_search_service <root> <env_file> — "opensearch" or "elasticsearch",
# whichever search this checkout has: the add-on's compose service, else the
# host an earlier apply (or a drifted env file) names in OPENSEARCH_URL.
# Prints nothing when it has none.
wto_project_search_service() {
  local compose_services current_search_url svc
  compose_services="$(wto_compose_services "$1")"
  current_search_url="$(wto_env_value "$2" OPENSEARCH_URL)"
  for svc in opensearch elasticsearch; do
    if printf '%s\n' "$compose_services" | grep -qx "$svc"; then printf '%s' "$svc"; return 0; fi
    case "$current_search_url" in *-"$svc":*) printf '%s' "$svc"; return 0 ;; esac
  done
  return 0
}

# wto_env_falsy <value> — a Symfony bool env that is false.
wto_env_falsy() {
  case "$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')" in
    0|false|off|no|"") return 0 ;;
    *) return 1 ;;
  esac
}

# wto_primary_pma_url <root> — https URL of the primary's phpmyadmin add-on,
# empty when the primary has none.
wto_primary_pma_url() {
  local p f port
  p="$(wto_primary_root "$1" 2>/dev/null || true)"
  [ -n "$p" ] || return 0
  wto_compose_services "$p" | grep -qx phpmyadmin || return 0
  port="$(cat "$p"/.ddev/docker-compose.phpmyadmin.y*ml 2>/dev/null \
    | sed -nE 's/.*HTTPS_EXPOSE=([0-9]+):.*/\1/p' | head -n 1)"
  printf 'https://%s:%s' "$(wto_worktree_host "$p")" "${port:-8037}"
}

# wto_ensure_mutagen_ignore <root> <dir> — make sure Mutagen never syncs a
# shared, bind-mounted directory (vendor, node_modules, ...): syncing and
# bind-mounting the same path fight each other.
#
# `.ddev/mutagen/mutagen.yml` is ONE file, committed and shared by every
# checkout of the repo — DDEV has no per-checkout override for it the way
# config.*.yaml has. Editing it in the repo would stop Mutagen syncing that
# directory for every developer, including ones who never share deps and
# whose host copy would otherwise silently go stale. So this patches the
# CHECKOUT'S OWN working-tree copy of the file, then marks it
# --skip-worktree so `git status` never shows the edit — the repo's
# committed file, and every other checkout, are untouched.
wto_ensure_mutagen_ignore() {
  local root="$1" dir="$2" mfile rel entry indent pad tmp
  mfile="$root/.ddev/mutagen/mutagen.yml"
  [ -f "$mfile" ] || return 0
  entry="/${dir}"
  grep -qE "^[[:space:]]*-[[:space:]]*[\"']?${entry}[\"']?[[:space:]]*\$" "$mfile" && return 0

  # Match an existing list item's indentation under `ignore: / paths:`; fall
  # back to 8 spaces, the convention every WEXO repo's mutagen.yml uses today.
  # Require `ignore:` first — a bare `paths:` match alone could as easily hit
  # some other stanza's own `paths:` key.
  indent="$(awk '
    /^[[:space:]]*ignore:[[:space:]]*$/{ig=1}
    ig && /^[[:space:]]*paths:[[:space:]]*$/{f=1;next}
    f && /^[[:space:]]*-/{match($0,/^[ ]*/); print RLENGTH; exit}
  ' "$mfile")"
  [ -n "$indent" ] || indent=8
  pad="$(printf '%*s' "$indent" '')"

  tmp="$(mktemp)"
  awk -v pad="$pad" -v entry="$entry" '
    { print }
    /^[[:space:]]*ignore:[[:space:]]*$/ && !done { ig=1 }
    ig && /^[[:space:]]*paths:[[:space:]]*$/ && !done { print pad "- \"" entry "\""; done=1 }
  ' "$mfile" > "$tmp"
  mv "$tmp" "$mfile"
  wto_log "mutagen: ignoring $entry in this checkout only"

  rel=".ddev/mutagen/mutagen.yml"
  if git -C "$root" rev-parse --is-inside-work-tree >/dev/null 2>&1 \
    && git -C "$root" ls-files --error-unmatch "$rel" >/dev/null 2>&1; then
    git -C "$root" update-index --skip-worktree "$rel" 2>/dev/null || true
  fi
}

# Files this plugin and ddev itself generate inside .ddev/. Anchored and exact
# so a project's own tracked files under .ddev/ stay visible in git status.
WTO_EXCLUDE_BEGIN="# >>> ddev-worktree-optimizer (generated, do not edit)"
WTO_EXCLUDE_END="# <<< ddev-worktree-optimizer"
wto_exclude_patterns() {
  cat <<'EOP'
/.ddev/docker-compose.deps.yaml
/.ddev/docker-compose.zz-worktree.yaml
/.ddev/docker-compose.zz-worktree-idle.yaml
/.ddev/docker-compose.zz-worktree-ports.yaml
/.ddev/config.worktree-optimizer.local.yaml
/.ddev/wto-worktree-domains.sql
/.ddev/wto-magento-reindex.sh
/.ddev/wto-magento-deploy.php
/.ddev/config.local.yaml
/.ddev/.ddev-docker-compose-base.yaml
/.ddev/.ddev-docker-compose-full.yaml
/.ddev/.webimageBuild/
/.ddev/.dbimageBuild/
EOP
}

# wto_ensure_git_exclude <root>: keep the generated files above out of git
# status in every worktree. Writes one marked block into git's shared
# info/exclude (read by the primary checkout and all linked worktrees) and
# rewrites it in place on later runs, so it never duplicates. Content outside
# the block is left alone.
wto_ensure_git_exclude() {
  local root="$1" common file tmp want
  common="$(git -C "$root" rev-parse --git-common-dir 2>/dev/null)" || return 0
  [ -n "$common" ] || return 0
  case "$common" in /*) ;; *) common="$root/$common" ;; esac
  file="$common/info/exclude"
  want="$(printf '%s\n%s\n%s' "$WTO_EXCLUDE_BEGIN" "$(wto_exclude_patterns)" "$WTO_EXCLUDE_END")"
  if [ -f "$file" ] && grep -qxF "$WTO_EXCLUDE_BEGIN" "$file"; then
    [ "$(awk -v b="$WTO_EXCLUDE_BEGIN" -v e="$WTO_EXCLUDE_END" '$0==b{f=1} f{print} $0==e{f=0}' "$file")" = "$want" ] && return 0
    tmp="$(mktemp)"
    awk -v b="$WTO_EXCLUDE_BEGIN" -v e="$WTO_EXCLUDE_END" '$0==b{f=1} !f{print} $0==e{f=0}' "$file" > "$tmp"
    printf '%s\n' "$want" >> "$tmp"
  else
    mkdir -p "$common/info" || return 0
    tmp="$(mktemp)"
    { [ -f "$file" ] && cat "$file"; printf '%s\n' "$want"; } > "$tmp"
  fi
  cat "$tmp" > "$file" 2>/dev/null || wto_log "could not update $file"
  rm -f "$tmp"
}

# wto_drop_mutagen_ignore <root> <dir> — the counterpart of
# wto_ensure_mutagen_ignore. Removes the ignore entry this plugin added for
# <dir> in THIS checkout, so a checkout that stops sharing a directory syncs it
# again. Leaves any other entry alone, and leaves the file untouched when the
# entry is not there.
wto_drop_mutagen_ignore() {
  local root="$1" dir="$2" mfile entry tmp rel committed
  mfile="$root/.ddev/mutagen/mutagen.yml"
  [ -f "$mfile" ] || return 0
  entry="/${dir}"
  grep -qE "^[[:space:]]*-[[:space:]]*[\"']?${entry}[\"']?[[:space:]]*\$" "$mfile" || return 0

  # An entry the repo commits itself is not ours to remove. ai-studio-template
  # commits "/node_modules" because it bind-mounts that path in every mode;
  # stripping it on an opt-out would make Mutagen start syncing a bind mount.
  rel=".ddev/mutagen/mutagen.yml"
  committed="$(git -C "$root" show "HEAD:$rel" 2>/dev/null || true)"
  if printf '%s\n' "$committed" \
    | grep -qE "^[[:space:]]*-[[:space:]]*[\"']?${entry}[\"']?[[:space:]]*\$"; then
    # The plugin may have added this entry before the repo committed it too.
    # If the file now matches HEAD again, clear --skip-worktree, as the normal
    # path below does, so later upstream edits to mutagen.yml still arrive.
    if [ "$committed" = "$(cat "$mfile")" ]; then
      git -C "$root" update-index --no-skip-worktree "$rel" 2>/dev/null || true
    fi
    return 0
  fi

  tmp="$(mktemp)"
  grep -vE "^[[:space:]]*-[[:space:]]*[\"']?${entry}[\"']?[[:space:]]*\$" "$mfile" > "$tmp"
  mv "$tmp" "$mfile"
  wto_log "mutagen: no longer ignoring $entry in this checkout"

  # If that was the last plugin-added entry, the file now matches the
  # committed version again — clear --skip-worktree so a later upstream change
  # to mutagen.yml reaches this checkout on the next pull. --skip-worktree
  # makes `git diff`/`status` blind to this very file, so compare against
  # HEAD's blob directly rather than asking git whether it changed. A checkout
  # still ignoring another dir keeps a real diff from the committed file, so
  # this guard leaves the flag set for it.
  if git -C "$root" rev-parse --is-inside-work-tree >/dev/null 2>&1 \
    && git -C "$root" ls-files --error-unmatch "$rel" >/dev/null 2>&1; then
    committed="$(git -C "$root" show "HEAD:$rel" 2>/dev/null || true)"
    if [ "$committed" = "$(cat "$mfile")" ]; then
      git -C "$root" update-index --no-skip-worktree "$rel" 2>/dev/null || true
    fi
  fi
}

# ---- which lockfile a checkout's own dependency tree belongs to --------------
#
# A checkout's real vendor/ or node_modules/ stays behind when its lockfile
# changes (a pull, a branch switch) until its package manager runs again. It
# must not seed the store entry for the NEW hash then: every later worktree
# would clone the old tree under the new lockfile's name. So apply.sh records
# the hash each tree was cloned or seeded for, in the checkout's own git dir
# (per worktree, never shown by git status), and only a tree whose record
# matches the current hash may seed. No record means the dir predates 1.3 and
# was never managed; it is trusted, as every earlier version did.

# wto_dep_state <root> <dir> — the record's path.
wto_dep_state() {
  local g
  g="$(git -C "$1" rev-parse --absolute-git-dir 2>/dev/null)" || return 1
  printf '%s/wto-deps/%s' "$g" "$2"
}

# wto_dir_inode <path> — the directory's inode number (portable: ls -di).
wto_dir_inode() { ls -di "$1" 2>/dev/null | awk '{print $1}'; }

# wto_record_dep_hash <root> <dir> <hash> — note that <dir>, as it exists now,
# belongs to <hash>. An empty <hash> clears the record.
#
# The record carries the directory's inode too. A dir that was deleted and
# recreated (rm -rf + a fresh install, `npm ci`) is a new tree the plugin did
# not make, so its record no longer applies and it is trusted again — only a
# tree the plugin put in place, left over from an older lockfile, is refused.
wto_record_dep_hash() {
  local f
  f="$(wto_dep_state "$1" "$2")" || return 0
  if [ -z "$3" ]; then rm -f "$f"; return 0; fi
  mkdir -p "$(dirname "$f")" && printf '%s %s\n' "$3" "$(wto_dir_inode "$1/$2")" > "$f"
}

# wto_dep_can_seed <root> <dir> <hash> — may this checkout's <dir> seed <hash>?
wto_dep_can_seed() {
  local f rec_hash rec_ino
  f="$(wto_dep_state "$1" "$2")" || return 0
  [ -f "$f" ] || return 0
  read -r rec_hash rec_ino < "$f" || return 0
  [ "$rec_ino" = "$(wto_dir_inode "$1/$2")" ] || return 0
  [ "$rec_hash" = "$3" ]
}

# wto_entry_hash <entry> — the 12-hex hash at the end of <dir>-<hash>.
wto_entry_hash() {
  case "$1" in *-[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]) printf '%s' "${1##*-}" ;; esac
}

# wto_clone_tree <src> <dst> — copy the directory <src> to the new path <dst>.
#
# A clone first: `cp -c` is APFS clonefile (macOS), `--reflink=auto` the same
# on btrfs/xfs (GNU). Both are copy-on-write, so a 400 MB tree costs a few MB of
# metadata and a few seconds, and a later write to either side copies only the
# blocks it touches. A plain copy is the last resort. Symlinks are copied as
# symlinks (cp -R never follows them), so relative .bin shims stay relative.
#
# Goes through <dst>.tmp.<pid> and one mv, so a reader never sees a half tree
# and a crash leaves only a tmp that prune.sh can reclaim. Refuses an existing
# <dst> — the caller decides what, if anything, gets replaced.
wto_clone_tree() {
  local src="$1" dst="$2" tmp
  [ -d "$src" ] || return 1
  [ -e "$dst" ] || [ -L "$dst" ] && return 1
  tmp="$dst.tmp.$$"
  rm -rf "$tmp"
  if cp -Rc "$src" "$tmp" 2>/dev/null \
    || { rm -rf "$tmp"; cp -R --reflink=auto "$src" "$tmp" 2>/dev/null; } \
    || { rm -rf "$tmp"; cp -R "$src" "$tmp"; }; then
    mv "$tmp" "$dst" && return 0
  fi
  rm -rf "$tmp"
  return 1
}

wto_is_store_link() {
  local dir="$1" target="$2" entry
  case "$target" in "${WTO_STORE_ROOT:?}"/*) return 0 ;; esac
  entry="$(wto_store_entry_of "$target" "$dir")"
  case "$(basename "${entry:-}")" in
    "$(basename "$dir")"-*) return 0 ;;
  esac
  return 1
}

# wto_unshare_dep <root> <dir> [keep-ignore] — give <dir> back to this checkout.
#
# Only acts when <dir> is a symlink INTO the shared store; anything else is
# already the checkout's own and is left untouched. The store keeps its copy —
# other checkouts on the same lockfile hash are still pointing at it — so this
# copies out rather than moves.
#
# Needed because a checkout that stops sharing used to keep the symlink while
# apply.sh removed the dependency mount from docker-compose.deps.yaml. The host
# path then resolved to a directory the container had no mount for, so the
# container saw no vendor/ or node_modules/ at all.
#
# With <keep-ignore> = 1 the directory stays plugin-managed (bind-mounted, so
# still Mutagen-ignored) — that is how apply.sh converts a checkout from the
# old symlink layout to its own clone.
wto_unshare_dep() {
  local root="$1" dir="$2" keep="${3:-0}" path target
  path="$root/$dir"
  [ -L "$path" ] || return 0
  target="$(readlink "$path")"
  case "$target" in /*) ;; *) target="$(dirname "$path")/$target" ;; esac
  wto_is_store_link "$dir" "$target" || return 0

  # Clone next to the link, then swap: the link is only removed once the copy
  # is complete. A target pruned away leaves an empty dir for an install to fill.
  # The staging name carries our pid, so it can never be someone's real dir.
  local stage="$path.wto-unshare.$$"
  if [ -d "$target" ]; then
    wto_clone_tree "$target" "$stage" || {
      wto_log "could not materialise $dir from $target — leaving the symlink"
      return 1
    }
  else
    mkdir "$stage" || return 1
  fi
  rm -f "$path"
  mv "$stage" "$path"
  # The tree is a copy of the entry it pointed at, so it belongs to that hash.
  wto_record_dep_hash "$root" "$dir" "$(wto_entry_hash "$(wto_store_entry_of "$target" "$dir")")"
  [ "$keep" = "1" ] || wto_drop_mutagen_ignore "$root" "$dir"
  wto_log "unshared $dir — now a real directory in this checkout"
}

# wto_store_entry_of <target> [dir] — the store entry a <dir> symlink target
# belongs to: the nested leaf's parent (<dir>-<hash>/<dir> -> <dir>-<hash>), or a
# pre-nesting flat entry itself. A multi-segment <dir> (app/vendor) is stripped
# from the target's end first. Prints nothing for anything else.
wto_store_entry_of() {
  local t="$1" dir="${2:-}" hex='[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]'
  case "$dir" in */*) case "$t" in */"$dir") t="${t%/"$dir"}/$(basename "$dir")" ;; esac ;; esac
  # shellcheck disable=SC2254
  case "$(basename "$t")" in *-$hex) printf '%s' "$t"; return 0 ;; esac
  # shellcheck disable=SC2254
  case "$(basename "$(dirname "$t")")" in *-$hex) printf '%s' "$(dirname "$t")" ;; esac
}

# wto_mark_store_use <target> <root> — note that <root> uses the store entry
# at <target> (normally the seed its <dir> was cloned from; a live symlink only
# for a checkout still on the pre-1.3 layout, mid-migration), and bump the
# entry's mtime.
#
# prune.sh finds users through ddev's project list and `git worktree list`. A
# checkout that drops out of both (`ddev stop --unlist`, a primary that was
# `ddev delete`d but kept) would otherwise leave its entry looking unused. The
# record is only a hint — prune.sh still checks that the recorded root really
# uses it. The touch makes prune's age gate mean "unused for N hours"
# instead of "seeded N hours ago". Call it holding wto_lock_entry.
#
# A nested entry keeps its records in <entry>/.users/. A pre-nesting flat entry
# IS the dependency directory, so its records sit beside it instead, in
# <project>/.users/<entry-name>/ — both are four levels below the store root,
# which is where prune.sh looks.
wto_mark_store_use() {
  local target="$1" root="$2" entry dir id
  entry="$(wto_store_entry_of "$target")"
  [ -n "$entry" ] && [ -d "$entry" ] || return 0
  if [ "$entry" = "$target" ]; then
    dir="$(dirname "$entry")/.users/$(basename "$entry")"
  else
    dir="$entry/.users"
  fi
  id="$(printf '%s' "$root" | shasum -a 256 | cut -c1-16)"
  mkdir -p "$dir" && printf '%s\n' "$root" > "$dir/$id"
  touch "$entry"
}

# wto_pid_alive <pid> — kill -0 fails with EPERM for another user's live
# process too; only ESRCH means it is gone.
wto_pid_alive() {
  local err
  err="$(kill -0 "$1" 2>&1)" && return 0
  case "$err" in *"No such process"*|*"no such process"*) return 1 ;; esac
  return 0
}

# wto_lock_entry <entry> [<wait-seconds>] — take the per-entry mutex that
# apply.sh and prune.sh share, an atomic mkdir of <entry>.lock beside the
# entry. apply.sh holds it from "does the entry exist" until it has linked and
# touched it; prune.sh holds it from its final re-check until it has renamed
# the entry out of the way. Either side then sees the other's result, never a
# half-state. A lock whose holder died is broken. Returns 1 if still held after
# <wait-seconds> (default 0: try once) — apply.sh then stops rather than touch
# the entry unlocked (WTO_LOCK_WAIT, default 120s) — and 2 if the lock cannot
# be created at all, e.g. because the entry's project dir no longer exists.
wto_lock_entry() {
  local lock="$1.lock" tries="${2:-0}" holder
  while :; do
    if mkdir "$lock" 2>/dev/null; then
      printf '%s\n' "$$" > "$lock/pid"
      return 0
    fi
    # mkdir failed for some other reason than "held" (e.g. the entry's project
    # dir is gone) — there is nothing to wait for.
    [ -d "$lock" ] || return 2
    holder="$(cat "$lock/pid" 2>/dev/null || true)"
    if { [ -n "$holder" ] && ! wto_pid_alive "$holder"; } \
       || { [ -z "$holder" ] && [ -n "$(find "$lock" -maxdepth 0 -mmin +1 2>/dev/null)" ]; }; then
      rm -rf "$lock"
      continue
    fi
    [ "$tries" -gt 0 ] || return 1
    tries=$((tries - 1))
    sleep 1
  done
}

wto_unlock_entry() { rm -rf "$1.lock"; }

# wto_lock_hash <root> <lockfile> — short content hash of a lockfile.
wto_lock_hash() {
  [ -f "$1/$2" ] || return 1
  shasum -a 256 "$1/$2" | cut -c1-12
}

# wto_project_name <root> — the ddev project name this checkout must use.
wto_project_name() {
  local root="$1" base slug name max
  base="$(wto_base_name "$root")"
  if ! wto_is_linked_worktree "$root"; then
    printf '%s' "$base"
    return
  fi
  slug="$(wto_worktree_slug "$root")"
  name="${base}-${slug}"
  if [ "${#name}" -gt 63 ]; then
    # ddev caps project names at 63 chars. Trim the base, never the slug — the
    # slug is what makes this worktree unique, so truncating it would recreate
    # the very collision this exists to prevent.
    max=$((63 - ${#slug} - 1))
    if [ "$max" -lt 1 ]; then name="${slug:0:63}"; else name="${base:0:$max}-${slug}"; fi
  fi
  printf '%s' "$name"
}

# ---- primary-ddev: the primary checkout's own DDEV containers ---------------

# wto_project_type <root> — the ddev project type (shopware6, laravel, ...).
wto_project_type() {
  awk -F': *' '/^type:/ {print $2; exit}' "$1/.ddev/config.yaml" 2>/dev/null | tr -d '"'"'"'' | tr -d '[:space:]'
}

# wto_is_shopware <root>: a Shopware project: ddev type shopware6, or
# shopware/core in composer.json.
wto_is_shopware() {
  [ "$(wto_project_type "$1")" = "shopware6" ] \
    || grep -q '"shopware/core"' "$1/composer.json" 2>/dev/null
}

# wto_default_clone_dirs <root>: the default WTO_CLONE_FROM_PRIMARY list. Build
# output only: public/media and public/thumbnail are uploaded/generated data.
wto_default_clone_dirs() {
  if wto_is_shopware "$1"; then
    printf '%s' "public/theme public/bundles public/css public/js public/fonts"
  fi
}

# wto_ddev_tld <root> — project_tld, or DDEV's default.
wto_ddev_tld() {
  local t
  t="$(awk -F': *' '/^project_tld:/ {print $2; exit}' "$1/.ddev/config.yaml" 2>/dev/null | tr -d '"'"'"'' | tr -d '[:space:]')"
  printf '%s' "${t:-ddev.site}"
}

# wto_primary_container <root> <service> — ddev-<primary base name>-<service>.
wto_primary_container() {
  local p
  p="$(wto_primary_root "$1" 2>/dev/null || true)"
  printf 'ddev-%s-%s' "$(wto_base_name "${p:-$1}")" "$2"
}

wto_container_running() {
  [ "$(docker container inspect -f '{{.State.Running}}' "$1" 2>/dev/null)" = "true" ]
}

# wto_yaml_list <file> <key> — the items of a top-level YAML list, flow
# ([a, b]) or block style. Enough YAML for DDEV's hostname lists, no more.
wto_yaml_list() {
  [ -f "$1" ] || return 0
  awk -v k="$2" '
    function clean(x) { gsub(/^[[:space:]"\047]+|[[:space:]"\047]+$/, "", x); return x }
    !inl && index($0, k ":") == 1 {
      v = substr($0, length(k) + 2); sub(/[[:space:]]+#.*/, "", v); v = clean(v)
      if (v ~ /^\[/) {
        gsub(/[][]/, "", v); n = split(v, a, ",")
        for (i = 1; i <= n; i++) { x = clean(a[i]); if (x != "") print x }
        exit
      }
      inl = 1; next
    }
    inl && /^[[:space:]]*-/ { x = $0; sub(/^[[:space:]]*-/, "", x); sub(/[[:space:]]+#.*/, "", x); print clean(x); next }
    inl && /^[[:space:]]*(#.*)?$/ { next }
    inl { exit }
  ' "$1"
}

# wto_ddev_config_files <root> — the repo's own .ddev/config.yaml and
# config.*.yaml, one per line, without the ones this plugin or wexo-cli
# generate (a worktree's config.local.yaml holds its MAPPED hostnames).
wto_ddev_config_files() {
  local f
  for f in "$1/.ddev/config.yaml" "$1"/.ddev/config.*.yaml; do
    [ -f "$f" ] || continue
    case "$(basename "$f")" in
      config.local.yaml|config.worktree-optimizer.local.yaml|config.wexo-worktree.local.yaml) continue ;;
    esac
    printf '%s\n' "$f"
  done
}

# wto_primary_hosts <primary-root> — every hostname the primary checkout
# answers on: <name>.<tld>, additional_hostnames and additional_fqdns, from its
# config.yaml and config.*.yaml. Wildcards and anything that is not a plain
# hostname are dropped, which also keeps the values safe to put into SQL.
wto_primary_hosts() {
  local p="$1" tld f
  tld="$(wto_ddev_tld "$p")"
  {
    printf '%s.%s\n' "$(wto_base_name "$p")" "$tld"
    while IFS= read -r f; do
      wto_yaml_list "$f" additional_hostnames | sed "s/\$/.${tld}/"
      wto_yaml_list "$f" additional_fqdns
    done <<EOF
$(wto_ddev_config_files "$p")
EOF
  } | tr '[:upper:]' '[:lower:]' | grep -E '^[a-z0-9.-]+$' | awk '!seen[$0]++'
}

# wto_worktree_host <root> — the hostname DDEV gives this checkout.
wto_worktree_host() { printf '%s.%s' "$(wto_project_name "$1")" "$(wto_ddev_tld "$1")"; }

# ---- a worktree's own hostnames ---------------------------------------------
#
# DDEV routes every additional_hostname of a project to that project. A linked
# worktree that kept the primary's list would claim the primary's hosts: DDEV
# refuses to start it, or both projects answer on the same names. So each
# linked worktree gets its own copy of the list, <slug>-<host>, which keeps the
# hosts of a multi-store shop distinct inside the worktree too. The slug goes
# in front so the host's end stays the same: shops pick the store by hostname
# suffix (a Magento nginx map on `~^[^/]*nordic[.]ddev[.]site`), and
# acme-nordic-one would no longer match where one-acme-nordic still does.

# wto_worktree_hostname <slug> <hostname> — <slug>-<hostname>, at most 63
# characters (DDEV's limit, as for wto_project_name). The hostname's start is
# trimmed, never the slug (what makes it unique) or the hostname's end (what
# store routing matches). A wildcard keeps its *. in front: *.shop ->
# *.<slug>-shop.
wto_worktree_hostname() {
  local slug="$1" h="$2" wild="" name max
  case "$h" in '*.'*) wild='*.'; h="${h#\*.}" ;; esac
  name="${slug}-${h}"
  if [ $(( ${#wild} + ${#name} )) -gt 63 ]; then
    max=$((63 - ${#wild} - ${#slug} - 1))
    if [ "$max" -lt 1 ]; then name="${slug:0:$((63 - ${#wild}))}"; else
      h="${h: -$max}"
      while :; do case "$h" in .*|-*) h="${h#?}" ;; *) break ;; esac; done
      name="${slug}${h:+-$h}"
    fi
  fi
  printf '%s%s' "$wild" "$name"
}

# wto_worktree_hostnames <root> — the additional_hostnames list a linked
# worktree gets: every entry of the repo's own config files, mapped. One per
# line, wildcards kept (*.shop -> *.shop-<slug>).
wto_worktree_hostnames() {
  local root="$1" slug f h
  slug="$(wto_worktree_slug "$root")" || return 0
  while IFS= read -r f; do
    wto_yaml_list "$f" additional_hostnames
  done < <(wto_ddev_config_files "$root") | awk 'NF && !seen[$0]++' | while IFS= read -r h; do
    printf '%s\n' "$(wto_worktree_hostname "$slug" "$h")"
  done
}

# wto_host_map <root> — "<primary fqdn> <worktree fqdn>" per line: the primary's
# <name>.<tld> and every additional_hostname (from the primary's config and the
# worktree's own), each to its worktree copy; an additional_fqdn, which a
# worktree does not keep, to the worktree's main host. Read by the Shopware
# domains, the Magento base URLs and the log. A primary host that is itself
# one of the worktree's hosts is left out, so applying the map twice is a no-op.
wto_host_map() {
  local root="$1" p tld wtld main slug f h
  p="$(wto_primary_root "$root" 2>/dev/null || true)"
  [ -n "$p" ] || p="$root"
  slug="$(wto_worktree_slug "$root")" || return 0
  tld="$(wto_ddev_tld "$p")"; wtld="$(wto_ddev_tld "$root")"
  main="$(wto_worktree_host "$root")"
  {
    printf '%s.%s %s\n' "$(wto_base_name "$p")" "$tld" "$main"
    while IFS= read -r f; do
      wto_yaml_list "$f" additional_hostnames | while IFS= read -r h; do
        printf '%s.%s %s.%s\n' "$h" "$tld" "$(wto_worktree_hostname "$slug" "$h")" "$wtld"
      done
      wto_yaml_list "$f" additional_fqdns | sed "s/\$/ ${main}/"
    done < <(wto_ddev_config_files "$p"; wto_ddev_config_files "$root")
  } | tr '[:upper:]' '[:lower:]' | grep -E '^[a-z0-9.-]+ [a-z0-9.-]+$' \
    | awk '!seen[$1]++ { src[++n] = $1; dst[n] = $2; to[$2] = 1 }
           END { for (i = 1; i <= n; i++) if (!(src[i] in to)) print src[i], dst[i] }'
}

# wto_worktree_hosts <root> — every hostname a linked worktree answers on.
wto_worktree_hosts() { wto_host_map "$1" | awk '!seen[$2]++ { print $2 }'; }

# wto_host_map_path <root> — where apply.sh records the map: the worktree's own
# git dir, so it goes with the worktree.
wto_host_map_path() {
  local g
  g="$(git -C "$1" rev-parse --absolute-git-dir 2>/dev/null)" || return 1
  printf '%s/wto-host-map' "$g"
}

# ---- Shopware sales channel domains for a worktree --------------------------
#
# A worktree on the primary's database answers on its own hostname, which no
# sales_channel_domain row knows: Shopware then 404s every storefront request.
# Rewriting the rows would break the primary and every other worktree (the data
# is shared), so a worktree ADDS one row per primary-host row and removes only
# its own. The SQL matches on the exact host, so a host that is a prefix of
# another (shop.ddev.site vs shop.ddev.site.test) never matches the wrong row.

# wto_sql_host_match <alias> <host> — "the url of row <alias> is on <host>".
wto_sql_host_match() {
  local a="$1" h="$2" n="${#2}"
  printf "SUBSTRING(%s.url, LOCATE('://', %s.url) + 3, %d) = '%s' AND SUBSTRING(%s.url, LOCATE('://', %s.url) + 3 + %d, 1) IN ('', '/', ':')" \
    "$a" "$a" "$n" "$h" "$a" "$a" "$n"
}

# wto_sql_add_domain_map <cols> — wto_sql_add_domains for every "<primary host>
# <worktree host>" line on stdin, then one count of the worktree hosts' rows.
wto_sql_add_domain_map() {
  local cols="$1" h wt seen=" " cond=""
  while read -r h wt; do
    [ -n "$wt" ] || continue
    wto_sql_add_domains "$cols" "$wt" "$h" | sed '$d'
    case "$seen" in *" $wt "*) ;; *) seen="$seen$wt "; cond="${cond:+$cond OR }($(wto_sql_host_match d "$wt"))" ;; esac
  done
  printf 'SELECT COUNT(*) FROM sales_channel_domain d WHERE %s;\n' "${cond:-0}"
}

# wto_sql_add_domains <cols> <worktree-host> <primary-host>... — one
# INSERT … SELECT … WHERE NOT EXISTS per primary host (url is unique, so a
# re-run adds nothing), then the worktree's row count. <cols> is every other
# column of sales_channel_domain, comma-separated: copying them all keeps a
# newer Shopware's extra NOT NULL columns filled.
wto_sql_add_domains() {
  local cols="$1" wt="$2" h new dcols
  shift 2
  dcols="$(printf '%s' "$cols" | sed -E 's/([^,]+)/d.`\1`/g')"
  cols="$(printf '%s' "$cols" | sed -E 's/([^,]+)/`\1`/g')"
  for h in "$@"; do
    [ "$h" != "$wt" ] || continue
    new="CONCAT(SUBSTRING_INDEX(d.url, '://', 1), '://', '${wt}', SUBSTRING(d.url, LOCATE('://', d.url) + 3 + ${#h}))"
    printf 'INSERT INTO sales_channel_domain (`id`, `url`, `created_at`, %s) SELECT UNHEX(REPLACE(UUID(), %s, %s)), %s, NOW(3), %s FROM sales_channel_domain d WHERE %s AND NOT EXISTS (SELECT 1 FROM sales_channel_domain x WHERE x.url = %s);\n' \
      "$cols" "'-'" "''" "$new" "$dcols" "$(wto_sql_host_match d "$h")" "$new"
  done
  printf 'SELECT COUNT(*) FROM sales_channel_domain d WHERE %s;\n' "$(wto_sql_host_match d "$wt")"
}

wto_sql_domain_columns() {
  printf "SELECT GROUP_CONCAT(column_name ORDER BY ordinal_position) FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = 'sales_channel_domain' AND column_name NOT IN ('id', 'url', 'created_at', 'updated_at');\n"
}

wto_sql_remove_domains() { printf 'DELETE d FROM sales_channel_domain d WHERE %s;\n' "$(wto_sql_host_match d "$1")"; }

# Every distinct host in sales_channel_domain.
wto_sql_domain_hosts() {
  printf "SELECT DISTINCT LOWER(SUBSTRING_INDEX(SUBSTRING_INDEX(SUBSTRING(url, LOCATE('://', url) + 3), '/', 1), ':', 1)) FROM sales_channel_domain;\n"
}

# wto_domain_registry <root> — the file listing every worktree host this
# plugin added rows for. It lives in the git common dir, so it is never
# tracked. Only hosts in it are ever pruned: a host that merely LOOKS like a
# worktree host (shop-dk.ddev.site from a pulled database) is real data.
wto_domain_registry() {
  local c
  c="$(git -C "$1" rev-parse --git-common-dir 2>/dev/null)" || return 1
  case "$c" in /*) ;; *) c="$(cd "$1" && cd "$c" && pwd -P)" ;; esac
  printf '%s/wto-worktree-domains' "$c"
}

wto_domain_registry_add() {
  local f
  f="$(wto_domain_registry "$1")" || return 0
  grep -qxF "$2" "$f" 2>/dev/null || printf '%s\n' "$2" >> "$f"
}

wto_domain_registry_remove() {
  local f tmp
  f="$(wto_domain_registry "$1")" || return 0
  [ -f "$f" ] || return 0
  tmp="$(mktemp)"
  grep -vxF "$2" "$f" > "$tmp" || true
  mv "$tmp" "$f"
}

# wto_worktree_domain_hosts <primary-root> — reads hosts (one per line) on
# stdin and prints "<host> <state>" for each that this plugin registered:
# "live" for a current linked worktree, "stale" for one that is gone.
# The primary's own hosts and unregistered hosts are never listed.
wto_worktree_domain_hosts() {
  local p="$1" live primary h c reg regfile
  regfile="$(wto_domain_registry "$p")" || return 0
  reg="$(cat "$regfile" 2>/dev/null || true)"
  primary="$(wto_primary_hosts "$p")"
  live="$(wto_all_checkouts "$p" | while IFS= read -r c; do
    [ -d "$c" ] && wto_is_linked_worktree "$c" && wto_worktree_hosts "$c"
  done)"
  while IFS= read -r h; do
    printf '%s\n' "$reg" | grep -qxF "$h" || continue
    printf '%s\n' "$primary" | grep -qxF "$h" && continue
    if printf '%s\n' "$live" | grep -qxF "$h"; then echo "$h live"; else echo "$h stale"; fi
  done
}

# wto_set_env <file> KEY=VALUE... - replace or append each key in an env file.
wto_set_env() {
  local f="$1" tmp kv
  shift
  tmp="$(mktemp)"
  cp "$f" "$tmp"
  for kv in "$@"; do
    awk -v k="${kv%%=*}" -v line="$kv" '
      index($0, k "=") == 1 { if (!done) print line; done = 1; next }
      { print }
      END { if (!done) print line }' "$tmp" > "$tmp.new" && mv "$tmp.new" "$tmp"
  done
  mv "$tmp" "$f"
}

# wto_env_value <file> <key> - the value of KEY in an env file, quotes stripped.
wto_env_value() {
  awk -v k="$2" 'index($0, k "=") == 1 { v = substr($0, length(k) + 2); gsub(/^["'\'']|["'\'']$/, "", v); print v; exit }' "$1"
}

# ---- shared redis: one db number pair per worktree ---------------------------

# wto_env_raw <file> <key> - the value of KEY as written, quotes kept.
wto_env_raw() {
  awk -v k="$2" 'index($0, k "=") == 1 { print substr($0, length(k) + 2); exit }' "$1"
}

# wto_redis_registry <root>: where the pairs are saved: one line per worktree,
# tab separated: path, cache db, http cache db, then the env values the
# worktree had before (host, cache db, http cache db; "-" when the key was
# absent), so --db-mode off can put them back. Lives in the git common dir,
# so it is never tracked and is shared by every worktree of the repo.
wto_redis_registry() {
  local c
  c="$(git -C "$1" rev-parse --git-common-dir 2>/dev/null)" || return 1
  case "$c" in /*) ;; *) c="$(cd "$1" && cd "$c" && pwd -P)" ;; esac
  printf '%s/wto-worktree-redis' "$c"
}

# wto_redis_entry <root>: the saved line of this checkout, empty when none.
wto_redis_entry() { wto_redis_entry_of "$1" "$1"; }

# wto_redis_entry_of <root> <path>: the saved line of <path>.
wto_redis_entry_of() {
  local f
  f="$(wto_redis_registry "$1")" || return 0
  awk -F'\t' -v p="$2" '$1 == p { print; exit }' "$f" 2>/dev/null || true
}

# wto_redis_forget <root> <path>: drop the line of <path>.
wto_redis_forget() {
  local f tmp
  f="$(wto_redis_registry "$1")" || return 0
  [ -f "$f" ] || return 0
  tmp="$(mktemp)"
  awk -F'\t' -v p="$2" '$1 != p' "$f" > "$tmp"
  mv "$tmp" "$f"
}

# wto_redis_stale <root>: the registered paths that are no longer a linked
# worktree of this repo, one per line.
wto_redis_stale() {
  local f live p
  f="$(wto_redis_registry "$1")" || return 0
  [ -f "$f" ] || return 0
  live="$(wto_all_checkouts "$1")"
  cut -f1 "$f" | while IFS= read -r p; do
    [ -d "$p" ] && wto_is_linked_worktree "$p" && printf '%s\n' "$live" | grep -qxF "$p" && continue
    printf '%s\n' "$p"
  done
}

# wto_redis_used_dbs <root>: the db numbers no new worktree may take: 0 and 1,
# the primary's own numbers, and the pair of every worktree that still exists.
wto_redis_used_dbs() {
  local root="$1" p f c
  p="$(wto_primary_root "$root" 2>/dev/null || true)"
  printf '0\n1\n'
  for f in "$p/.env.local" "$p/.env"; do
    [ -f "$f" ] || continue
    wto_env_value "$f" REDIS_CACHE_DATABASE
    wto_env_value "$f" REDIS_HTTP_CACHE_DATABASE
  done
  f="$(wto_redis_registry "$root")" || return 0
  [ -f "$f" ] || return 0
  wto_all_checkouts "$root" | while IFS= read -r c; do
    [ -d "$c" ] && wto_is_linked_worktree "$c" || continue
    awk -F'\t' -v p="$c" '$1 == p { print $2; print $3 }' "$f"
  done
}

# wto_redis_free_pair <root> <databases>: the lowest free "cache http" pair of
# adjacent db numbers below <databases>, empty when none is left.
wto_redis_free_pair() {
  local used n
  used="$(wto_redis_used_dbs "$1" | grep -E '^[0-9]+$')"
  for n in $(seq 2 2 $(( $2 - 2 ))); do
    printf '%s\n' "$used" | grep -qxE "$n|$((n + 1))" && continue
    printf '%s %s' "$n" "$((n + 1))"
    return 0
  done
  return 0
}

# wto_redis_filter_hooks <config.yaml> <word>: the file's top-level `hooks:`
# block without the list items mentioning <word> (case-insensitive), and
# without an event left empty. Empty output when there is no hooks block or
# nothing is left. An item is a `- ` line plus the deeper lines under it.
wto_redis_filter_hooks() {
  [ -f "$1" ] || return 0
  awk -v w="$2" '
    function flush_item() {
      if (item != "" && tolower(item) !~ tolower(w)) ev = ev item
      item = ""
    }
    function flush_event() {
      flush_item()
      if (evh != "" && (!ev_items || ev != "")) out = out evh ev
      ev = ""; evh = ""; ev_items = 0; item_ind = ""
    }
    /^hooks:/ { inh = 1; next }
    inh && /^[^ #]/ { flush_event(); inh = 0 }
    !inh { next }
    /^[[:space:]]*(#.*)?$/ { next }
    {
      match($0, /^ */); ind = RLENGTH
      if ($0 ~ /^ *- /) {
        if (item_ind == "" || ind <= item_ind) { flush_item(); item_ind = ind; ev_items = 1 }
        item = item $0 "\n"; next
      }
      if (item != "" && ind > item_ind) { item = item $0 "\n"; next }
      # an event header (post-start:, pre-start:, ...)
      flush_event()
      evh = $0 "\n"
    }
    END {
      flush_event()
      if (out != "") printf "hooks:\n%s", out
    }
  ' "$1"
}

# wto_hooks_with_noops <all-hooks> <kept-hooks> - the kept hooks, plus a no-op
# for every event whose hooks were all dropped. DDEV ignores an empty event or
# `hooks: {}` even under override_config, so the repo's own list would run.
wto_hooks_with_noops() {
  local ev out="$2" ind
  [ -n "$out" ] || out="hooks:"
  # The repo's own indentation: 2 or 4 spaces are both common.
  ind="$(printf '%s\n' "$1" | sed -nE '2s/^( +).*/\1/p')"
  [ -n "$ind" ] || ind="    "
  for ev in $(printf '%s\n' "$1" | sed -nE "s/^${ind}([A-Za-z-]+):.*/\\1/p"); do
    printf '%s\n' "$2" | grep -qE "^${ind}${ev}:" && continue
    out="$(printf '%s\n%s%s:\n%s%s- exec-host: "true"' "$out" "$ind" "$ev" "$ind" "$ind")"
  done
  printf '%s\n' "$out"
}

# wto_wait_mysql <container> [seconds] — wait until mysqld answers a ping.
wto_wait_mysql() {
  local c="$1" n="${2:-60}" i
  for i in $(seq 1 "$n"); do
    docker exec "$c" mysqladmin ping -uroot -proot --silent >/dev/null 2>&1 && return 0
    sleep 1
  done
  return 1
}

# wto_primary_mysql <container> <database> [mysql args] — root client.
wto_primary_mysql() { local c="$1" db="$2"; shift 2; docker exec -i "$c" mysql -uroot -proot -N "$@" "$db"; }

# shellcheck source=lib-rabbitmq.sh
. "$(dirname "${BASH_SOURCE[0]}")/lib-rabbitmq.sh"
# shellcheck source=lib-clonedb.sh
. "$(dirname "${BASH_SOURCE[0]}")/lib-clonedb.sh"
# shellcheck source=lib-cleanup.sh
. "$(dirname "${BASH_SOURCE[0]}")/lib-cleanup.sh"
# shellcheck source=lib-magento.sh
. "$(dirname "${BASH_SOURCE[0]}")/lib-magento.sh"

# ---- live Shopware theme folders ---------------------------------------------

# Shopware names a compiled theme folder public/theme/<hash>: xxh128 of
# themeId . salesChannelId . seed (SeedingThemePathBuilder, seed =
# storefront.themeSeed for that sales channel, else the global one) or md5 of
# themeId . salesChannelId (MD5ThemePathBuilder). Everything else in the dir is
# a stale build.

# wto_theme_rows <primary-root>: "<theme id>\t<sales channel id>\t<seed>" per
# theme_sales_channel row, from the primary's ddev db. WTO_THEME_ROWS_CMD
# replaces the query (tests). Non-zero when the db cannot answer.
wto_theme_rows() {
  local root="$1" c
  if [ -n "${WTO_THEME_ROWS_CMD:-}" ]; then sh -c "$WTO_THEME_ROWS_CMD"; return; fi
  case "${WTO_DB_MODE:-off}" in
    primary-ddev|clone) c="${WTO_SHARED_DB_CONTAINER:-$(wto_primary_container "$root" db)}" ;;
    *) c="$(wto_primary_container "$root" db)" ;;
  esac
  wto_container_running "$c" || return 1
  wto_primary_mysql "$c" "${WTO_DB_NAME:-db}" 2>/dev/null <<'SQL'
SELECT LOWER(HEX(ts.theme_id)), LOWER(HEX(ts.sales_channel_id)), COALESCE(
  JSON_UNQUOTE(JSON_EXTRACT((SELECT configuration_value FROM system_config WHERE configuration_key = 'storefront.themeSeed' AND sales_channel_id = ts.sales_channel_id), '$._value')),
  JSON_UNQUOTE(JSON_EXTRACT((SELECT configuration_value FROM system_config WHERE configuration_key = 'storefront.themeSeed' AND sales_channel_id IS NULL), '$._value')), '')
FROM theme_sales_channel ts;
SQL
}

# wto_theme_hash: rows on stdin, hashes (both path builders) on stdout.
wto_theme_hash() {
  local code='while (($l = fgets(STDIN)) !== false) { $p = explode("\t", rtrim($l, "\r\n")); if (count($p) < 2) continue; $s = ($p[2] ?? "") === "NULL" ? "" : ($p[2] ?? ""); echo hash("xxh128", $p[0].$p[1].$s), "\n", md5($p[0].$p[1]), "\n"; }'
  if command -v php >/dev/null 2>&1 && php -r 'exit(in_array("xxh128", hash_algos()) ? 0 : 1);' 2>/dev/null; then
    php -r "$code"
  else
    return 1
  fi
}

# wto_live_theme_dirs <primary-root>: the live folder names, one per line.
# Non-zero (nothing printed) when the set cannot be worked out: db down, no
# theme rows (not a Shopware db), no php with xxh128.
wto_live_theme_dirs() {
  local rows out
  rows="$(wto_theme_rows "$1")" || return 1
  [ -n "$rows" ] || return 1
  out="$(printf '%s\n' "$rows" | wto_theme_hash)" || return 1
  [ -n "$out" ] || return 1
  printf '%s\n' "$out" | sort -u
}
