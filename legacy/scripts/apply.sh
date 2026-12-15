#!/usr/bin/env bash
# apply.sh [dir] — make one DDEV checkout cheap to run alongside its siblings.
#
# Idempotent. Safe to run in the primary checkout and in every linked worktree.
# It no-ops in a repo that has not opted in (no .ddev/worktree-optimizer.env).
#
# What it does, in order:
#   1. project name    — a linked worktree gets its own ddev project name and
#                        its own copy of every hostname (<host>-<slug>), written
#                        first; fixed host ports of its add-ons are dropped
#   2. shared deps     — vendor/ and node_modules/ are seeded ONCE per lockfile
#                        hash, and every checkout gets its own copy-on-write clone
#   3. shared database — every checkout talks to one database container
#                        (primary-ddev: the primary checkout's own one, plus
#                        a Shopware sales channel domain for the worktree)
#   4. git exclude     : generated .ddev/ files stay out of `git status`
#
# Run it directly (`apply.sh .`) or let hook.sh call it before a ddev start.
#
#   apply.sh .                    use the project's committed WTO_DB_MODE
#   apply.sh --db-mode isolated . give THIS checkout its own database
#   apply.sh --db-mode off .      hand the database back to DDEV's own container
#   apply.sh --db-mode clone .    THIS worktree gets its own db: a copy-on-write
#                                 clone of the primary's, made in seconds
#   apply.sh --db-mode clone --reclone-db .
#                                 throw this worktree's db away and clone again
#                                 (with WTO_DB_CLONE_SCHEMA_ONLY set, both copy
#                                 the repo's seed instead; see lib-clonedb.sh)
#   apply.sh --db-mode default .  forget this checkout's own mode again
#
# A --db-mode is saved for the checkout (in its git dir), so every later
# ddev start keeps it until --db-mode default.
set -euo pipefail

WTO_HOME="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
# shellcheck source=lib.sh
. "$WTO_HOME/lib.sh"

# --db-mode overrides the project's own WTO_DB_MODE for this run. It is how a
# human asks for a private database in one worktree ("--db-mode isolated")
# without editing the repo's committed opt-in file.
db_mode_override=""
reclone_db=0
args=()
while [ $# -gt 0 ]; do
  case "$1" in
    --db-mode) db_mode_override="${2:?--db-mode needs a value: off|isolated|primary|primary-ddev|clone}"; shift 2 ;;
    --db-mode=*) db_mode_override="${1#*=}"; shift ;;
    --isolated-db) db_mode_override="isolated"; shift ;;   # familiar spelling
    --reclone-db) reclone_db=1; shift ;;
    -h|--help)
      sed -n '2,34p' "$0"; exit 0 ;;
    *) args+=("$1"); shift ;;
  esac
done
set -- ${args[@]+"${args[@]}"}

target="$(wto_abs "${1:-$PWD}")"
[ -d "$target" ] || wto_die "no such directory: $target"

root="$(wto_repo_root "$target")"
[ -n "$root" ] || exit 0
[ -d "$root/.ddev" ] || exit 0

# `wexo-cli worktree` (wt new / wt up) manages this checkout: its own project
# name, a database shared by container env var or cloned, its own redis and
# rabbitmq. Applied on top, primary-ddev omits that database and rewrites
# .env.local, and the storefront answers 500. Checked before the opt-in file,
# so an opted-in repo's wexo-cli worktrees are skipped too; exit 0 lets the
# ddev command run.
if [ -f "$root/.ddev/config.wexo-worktree.local.yaml" ]; then
  wto_log "$root is managed by wexo-cli worktree, left alone (restart it with: wexo-cli wt up)"
  exit 0
fi

# --db-mode is saved for this checkout, so the hook's next ddev start keeps it.
if [ -n "$db_mode_override" ]; then
  case "$db_mode_override" in
    off|isolated|primary|primary-ddev|clone|default) ;;
    *) wto_die "--db-mode must be off, isolated, primary, primary-ddev, clone or default (got: $db_mode_override)" ;;
  esac
  # "default" is forgotten now, so load_config reads the repo's mode. Any
  # other mode is saved at the end, once this run has worked with it.
  if [ "$db_mode_override" = "default" ]; then
    wto_save_checkout_mode "$root" default
    db_mode_override=""
  fi
fi

# A repo that has not opted in still gets name isolation — that is the one
# thing a linked worktree cannot go without, and it costs nothing. Everything
# else (shared deps, shared database) waits for an explicit opt-in file.
opted_in=1
if ! wto_load_config "$root"; then
  wto_is_linked_worktree "$root" || exit 0
  opted_in=0
  WTO_SHARE_DEPS=0
  WTO_SHARED_DB=0
fi

wto_ensure_git_exclude "$root"

[ -n "$db_mode_override" ] && WTO_DB_MODE="$db_mode_override"
case "${WTO_DB_MODE:-off}" in
  off|isolated|primary|primary-ddev|clone) ;;
  *) wto_die "--db-mode must be off, isolated, primary, primary-ddev or clone (got: $WTO_DB_MODE)" ;;
esac

project_name="$(wto_project_name "$root")"
base_name="$(wto_base_name "$root")"
project_type="$(wto_project_type "$root")"
is_worktree=0
wto_is_linked_worktree "$root" && is_worktree=1
# Recorded so prune.sh can remove this project's Docker data once the
# worktree is gone (lib-cleanup.sh).
[ "$is_worktree" = "1" ] && wto_project_register "$root" "$project_name"

# ---- 0a. name and hostnames, before anything can fail ------------------------

# config.local.yaml carries the checkout's own project name. It is written here,
# before the dependency and database steps: a run that dies in a clone or seed
# must never leave a worktree on the primary's name, where only DDEV's "already
# running" check stands between it and the primary's containers. Step 3 below
# rewrites the file with the rest; this block stays its first lines.
#
# `override_config: true` makes its lists REPLACE the checked-in ones instead
# of appending: additional_fqdns (the repo may hardcode the base hostname) and
# additional_hostnames. A linked worktree gets its own copy of every hostname,
# <slug>-<host> (lib.sh wto_host_map), so it never claims one of the primary's.
cfg="$root/.ddev/config.local.yaml"
wt_hostnames=""
host_map=""
[ "$is_worktree" = "1" ] && wt_hostnames="$(wto_worktree_hostnames "$root")"
name_cfg="$(
  echo "# Generated by the ddev-worktree-optimizer plugin (apply.sh) — do not edit."
  echo "# Delete it and re-run apply.sh to regenerate."
  echo "override_config: true"
  echo "name: ${project_name}"
  echo "additional_fqdns: []"
  if [ "$is_worktree" = "1" ]; then
    if [ -n "$wt_hostnames" ]; then
      echo "additional_hostnames:"
      # Quoted: a wildcard (*.shop-<slug>) would read as a YAML alias.
      printf '%s\n' "$wt_hostnames" | sed 's/^/    - "/; s/$/"/'
    else
      echo "additional_hostnames: []"
    fi
  fi
)"
if [ ! -f "$cfg" ] || [ "$(head -n "$(printf '%s\n' "$name_cfg" | awk 'END { print NR }')" "$cfg")" != "$name_cfg" ]; then
  printf '%s\n' "$name_cfg" > "$cfg"
fi
if [ "$is_worktree" = "1" ]; then
  # Primary FQDN -> worktree FQDN, for the Shopware domains, the Magento base
  # URLs and anyone reading along. Recorded in the worktree's own git dir.
  host_map="$(wto_host_map "$root")"
  map_file="$(wto_host_map_path "$root" || true)"
  [ -z "$map_file" ] || printf '%s\n' "$host_map" > "$map_file"
  wto_log "hostnames: $(printf '%s\n' "$host_map" | awk 'NF { printf "%s%s -> %s", (n++ ? ", " : ""), $1, $2 }')"
fi

# ---- 0. clear a stale registration of our own name ---------------------------

# ddev indexes projects by name globally. A worktree that started before it had
# its own name re-registers the BASE name against its own path, and the primary
# checkout can then no longer start:
#
#   Failed to start wexo-hub-template: project root is already set to
#   .../.claude/worktrees/task-1652-4a1000, refusing to change it
#
# Reclaim the name only when the recorded path is gone. If both paths exist,
# two live checkouts are fighting over one name — say so and stop, rather than
# unlisting a project someone may still be using.
if command -v ddev >/dev/null 2>&1; then
  recorded="$(ddev list -j 2>/dev/null \
    | jq -r --arg n "$project_name" '.raw[]? | select(.name == $n) | .approot' 2>/dev/null || true)"
  if [ -n "$recorded" ] && [ "$recorded" != "$root" ]; then
    if [ -d "$recorded" ]; then
      wto_die "ddev project '$project_name' is registered to $recorded, which still exists.
  Run apply.sh there first, or 'ddev stop --unlist $project_name' if that entry is wrong."
    fi
    wto_log "reclaiming project name '$project_name' from missing path $recorded"
    ddev stop --unlist "$project_name" >/dev/null 2>&1 || true
  fi
fi

# ---- 1. dependency store: one seed per lockfile, a clone per checkout -------

# Every checkout gets its OWN real vendor/ and node_modules/, cloned from one
# store entry per lockfile hash with `cp -c` (APFS clonefile, copy-on-write).
# Twenty worktrees cost about one copy of disk, like a shared directory would,
# but no two checkouts ever write the same inode.
#
# This used to be ONE directory, symlinked on the host and bind-mounted into
# every container. That made every install a write into every other checkout's
# live tree: composer rewrites vendor/composer/installed*.php and pnpm rewrites
# node_modules/.modules.yaml on every run, even a no-op one, and a checkout
# that ran `pnpm add` or `composer require` rewrote the tree under the OLD
# lockfile's hash for everyone on it (the link only moved on the next start).
# Gates then failed at random with `Cannot find module` for files that were
# plainly there (task #2890). A private clone makes all of that impossible and
# also retires the symlink workarounds (Composer's __DIR__ root, Pest's
# dirname hops, Node's realpath walk).
#
# The store entry is only a seed. It is never mounted, and is written once,
# by the first checkout that has a populated <dir> for that hash. Each
# checkout's package manager stays the source of truth for its own tree. The
# entry keeps the nested layout (.../node_modules-<hash>/node_modules/) so a
# clone's contents are laid out exactly as before.
deps_mounts=()
deps_count=0   # bash 3.2 errors on ${#arr[@]} for an empty array under set -u

wto_find_source() {
  # A checkout that already holds a real (non-symlink) copy with this lock hash.
  local dir="$1" lock="$2" hash="$3" c h
  while IFS= read -r c; do
    [ -n "$c" ] || continue
    [ -d "$c/$dir" ] && [ ! -L "$c/$dir" ] || continue
    h="$(wto_lock_hash "$c" "$lock" 2>/dev/null || true)"
    [ "$h" = "$hash" ] || continue
    wto_dep_can_seed "$c" "$dir" "$hash" || continue
    # Ignore an empty or half-written directory.
    [ "$(find "$c/$dir" -mindepth 1 -maxdepth 1 | head -n 5 | wc -l)" -ge 5 ] || continue
    printf '%s' "$c/$dir"
    return 0
  done < <(wto_all_checkouts "$root")
  return 1
}

# Any checkout still on the old layout — <dir> symlinked into the store — gets
# a real clone of what it pointed at. A dir that is still shared stays
# plugin-managed (bind-mounted, so Mutagen keeps ignoring it); one dropped from
# WTO_DEPS, or with sharing off, is handed back fully.
unshare_candidates="$(
  for path in "$root"/*; do [ -L "$path" ] && basename "$path"; done
  for want in ${WTO_DEPS:-}; do echo "${want%%:*}"; done
  for want in ${WTO_MOUNT_DEPS_DIRS:-}; do echo "$want"; done
)"
while IFS= read -r dir; do
  [ -n "$dir" ] && [ -L "$root/$dir" ] || continue
  still_shared=0
  if [ "${WTO_SHARE_DEPS:-0}" = "1" ]; then
    for want in $WTO_DEPS; do
      [ "${want%%:*}" = "$dir" ] && still_shared=1 && break
    done
  fi
  wto_unshare_dep "$root" "$dir" "$still_shared" || true
done <<EOF
$unshare_candidates
EOF

if [ "${WTO_SHARE_DEPS:-0}" = "1" ]; then
  held=""
  for entry in $WTO_DEPS; do
    if [ -n "$held" ]; then wto_unlock_entry "$held"; held=""; fi
    dir="${entry%%:*}"
    lock="${entry##*:}"
    local_path="$root/$dir"
    hash="$(wto_lock_hash "$root" "$lock" 2>/dev/null || true)"
    if [ -z "$hash" ]; then
      # No lockfile here — normal on a commit from before a package-manager
      # change. Nothing to seed from or clone for, but a dir this checkout
      # already has must stay mounted: Mutagen is told to ignore the path.
      if [ -d "$local_path" ]; then
        wto_log "no $lock here — keeping this checkout's own $dir"
        wto_ensure_mutagen_ignore "$root" "$dir"
        deps_mounts+=("$local_path:/var/www/html/$dir")
        deps_count=$((deps_count + 1))
      else
        wto_log "skip $dir — no $lock"
      fi
      continue
    fi

    legacy_store="$WTO_STORE_ROOT/$base_name/$dir-$hash"
    store="$legacy_store/$dir"

    # Held from "does the entry exist" until it is seeded or cloned and
    # touched, so prune.sh can never delete it in between (see wto_lock_entry).
    mkdir -p "$(dirname "$legacy_store")"
    lock_rc=0
    wto_lock_entry "$legacy_store" "${WTO_LOCK_WAIT:-120}" || lock_rc=$?
    case "$lock_rc" in
      0) held="$legacy_store" ;;
      2) wto_die "cannot create the lock for store $dir-$hash in $(dirname "$legacy_store")" ;;
      *) wto_die "store $dir-$hash is still locked by another apply.sh or prune.sh — retry" ;;
    esac

    # Migrate a pre-nesting store in place, once (see the SKILL.md reference).
    if [ -d "$legacy_store" ] && [ ! -L "$legacy_store" ] && [ ! -e "$store" ] \
      && [ -n "$(find "$legacy_store" -mindepth 1 -maxdepth 1 ! -name .users -print -quit)" ]; then
      tmp="$legacy_store.tmp.$$"
      rm -rf "$tmp"
      mv "$legacy_store" "$tmp"
      mkdir -p "$legacy_store"
      mv "$tmp" "$store"
      wto_log "migrated store layout: $dir-$hash now nests $dir/ (was flat)"
    fi

    # Seed the entry once: from this checkout's own populated dir, else from a
    # sibling checkout on the same lockfile. An empty entry is never written —
    # a later checkout that has run its install seeds it instead.
    if [ ! -d "$store" ] || [ -z "$(find "$store" -mindepth 1 -maxdepth 1 -print -quit)" ]; then
      src=""
      # Any content in this checkout's own dir seeds the entry, as before 1.3 —
      # unless apply.sh itself put that tree in place for another lockfile (see
      # wto_dep_can_seed). A dir with no record is trusted; see the plan's Known
      # limitations.
      # A sibling has to pass wto_find_source's stricter five-entry check.
      if [ -d "$local_path" ] && wto_dep_can_seed "$root" "$dir" "$hash" \
        && [ -n "$(find "$local_path" -mindepth 1 -maxdepth 1 -print -quit)" ]; then
        src="$local_path"
      else
        src="$(wto_find_source "$dir" "$lock" "$hash" || true)"
      fi
      if [ -n "$src" ]; then
        # Only the project dir exists for a new hash — wto_clone_tree writes
        # $store.tmp.<pid> INSIDE the entry dir, so that must exist first.
        mkdir -p "$legacy_store" || wto_die "could not create store entry $legacy_store"
        rm -rf "$store"
        wto_clone_tree "$src" "$store" || wto_die "could not seed $store from $src"
        wto_log "seeded store $dir-$hash from $src"
        [ "$src" = "$local_path" ] && wto_record_dep_hash "$root" "$dir" "$hash"
      fi
    fi

    # Give this checkout its own clone — only when it has no $dir at all. An
    # existing real dir is this checkout's own tree (maybe mid-change), and is
    # never replaced.
    if [ ! -e "$local_path" ]; then
      if [ -d "$store" ] && [ -n "$(find "$store" -mindepth 1 -maxdepth 1 -print -quit)" ]; then
        wto_clone_tree "$store" "$local_path" || wto_die "could not clone $dir from $store"
        wto_log "cloned $dir from store $dir-$hash"
      else
        mkdir -p "$local_path"
        wto_log "nothing to clone $dir from yet — the package manager's install fills it"
      fi
      # Either way the tree is for this hash: a clone of its entry, or an empty
      # dir that the install for this lockfile fills.
      wto_record_dep_hash "$root" "$dir" "$hash"
    fi

    [ -d "$store" ] && wto_mark_store_use "$store" "$root"
    wto_ensure_mutagen_ignore "$root" "$dir"
    deps_mounts+=("$local_path:/var/www/html/$dir")
    deps_count=$((deps_count + 1))
  done
  if [ -n "$held" ]; then wto_unlock_entry "$held"; fi
fi

# ---- 1a. mount-only: bind-mount the checkout's own dirs ----------------------

# WTO_MOUNT_DEPS=1 without the store: the checkout keeps whatever real
# vendor/ and node_modules/ it has (its own composer/pnpm install, or a clone
# made by other means), Mutagen is told to ignore them, and the container sees
# the host directory through a bind mount. Mutagen then no longer writes a
# second full copy into Docker's disk. Nothing is shared: each checkout mounts
# its own directory. WTO_SHARE_DEPS=1 already mounts, so it takes precedence.
if [ "${WTO_MOUNT_DEPS:-0}" = "1" ] && [ "${WTO_SHARE_DEPS:-0}" != "1" ]; then
  for dir in ${WTO_MOUNT_DEPS_DIRS:-vendor node_modules}; do
    local_path="$root/$dir"
    if [ -L "$local_path" ]; then
      # Mutagen drops writes to a symlinked dir and docker resolves the link
      # on the host; only a real directory is safe to mount.
      wto_log "skip mounting $dir - it is a symlink, not a real directory"
      continue
    fi
    # Docker would create a missing source as root:root on the host.
    [ -d "$local_path" ] || mkdir -p "$local_path"
    wto_ensure_mutagen_ignore "$root" "$dir"
    deps_mounts+=("$local_path:/var/www/html/$dir")
    deps_count=$((deps_count + 1))
  done
fi

# ---- 1b. things a linked worktree cannot get from git ------------------------

# A worktree checks out TRACKED files only. Two categories are missing and the
# project will not run without them, so fetch both from the primary checkout.
# Both run BEFORE `ddev start` on purpose: ddev bind-mounts these paths, and
# docker resolves a symlink on the HOST side at mount time, so a link created
# afterwards would not take effect until the next start.
if wto_is_linked_worktree "$root"; then
  primary_root="$(wto_primary_root "$root" 2>/dev/null || true)"

  if [ -n "$primary_root" ] && [ "$primary_root" != "$root" ]; then
    # (a) Gitignored config: copy it, never link it. Each checkout edits its own
    # (ddev rewrites APP_URL / DATABASE_URL in place on start).
    for rel in ${WTO_COPY_FROM_PRIMARY:-}; do
      [ -e "$root/$rel" ] && continue
      [ -f "$primary_root/$rel" ] || { wto_log "no $rel in the primary checkout — skipped"; continue; }
      mkdir -p "$(dirname "$root/$rel")"
      cp "$primary_root/$rel" "$root/$rel"
      wto_log "copied $rel from the primary checkout"
    done

    # (a2) Gitignored build output: clone it (copy-on-write), never link it. The
    # worktree owns its copy, so a theme:compile here cannot touch the primary's
    # files. Placeholders already in the dir are tracked and stay in place, so
    # git status shows no deletion.
    for rel in ${WTO_CLONE_FROM_PRIMARY:-}; do
      target="$root/$rel"
      case " ${WTO_LINK_TO_PRIMARY:-} " in
        *" $rel "*) wto_log "$rel is in WTO_LINK_TO_PRIMARY, not cloned"; continue ;;
      esac
      [ -L "$target" ] && continue
      marker="$(wto_clone_marker "$root" "$rel" || true)"
      [ -d "$primary_root/$rel" ] || { wto_log "no $rel in the primary checkout, skipped"; continue; }
      if wto_dir_has_real_files "$target"; then
        # A dir this tool cloned earlier is healthy, not a surprise.
        [ -n "$marker" ] && [ -f "$marker" ] && continue
        wto_log "$rel holds real files, left alone, NOT cloned"
        continue
      fi
      keep=""
      if [ "$rel" = "public/theme" ] && wto_is_shopware "$root"; then
        keep="$(mktemp)"
        if ! wto_live_theme_dirs "$primary_root" > "$keep"; then
          wto_log "live theme folders unknown, cloning all of $rel"
          rm -f "$keep"; keep=""
        fi
      fi
      if wto_clone_dir "$primary_root/$rel" "$target" "$keep"; then
        [ -n "$marker" ] && mkdir -p "$(dirname "$marker")" && : > "$marker"
        if [ -n "$keep" ]; then
          wto_log "cloned $rel from the primary checkout, only the live theme folders ($WTO_CLONE_SKIPPED stale skipped)"
        else
          wto_log "cloned $rel from the primary checkout"
        fi
      else
        wto_log "could not clone $rel from the primary checkout, will retry next run"
      fi
      [ -n "$keep" ] && rm -f "$keep"
    done

    # (b) Shared data directories: link them. User-uploaded media is referenced
    # by a database this worktree may share, so every checkout must see the
    # same files.
    for rel in ${WTO_LINK_TO_PRIMARY:-}; do
      target="$root/$rel"
      [ -L "$target" ] && continue
      [ -d "$primary_root/$rel" ] || { wto_log "no $rel in the primary checkout — skipped"; continue; }

      # Refuse to throw away real content. A directory holding anything beyond
      # placeholder files is this worktree's own data, not a stand-in for the
      # primary's.
      if wto_dir_has_real_files "$target"; then
        wto_log "$rel holds real files — left alone, NOT shared"
        continue
      fi

      # A tracked placeholder (public/media/.gitkeep and friends) would show up
      # as a deletion once the directory becomes a symlink. skip-worktree makes
      # THIS worktree's index ignore that; the index is per-worktree, so no
      # other checkout sees it and nobody commits the deletion by accident.
      if [ -d "$target" ]; then
        while IFS= read -r tracked; do
          [ -n "$tracked" ] || continue
          git -C "$root" update-index --skip-worktree "$tracked" 2>/dev/null \
            || wto_log "could not set skip-worktree on $tracked"
        done <<EOF
$(git -C "$root" ls-files "$rel" 2>/dev/null)
EOF
      fi

      rm -rf "$target"
      mkdir -p "$(dirname "$target")"
      ln -s "$primary_root/$rel" "$target"
      wto_log "linked $rel -> the primary checkout"
    done

    # (c) Directories the container must see from the primary: a host symlink
    # dangles inside the container unless DDEV happens to bind-mount the path,
    # so these are bind-mounted from the primary instead. The worktree's own
    # copy on the host is hidden, not touched.
    #
    # primary-ddev Shopware defaults to public/theme: the theme's URL hash
    # derives from storefront.themeSeed in the SHARED system_config, so only
    # the primary's compiled files exist under the paths the pages link to.
    mounts_from_primary="${WTO_MOUNT_FROM_PRIMARY-}"
    if [ -z "${WTO_MOUNT_FROM_PRIMARY+x}" ] && [ "${WTO_DB_MODE:-off}" = "primary-ddev" ] \
      && [ "$project_type" = "shopware6" ]; then
      mounts_from_primary="public/theme"
    fi
    for rel in $mounts_from_primary; do
      [ -d "$primary_root/$rel" ] || { wto_log "no $rel in the primary checkout — not mounted"; continue; }
      [ -L "$root/$rel" ] && rm -f "$root/$rel"
      mkdir -p "$root/$rel"
      wto_ensure_mutagen_ignore "$root" "$rel"
      deps_mounts+=("$primary_root/$rel:/var/www/html/$rel")
      deps_count=$((deps_count + 1))
    done
  fi
fi

# ---- 2. shared database container -------------------------------------------

# wto_write_db_env <host> <db> — point this checkout's env file at <host>/<db>.
# DDEV normally injects DB credentials through its own db container; this
# checkout's data lives elsewhere, so the env file overrides it.
wto_write_db_env() {
  local host="$1" db="$2" env_file
  env_file="$root/${WTO_DB_ENV_FILE:-.env}"
  if [ ! -f "$env_file" ]; then
    wto_log "no ${WTO_DB_ENV_FILE:-.env} yet — database credentials not written"
    return 0
  fi
  case "${WTO_DB_ENV_STYLE:-laravel}" in
    url)
      # Shopware and other Symfony apps read a single DSN.
      wto_set_env "$env_file" "DATABASE_URL=mysql://${WTO_SHARED_DB_USER}:${WTO_SHARED_DB_PASSWORD}@${host}:3306/${db}"
      ;;
    *)
      wto_set_env "$env_file" DB_CONNECTION=mysql "DB_HOST=${host}" DB_PORT=3306 "DB_DATABASE=${db}" \
        "DB_USERNAME=${WTO_SHARED_DB_USER}" "DB_PASSWORD=${WTO_SHARED_DB_PASSWORD}"
      ;;
  esac
}

# wto_drop_plugin_search_url <env-file> - remove OPENSEARCH_URL when it is the
# line this plugin wrote (a ddev container host); a hand-set URL is the project's.
wto_drop_plugin_search_url() {
  if wto_env_value "$1" OPENSEARCH_URL | grep -qE "^http://ddev-.*-(opensearch|elasticsearch):9200$"; then
    wto_unset_env "$1" OPENSEARCH_URL
  fi
}

# wto_verify_primary_env <host> - fail loudly when a primary-ddev worktree's env
# file still names a db or search host that is not the primary's. A worktree on
# its own (empty) ddev containers looks healthy and silently serves no data.
wto_verify_primary_env() {
  local want="$1" env_file rel have sc sc2
  rel="${WTO_DB_ENV_FILE:-.env}"
  env_file="$root/$rel"
  [ -f "$env_file" ] || return 0
  case "${WTO_DB_ENV_STYLE:-laravel}" in
    url)
      have="$(wto_env_value "$env_file" DATABASE_URL)"
      have="${have#*@}"; have="${have%%[:/]*}" ;;
    *) have="$(wto_env_value "$env_file" DB_HOST)" ;;
  esac
  if [ "$have" != "$want" ]; then
    wto_die "$rel in $root points the database at '${have:-<unset>}', not the primary's '$want'.
  This worktree is in WTO_DB_MODE=primary-ddev, so it must use the primary's database.
  Fix: run \`$WTO_HOME/apply.sh .\` in $root, and do not rewrite the host in $rel by hand."
  fi
  have="$(wto_env_value "$env_file" OPENSEARCH_URL)"
  have="${have#*://}"; have="${have%%[:/]*}"
  sc="$(wto_primary_container "$root" opensearch)"; sc2="$(wto_primary_container "$root" elasticsearch)"
  case "$have" in
    ""|"$sc"|"$sc2") ;;
    ddev-*-opensearch|ddev-*-elasticsearch)
      wto_die "$rel in $root points OPENSEARCH_URL at '$have', not the primary's search container ($sc or $sc2).
  Fix: run ddev start in the primary so its search container is up, then run \`$WTO_HOME/apply.sh .\` in $root." ;;
  esac
}

# wto_unset_env <file> <key>... - drop the KEY= lines from an env file.
wto_unset_env() {
  local f="$1" k tmp
  shift
  [ -f "$f" ] || return 0
  tmp="$(mktemp)"
  cp "$f" "$tmp"
  for k in "$@"; do
    grep -v "^${k}=" "$tmp" > "$tmp.new" || true
    mv "$tmp.new" "$tmp"
  done
  cat "$tmp" > "$f"; rm -f "$tmp"
}

# wto_redis_restore - give a worktree its own redis back: the env values it had
# before the pair was written, and the pair is freed. Silent without a pair.
wto_redis_restore() {
  local entry f rel k v i keys="REDIS_CACHE_HOST REDIS_CACHE_DATABASE REDIS_HTTP_CACHE_DATABASE"
  entry="$(wto_redis_entry "$root")"
  [ -n "$entry" ] || return 0
  IFS=$'\t' read -r _ _ _ orig_host orig_cache orig_http rel <<EOF
$entry
EOF
  f="$root/${rel:-.env.local}"
  if [ -f "$f" ]; then
    i=0
    for k in $keys; do
      i=$((i + 1))
      case $i in 1) v="$orig_host" ;; 2) v="$orig_cache" ;; *) v="$orig_http" ;; esac
      if [ "$v" = "-" ] || [ -z "$v" ]; then wto_unset_env "$f" "$k"; else wto_set_env "$f" "$k=$v"; fi
    done
  fi
  wto_redis_forget "$root" "$root"
  wto_log "redis: this worktree uses its own redis again; its db numbers are freed"
}

# wto_redis_share <env-file> - point this primary-ddev worktree at the primary's
# redis with its own pair of db numbers. Returns 1, with the reason logged when
# it is more than "this repo does not use these keys", to keep the worktree's
# own redis container. Otherwise returns 0 with the keys written.
wto_redis_share() {
  local env_file="$1" rc reg entry cache http n o_host o_cache o_http
  case "${WTO_SHARE_REDIS:-auto}" in 0|off|no) return 1 ;; esac
  [ -f "$env_file" ] || return 1
  if [ "${WTO_SHARE_REDIS:-auto}" != "1" ] \
     && ! grep -qE '^(REDIS_CACHE_HOST|REDIS_CACHE_DATABASE|REDIS_HTTP_CACHE_DATABASE)=' "$env_file"; then
    return 1
  fi
  rc="$(wto_primary_container "$root" redis)"
  if ! docker container inspect "$rc" >/dev/null 2>&1; then
    wto_log "redis: the primary's container $rc does not exist (run ddev start in the primary first); keeping this worktree's own redis"
    return 1
  fi
  if ! wto_container_running "$rc"; then
    wto_log "starting the primary's redis container $rc"
    docker start "$rc" >/dev/null 2>&1 || { wto_log "redis: could not start $rc; keeping this worktree's own redis"; return 1; }
  fi
  reg="$(wto_redis_registry "$root")" || return 1
  wto_lock_entry "$reg" 30 || { wto_log "redis: the db number registry is locked; keeping this worktree's own redis"; return 1; }
  # A worktree that is gone has left its numbers behind; they are free again.
  for n in $(wto_redis_stale "$root"); do wto_redis_forget "$root" "$n"; done
  entry="$(wto_redis_entry "$root")"
  if [ -n "$entry" ]; then
    IFS=$'\t' read -r _ cache http _ <<EOF
$entry
EOF
  else
    read -r cache http <<EOF
$(wto_redis_free_pair "$root" "${WTO_REDIS_DATABASES:-16}")
EOF
    if [ -z "${cache:-}" ]; then
      wto_unlock_entry "$reg"
      wto_log "redis: no free db number pair left on $rc (${WTO_REDIS_DATABASES:-16} databases, 2 per worktree, 0 and 1 are the primary's); keeping this worktree's own redis"
      return 1
    fi
    o_host="$(wto_env_raw "$env_file" REDIS_CACHE_HOST)"
    o_cache="$(wto_env_raw "$env_file" REDIS_CACHE_DATABASE)"
    o_http="$(wto_env_raw "$env_file" REDIS_HTTP_CACHE_DATABASE)"
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$root" "$cache" "$http" \
      "${o_host:--}" "${o_cache:--}" "${o_http:--}" "$(basename "$env_file")" >> "$reg"
  fi
  wto_unlock_entry "$reg"
  wto_set_env "$env_file" "REDIS_CACHE_HOST=${rc}" "REDIS_CACHE_DATABASE=${cache}" "REDIS_HTTP_CACHE_DATABASE=${http}"
  wto_log "redis: using the primary's ${rc}, db ${cache} (cache) and ${http} (http cache)"
}

db_name=""
shopware_domains=0
magento_clone=0
magento_engine=""
magento_search=""
magento_prefix=""
redis_shared=0
rabbit_shared=0
omit_db=0
idle_written=0

# A project whose search is off (see wto_search_unused) runs no search container
# in any checkout. Writing the idle override again on each apply is what brings
# the container back once the env says it is enabled.
search_off=0
wto_search_unused "$root" && search_off=1

# OPENSEARCH_URL is a primary-ddev/clone-only key (it reads the primary's
# search cluster). DDEV's settings management never restores it, so a worktree
# that leaves those modes drops it here, but only when it is the line this
# plugin wrote.
clone_db=0
[ "${WTO_DB_MODE:-off}" = "clone" ] && clone_db=1
case "${WTO_DB_MODE:-off}" in primary-ddev|clone) on_primary=1 ;; *) on_primary=0 ;; esac
if [ "$on_primary" != "1" ] && wto_is_linked_worktree "$root"; then
  for f in "$root/.env.local" "$root/${WTO_DB_ENV_FILE:-.env}"; do
    [ -f "$f" ] || continue
    grep -qE "^OPENSEARCH_URL=http://ddev-.*-(opensearch|elasticsearch):9200$" "$f" || continue
    tmp="$(mktemp)"
    grep -vE "^OPENSEARCH_URL=http://ddev-.*-(opensearch|elasticsearch):9200$" "$f" > "$tmp" || true
    cat "$tmp" > "$f"; rm -f "$tmp"
    wto_log "removed OPENSEARCH_URL from $(basename "$f") (no longer primary-ddev)"
  done
fi
# primary-ddev: the worktree runs on the primary's database.
# clone: the worktree runs its own DDEV db on a copy-on-write clone of it.
# Both use the primary's redis, search and rabbitmq.
if [ "$on_primary" = "1" ]; then
  # The primary checkout already IS on this database; only linked worktrees
  # are repointed, and the primary's files are never touched.
  if [ "$is_worktree" = "1" ]; then
    primary_root="$(wto_primary_root "$root")"
    idle_svcs=()
    # WTO_SHARED_DB_CONTAINER names another container for repos whose ddev
    # setup differs; load_config already defaulted it to ddev-<primary>-db.
    # With --db-mode the default was for the repo's own mode, so redo it.
    c="$WTO_SHARED_DB_CONTAINER"
    if [ -z "$c" ] || [ "$c" = "${base_name}-shared-db" ]; then c="$(wto_primary_container "$root" db)"; fi
    # Never create it: a stopped one is started, a missing one is an error.
    docker container inspect "$c" >/dev/null 2>&1 \
      || wto_die "the database container $c does not exist — run ddev start in $primary_root first"
    wto_unpause_stale "$root" "$c"
    [ "$clone_db" = "1" ] && [ "$reclone_db" = "1" ] && wto_drop_worktree_db "$root"
    # A stopped primary is cloned as it lies on disk, before it is started.
    [ "$clone_db" = "1" ] && ! wto_container_running "$c" && wto_clone_db "$root" "$c"
    if ! wto_container_running "$c"; then
      wto_log "starting the primary's database container $c"
      docker start "$c" >/dev/null || wto_die "could not start $c — run ddev start in $primary_root first"
    fi
    # docker start returns before mysqld accepts connections; the domain SQL
    # below would otherwise hit a server that is not up yet.
    wto_wait_mysql "$c" || wto_die "database container $c did not become ready"
    [ "$clone_db" = "1" ] && wto_clone_db "$root" "$c"
    db_name="$(wto_db_name "$root")"
    # Where the app's DATABASE_URL points: the primary's container, or DDEV's
    # own db service holding the clone.
    db_host="$c"
    [ "$clone_db" = "1" ] && db_host="db"

    # DDEV's own db credentials; the container runs DDEV's dbserver image.
    WTO_SHARED_DB_USER=db
    WTO_SHARED_DB_PASSWORD=db
    if [ "$project_type" = "shopware6" ]; then
      # Shopware reads DATABASE_URL from .env.local. DDEV rewrites DATABASE_URL
      # and APP_URL there on every start unless settings management is off
      # (config.local.yaml below), so APP_URL is written here instead.
      [ "${WTO_DB_ENV_FILE:-.env}" = ".env" ] && WTO_DB_ENV_FILE=".env.local"
      WTO_DB_ENV_STYLE=url
      env_file="$root/$WTO_DB_ENV_FILE"
      [ -f "$env_file" ] || : > "$env_file"
      wto_set_env "$env_file" "APP_URL=https://$(wto_worktree_host "$root")"
      # The shop on that database is installed; without the (gitignored) lock
      # Shopware redirects every request to /installer.
      if [ ! -e "$root/install.lock" ] && [ -f "$primary_root/install.lock" ]; then
        cp "$primary_root/install.lock" "$root/install.lock"
      fi

      # A shop on Elasticsearch/OpenSearch: this worktree's own search
      # container is empty, so read the primary's index. Indexing from a
      # worktree then writes to that shared index, like the database. A shop
      # without search needs neither (search_off switches both off below). The
      # worktree never runs its own search: with the primary's stopped it still
      # points there, and the log says to start it.
      if [ "$search_off" = "1" ]; then
        wto_drop_plugin_search_url "$env_file"
      else
        sc=""
        for svc in opensearch elasticsearch; do
          primary_search="$(wto_primary_container "$root" "$svc")"
          if wto_container_running "$primary_search"; then sc="$primary_search"; break; fi
        done
        if [ -z "$sc" ] && wto_search_unused "$primary_root"; then
          # The primary has its search switched off (another branch), so
          # starting it there would do nothing: this worktree keeps its own.
          wto_log "search: the primary has search switched off, so this worktree keeps its own; set WTO_SEARCH=on in $primary_root to use the primary's"
          wto_drop_plugin_search_url "$env_file"
        elif [ -z "$sc" ]; then
          svc="$(wto_project_search_service "$root" "$env_file")"
          if [ -n "$svc" ]; then
            sc="$(wto_primary_container "$root" "$svc")"
            wto_log "search: the primary's $sc is not running; run ddev start in $primary_root so it is up (this worktree never starts its own)"
          fi
        fi
        if [ -n "$sc" ]; then
          wto_set_env "$env_file" "OPENSEARCH_URL=http://${sc}:9200"
          idle_svcs+=(opensearch elasticsearch)
        fi
      fi
      shopware_domains=1
    fi
    # Magento on a clone: its own database still names the primary's hosts and
    # search, which the post-start SQL below rewrites (lib-magento.sh). The
    # primary's engine and index prefix are read from its core_config_data.
    if [ "$project_type" = "magento2" ] && [ "$clone_db" = "1" ]; then
      magento_clone=1
      case "${WTO_SEARCH:-auto}" in
        off|0|no) wto_log "search: WTO_SEARCH=off, this worktree keeps its own search service and the database's search settings" ;;
        *)
          search_rows="$(wto_sql_magento_search_read | wto_primary_mysql "$c" "$db_name" -B 2>/dev/null || true)"
          engine="$(wto_magento_setting "$search_rows" catalog/search/engine)"
          case "$engine" in
            elasticsearch[0-9]*|opensearch)
              search_order="elasticsearch opensearch"
              [ "$engine" = "opensearch" ] && search_order="opensearch elasticsearch"
              for svc in $search_order; do
                cand="$(wto_primary_container "$root" "$svc")"
                if docker container inspect "$cand" >/dev/null 2>&1; then magento_search="$cand"; break; fi
              done
              if [ -n "$magento_search" ]; then
                magento_engine="$engine"
                magento_prefix="$(wto_magento_prefix "$(wto_magento_setting "$search_rows" "catalog/search/${engine}_index_prefix")" "$(wto_worktree_slug "$root")")"
                wto_search_record "$root" "$magento_prefix" "$magento_search"
                idle_svcs+=(elasticsearch opensearch)
                wto_log "search: $engine on the primary's $magento_search, index prefix $magento_prefix (drop this worktree's indices with: hub-db search drop)"
                wto_container_running "$magento_search" \
                  || wto_log "search: the primary's $magento_search is not running; run ddev start in $primary_root, the reindex waits for it"
              else
                wto_log "search: the primary has no elasticsearch or opensearch container; this worktree keeps its own"
              fi ;;
            *) wto_log "search: the primary's catalog/search/engine is '${engine:-unset}', not elasticsearch or opensearch; this worktree keeps its own search" ;;
          esac ;;
      esac
      if [ -f "$root/app/etc/env.php" ] && grep -qE "base_url|_server_hostname|_index_prefix" "$root/app/etc/env.php"; then
        wto_log "magento: app/etc/env.php sets base URLs or search settings itself; those win over core_config_data, so the worktree's values may not apply"
      fi
    fi
    wto_write_db_env "$db_host" "$db_name"
    wto_verify_primary_env "$db_host"
    # phpmyadmin/mydumper depend on the local db and would sit idle next to
    # it, so they go off with it; the primary's phpmyadmin has the same data.
    # A clone keeps its db but not them: a worktree runs web and db only, and
    # `ddev mysql` reaches the clone.
    idle_svcs+=(phpmyadmin phpmyadmin_norouter mydumper)
    # Cache in the primary's redis, on this worktree's own db numbers.
    if wto_redis_share "$root/${WTO_DB_ENV_FILE:-.env}"; then
      redis_shared=1
      idle_svcs+=(redis)
    fi
    # Messages on the primary's rabbitmq, on this worktree's own vhost.
    if wto_rabbit_share "$root" "$root/${WTO_DB_ENV_FILE:-.env}"; then
      rabbit_shared=1
      idle_svcs+=(rabbitmq)
    fi
    rm -f "$(wto_pma_override_path "$root")"
    off_list=""
    [ "$search_off" = "1" ] && idle_svcs+=(opensearch elasticsearch)
    if [ "${#idle_svcs[@]}" -gt 0 ]; then
      off_list="$(wto_write_idle_override "$root" "${idle_svcs[@]}")" && idle_written=1
    fi
    if [ "$clone_db" != "1" ]; then
      # The local db goes only when nothing left in the repo still needs it.
      left=""
      for dep in $(wto_db_dependents "$root"); do
        printf '%s\n' "$off_list" | grep -qx "$dep" || left="$left $dep"
      done
      if [ -n "$left" ]; then
        wto_log "keeping the worktree's own db container: still needed by${left}"
      else
        omit_db=1
      fi
    fi
    [ -z "$off_list" ] || wto_log "switched off in this worktree: $(printf '%s' "$off_list" | tr '\n' ' ')(the primary's are used)"
    if [ "$clone_db" != "1" ]; then
      pma_url="$(wto_primary_pma_url "$root")"
      [ -z "$pma_url" ] || wto_log "phpMyAdmin (the primary's, same data): $pma_url"
    fi
  fi
elif [ "${WTO_DB_MODE:-off}" != "off" ]; then
  # The project's own db container is left running, idle, alongside the shared
  # one — never omitted. That is what lets an add-on like phpmyadmin or
  # mydumper keep its `depends_on: db` and start normally in every repo,
  # instead of the add-on having to be removed. See the phpmyadmin repoint
  # below for how it ends up looking at the shared data instead of the idle
  # local database.
  db_name="$(wto_db_name "$root")"
  c="$WTO_SHARED_DB_CONTAINER"

  if ! docker network inspect ddev_default >/dev/null 2>&1; then
    docker network create ddev_default >/dev/null
  fi

  if ! docker container inspect "$c" >/dev/null 2>&1; then
    # Never let `docker run` pull silently — a slow or blocked registry then
    # looks like a hang with no output at all. Check first, pull loudly.
    if ! docker image inspect "$WTO_SHARED_DB_IMAGE" >/dev/null 2>&1; then
      wto_log "pulling $WTO_SHARED_DB_IMAGE (not present locally)"
      docker pull "$WTO_SHARED_DB_IMAGE" >&2 \
        || wto_die "could not pull $WTO_SHARED_DB_IMAGE.
  Set WTO_SHARED_DB_IMAGE in .ddev/worktree-optimizer.env to an image you already have —
  'docker images | grep -iE \"mysql|maria\"' lists them."
    fi

    # DDEV's own dbserver images run mysqld as the host user and abort as root
    # ('Please read the Security section of the manual'). They are the fast
    # default because a DDEV machine already has one, so no pull is needed.
    run_flags=()
    case "$WTO_SHARED_DB_IMAGE" in
      *ddev-dbserver*)
        run_flags=(--user "$(id -u):$(id -g)"
                   -e "DDEV_UID=$(id -u)" -e "DDEV_GID=$(id -g)"
                   -e "USER=$(id -un)" -e "HOME=/home/$(id -un)"
                   -e IS_DDEV_PROJECT=true -e DDEV_DATABASE_FAMILY=mysql)
        ;;
    esac

    wto_log "starting shared database container $c ($WTO_SHARED_DB_IMAGE)"
    docker run -d --name "$c" \
      --network ddev_default \
      --restart unless-stopped \
      -e MYSQL_ROOT_PASSWORD=root \
      ${run_flags[@]+"${run_flags[@]}"} \
      -v "${c}-data:/var/lib/mysql" \
      "$WTO_SHARED_DB_IMAGE" >/dev/null
  elif [ "$(docker container inspect -f '{{.State.Running}}' "$c")" != "true" ]; then
    docker start "$c" >/dev/null
  fi

  # Wait for mysqld, then create this checkout's own database.
  ready=0
  for _ in $(seq 1 60); do
    if docker exec "$c" mysqladmin ping -uroot -proot --silent >/dev/null 2>&1; then ready=1; break; fi
    sleep 1
  done
  if [ "$ready" = "1" ]; then
    docker exec "$c" mysql -uroot -proot -e "
      CREATE DATABASE IF NOT EXISTS \`${db_name}\` CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci;
      CREATE USER IF NOT EXISTS '${WTO_SHARED_DB_USER}'@'%' IDENTIFIED BY '${WTO_SHARED_DB_PASSWORD}';
      GRANT ALL PRIVILEGES ON \`${db_name}\`.* TO '${WTO_SHARED_DB_USER}'@'%';
      FLUSH PRIVILEGES;" >/dev/null
  else
    wto_die "shared database container $c did not become ready"
  fi

  # A repo's own phpmyadmin add-on keeps its `depends_on: db` satisfied,
  # because the local db container is never omitted now — it just sits idle.
  # wto_write_pma_override points it at the SHARED database instead; if there
  # is no such add-on, fall back to the plugin's own standalone one below.
  if ! wto_write_pma_override "$root" "$c"; then
    # No local add-on to repoint. Fall back to one phpmyadmin per shared
    # database, bound to it directly. Port 8136, not 8036: ddev-router itself
    # publishes 8025-8026, 8036-8037, 8142-8143, 8887-8889, 9200-9201,
    # 9997-9999, 10999 and 15672-15673 on the host. Taking one of those makes
    # ddev-router fail its health check, and every project on the machine
    # then refuses to start.
    if [ "${WTO_SHARED_DB_PHPMYADMIN:-1}" = "1" ]; then
      pma="${c}-phpmyadmin"
      if ! docker container inspect "$pma" >/dev/null 2>&1; then
        if docker image inspect "${WTO_PHPMYADMIN_IMAGE:-phpmyadmin:5}" >/dev/null 2>&1; then
          wto_log "starting $pma on http://localhost:${WTO_PHPMYADMIN_PORT:-8136}"
          docker run -d --name "$pma" \
            --network ddev_default \
            --restart unless-stopped \
            -e PMA_HOST="$c" -e PMA_PORT=3306 -e PMA_USER=root -e PMA_PASSWORD=root \
            -e UPLOAD_LIMIT=4000M \
            -p "${WTO_PHPMYADMIN_PORT:-8136}:80" \
            "${WTO_PHPMYADMIN_IMAGE:-phpmyadmin:5}" >/dev/null 2>&1 \
            || wto_log "could not start $pma — carrying on without it"
        else
          wto_log "phpmyadmin image is not present locally; skipping (set WTO_SHARED_DB_PHPMYADMIN=0 to silence)"
        fi
      elif [ "$(docker container inspect -f '{{.State.Running}}' "$pma")" != "true" ]; then
        docker start "$pma" >/dev/null 2>&1 || true
      fi
    fi
  fi

  # In `primary` mode db_name is the PRIMARY checkout's database, so every
  # worktree reads and writes the same data — no import, real shop content
  # immediately. The cost is that a schema migration from any one worktree
  # lands in all of them.
  wto_write_db_env "$c" "$db_name"
fi

# ---- 2b. a sales channel domain for this worktree (Shopware) ----------------

# Added, never rewritten: the rows are shared with the primary and every other
# worktree. See wto_sql_add_domains. The post-start hook below clears the
# worktree's cache so Shopware picks the new row up.
# Each primary host's rows are copied to that host's worktree copy (the map of
# step 0a), so a sales channel per hostname keeps one per worktree hostname.
if [ "$shopware_domains" = "1" ]; then
  wt_hosts="$(printf '%s\n' "$host_map" | awk 'NF && !seen[$2]++ { print $2 }' | paste -sd' ' -)"
  from_hosts="$(printf '%s\n' "$host_map" | awk 'NF { print $1 }' | paste -sd' ' -)"
  cols="$(wto_sql_domain_columns | wto_primary_mysql "$c" "$db_name" 2>/dev/null)" \
    || wto_die "could not read sales_channel_domain from $c"
  [ -n "$cols" ] && [ "$cols" != "NULL" ] || wto_die "no sales_channel_domain table in $c — is Shopware installed there?"
  if [ "$clone_db" = "1" ]; then
    # The clone's db only runs once ddev has started it, so the rows are
    # added by a post-start hook in the db service (below). They live in the
    # clone and go with it, so nothing is registered for pruning.
    printf '%s\n' "$host_map" | wto_sql_add_domain_map "$cols" > "$(wto_clone_domains_sql "$root")"
    wto_log "sales channel domains: added for $wt_hosts on ddev start (copied from $from_hosts)"
  else
    n="$(printf '%s\n' "$host_map" | wto_sql_add_domain_map "$cols" | wto_primary_mysql "$c" "$db_name" 2>/dev/null | tail -n 1)" \
      || wto_die "could not add the sales channel domains for $wt_hosts"
    for h in $wt_hosts; do wto_domain_registry_add "$root" "$h"; done
    wto_log "sales channel domains: ${n:-0} on $wt_hosts (copied from $from_hosts)"
  fi
fi

# ---- 2c. Magento on a clone: this worktree's hosts and search (lib-magento.sh)

# Rewritten in the worktree's own database by a post-start hook in the db
# service, like the Shopware clone's domains: the base URLs and cookie domain
# by the host map, the search host, port and index prefix when the primary's
# search is shared. Idempotent, so it runs on every start.
if [ "$magento_clone" = "1" ]; then
  map_tmp="$(mktemp)"
  printf '%s\n' "$host_map" > "$map_tmp"
  {
    echo "-- Generated by the ddev-worktree-optimizer plugin (apply.sh) - do not edit."
    echo "-- This worktree's Magento settings, applied to its own database on ddev start."
    wto_sql_magento_urls "$map_tmp"
    [ -z "$magento_search" ] || wto_sql_magento_search "$magento_engine" "$magento_search" 9200 "$magento_prefix"
  } > "$(wto_clone_domains_sql "$root")"
  rm -f "$map_tmp"
  wto_log "magento: base URLs and cookie domain go to this worktree's hosts in its own database on ddev start"
fi
if [ "$magento_clone" = "1" ] && [ -n "$magento_search" ]; then
  reindex_ids="${WTO_MAGENTO_REINDEX:-catalogsearch_fulltext}"
  [[ "$reindex_ids" =~ ^[A-Za-z0-9_\ ]+$ ]] || wto_die "WTO_MAGENTO_REINDEX must be indexer ids separated by spaces (got: $reindex_ids)"
  wto_write_magento_reindex "$root" "$magento_prefix" "$reindex_ids" "$db_name"
else
  rm -f "$(wto_magento_reindex_path "$root")"
fi
{ [ "$clone_db" = "1" ] && { [ "$shopware_domains" = "1" ] || [ "$magento_clone" = "1" ]; }; } || rm -f "$(wto_clone_domains_sql "$root")"

# A worktree that is not (or no longer) on the primary's redis gets its own
# back, with the env values it had.
if [ "$is_worktree" = "1" ] && [ "$redis_shared" != "1" ]; then wto_redis_restore; fi
if [ "$is_worktree" = "1" ] && [ "$rabbit_shared" != "1" ]; then wto_rabbit_restore "$root"; fi

# ---- 3. render the local ddev config ----------------------------------------

# One generated file holds every per-checkout override, starting with the name
# and hostname block of step 0a. `override_config: true` also makes upload_dirs
# REPLACE the checked-in list (the repo bind-mounts node_modules, which the
# shared store now handles instead).
{
  printf '%s\n' "$name_cfg"
  # No idle db of its own: the worktree uses the primary's.
  [ "$omit_db" = "1" ] && echo "omit_containers: [db]"
  # A hook that runs redis-cli in the worktree's own redis would fail with that
  # service off. override_config replaces the hooks, so the repo's are copied
  # over minus the redis ones.
  if [ "$redis_shared" = "1" ]; then
    all_hooks="$(wto_redis_filter_hooks "$root/.ddev/config.yaml" '^$')"
    kept_hooks="$(wto_redis_filter_hooks "$root/.ddev/config.yaml" redis)"
    if [ "$all_hooks" != "$kept_hooks" ]; then
      wto_hooks_with_noops "$all_hooks" "$kept_hooks"
    fi
  fi
  # DDEV would put DATABASE_URL back to its own local db on every start.
  [ "$shopware_domains" = "1" ] && echo "disable_settings_management: true"
  if [ "${WTO_SHARE_DEPS:-0}" = "1" ]; then
    # The repo bind-mounts node_modules through upload_dirs; the shared store
    # does that job now, so the checked-in list has to be replaced. DDEV warns
    # when a Laravel project running Mutagen has no upload_dirs at all, so a
    # project can name its real user-upload directory instead of an empty list.
    if [ -n "${WTO_UPLOAD_DIRS:-}" ]; then
      echo "upload_dirs:"
      for u in $WTO_UPLOAD_DIRS; do echo "    - ${u}"; done
    else
      echo "upload_dirs: []"
    fi
  fi
} > "$cfg"

# A dir this plugin mounted last time and no longer does (sharing turned off,
# or dropped from WTO_DEPS) must be synced by Mutagen again — its real copy
# already sits in the checkout, so only the ignore entry has to go.
# wto_drop_mutagen_ignore leaves an entry the repo commits itself alone.
compose="$root/.ddev/docker-compose.deps.yaml"
if [ -f "$compose" ]; then
  while IFS= read -r was; do
    [ -n "$was" ] || continue
    keep=0
    for m in ${deps_mounts[@]+"${deps_mounts[@]}"}; do
      [ "${m##*:/var/www/html/}" = "$was" ] && keep=1 && break
    done
    [ "$keep" = "1" ] || wto_drop_mutagen_ignore "$root" "$was"
  done <<EOF
$(sed -nE 's#^[[:space:]]*-[[:space:]]*"?[^"]*:/var/www/html/([^"]+)"?[[:space:]]*$#\1#p' "$compose")
EOF
fi

if [ "$deps_count" -gt 0 ]; then
  {
    echo "# Generated by the ddev-worktree-optimizer plugin (apply.sh) — do not edit."
    echo "services:"
    echo "  web:"
    echo "    volumes:"
    for m in ${deps_mounts[@]+"${deps_mounts[@]}"}; do
      echo "      - \"${m}\""
    done
  } > "$compose"
else
  rm -f "$compose"
fi

# Post-start hooks go in their own file WITHOUT override_config: an override
# file's hooks replace the repo's own (hcfarver sets a redis policy in
# post-start), while a plain config.*.yaml appends to them. The name matches
# DDEV's own .gitignore (config.*.local.y*ml).
hooks_cfg="$root/.ddev/config.worktree-optimizer.local.yaml"
if [ "$is_worktree" = "1" ] && [ "$opted_in" = "1" ] && [ "$project_type" = "magento2" ]; then
  wto_write_magento_deploy "$root"
  {
    echo "# Generated by the ddev-worktree-optimizer plugin (apply.sh) — do not edit."
    echo "# Runs after the repo's own post-start hooks."
    echo "hooks:"
    echo "    post-start:"
    if [ "$magento_clone" = "1" ]; then
      # Before anything in web reads the config: base URLs and search.
      echo "        - exec: mysql -uroot -proot ${db_name} < /mnt/ddev_config/$(basename "$(wto_clone_domains_sql "$root")")"
      echo "          service: db"
    fi
    # bin/magento, app/bootstrap.php, pub/index.php, ... are gitignored and
    # deployed by Magento's composer installer, which a worktree whose vendor/
    # came from the store never ran (and composer install with vendor/ in
    # place deploys nothing). The deploy script copies them from
    # magento2-base; composer install stays for a repo without that package.
    echo "        - exec: test -f bin/magento || php /mnt/ddev_config/$(basename "$(wto_magento_deploy_path "$root")")"
    echo "        - exec: test -f bin/magento || composer install --no-interaction"
    echo "        - exec: test ! -f bin/magento || bin/magento cache:flush"
    if [ "$magento_clone" = "1" ] && [ -n "$magento_search" ]; then
      echo "        - exec: sh /mnt/ddev_config/$(basename "$(wto_magento_reindex_path "$root")")"
    fi
  } > "$hooks_cfg"
elif [ "$shopware_domains" = "1" ]; then
  {
    echo "# Generated by the ddev-worktree-optimizer plugin (apply.sh) — do not edit."
    echo "# Runs after the repo's own post-start hooks."
    echo "hooks:"
    echo "    post-start:"
    if [ "$clone_db" = "1" ]; then
      # Before cache:clear, so the cleared cache already sees the new rows.
      echo "        - exec: mysql -uroot -proot ${db_name} < /mnt/ddev_config/$(basename "$(wto_clone_domains_sql "$root")")"
      echo "          service: db"
    fi
    # A fresh worktree has no vendor/ until its first composer install.
    echo "        - exec: test ! -f vendor/autoload_runtime.php || bin/console cache:clear"
  } > "$hooks_cfg"
else
  rm -f "$hooks_cfg"
fi

# The phpmyadmin-repoint override only makes sense while a shared database is
# in play; the block above already writes/refreshes it for isolated/primary.
# Remove it for a checkout that has gone back to WTO_DB_MODE=off.
[ "${WTO_DB_MODE:-off}" = "off" ] && rm -f "$(wto_pma_override_path "$root")"
# Unused search goes off in every checkout and db mode, the primary included.
if [ "$search_off" = "1" ] && [ "$idle_written" != "1" ]; then
  off_list="$(wto_write_idle_override "$root" opensearch elasticsearch)" && idle_written=1
  [ -z "$off_list" ] || wto_log "search is not used here (SHOPWARE_ES_ENABLED off): switched off $(printf '%s' "$off_list" | tr '\n' ' ')"
fi
# Otherwise the idle override belongs to primary-ddev/clone worktrees only; any
# other mode (and --db-mode off) brings the worktree's own containers back.
[ "$idle_written" = "1" ] || rm -f "$(wto_idle_override_path "$root")"

# A service this worktree still runs that publishes a fixed host port would
# clash with the primary's copy of it (the Elasticsearch add-on's "9202:9200"),
# and the worktree would not start. Its host bindings go (lib-magento.sh).
ports_reset=()
ports_desc=""
if [ "$is_worktree" = "1" ] && [ "${WTO_RESET_PORTS:-1}" != "0" ]; then
  idle_now="$(awk '/^  [A-Za-z0-9_.-]+:/ { s = $1; sub(/:.*/, "", s); print s }' "$(wto_idle_override_path "$root")" 2>/dev/null || true)"
  while IFS=$'\t' read -r svc ports; do
    [ -n "$svc" ] || continue
    printf '%s\n' "$idle_now" | grep -qxF "$svc" && continue
    ports_reset+=("$svc")
    ports_desc="$ports_desc $svc ($ports)"
  done < <(wto_fixed_port_services "$root")
fi
wto_write_ports_override "$root" ${ports_reset[@]+"${ports_reset[@]}"}
[ -z "$ports_desc" ] || wto_log "host ports: dropped in this worktree, the primary publishes them:$ports_desc"

if [ -n "$db_mode_override" ]; then
  wto_save_checkout_mode "$root" "$db_mode_override"
  wto_log "db mode $db_mode_override saved for this checkout (apply.sh --db-mode default . goes back to the repo's)"
fi
[ "$is_worktree" = "1" ] && wto_register_nested "$root" "$project_name"
wto_log "applied: project=${project_name} deps=${deps_count}${db_name:+ db=${db_name}(${WTO_DB_MODE})}"
