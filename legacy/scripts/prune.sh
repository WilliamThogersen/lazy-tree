#!/usr/bin/env bash
# prune.sh — reclaim shared-store entries that no checkout points at any more.
#
#   prune.sh                        dry run: report what would be removed
#   prune.sh --apply                remove it
#   prune.sh --min-age-hours N      never remove an entry younger than N hours
#                                   (default 24)
#   prune.sh --images               also remove ddev-built images of projects
#                                   that are gone (see "image" lines below)
#
# Nothing else ever deletes from $WTO_STORE_ROOT. A lockfile bump moves a
# checkout to a new <dir>-<hash> entry, an opt-out copies the content back out,
# and a deleted worktree just stops pointing — each of those leaves the old
# entry behind on purpose, because another checkout may still use it. This is
# the one place that decides nobody does.
#
# "Somebody uses it" means one of the checkouts ddev knows about, or any linked
# worktree of one, has either
#   * a top-level symlink resolving into the entry (the host side), or
#   * a mount of it in .ddev/docker-compose.deps.yaml (the container side).
# Checkouts come from ~/.ddev/project_list.yaml, which ddev keeps without
# Docker running — so this works from a 04:30 launchd job too. If that file
# cannot be read, every entry would look unreferenced, so the script refuses.
#
# Also removes *.tmp.<pid> directories left by an apply.sh run that died
# mid-copy (the pid is no longer running), and project dirs left empty.
#
# And, for every registered Shopware project in WTO_DB_MODE=primary-ddev whose
# db container is running, the sales channel domains of worktrees that no
# longer exist (see apply.sh 2b). Reported as "domain" lines.
#
# Likewise the compiled theme folders (public/theme/<hash>) of those projects,
# in the primary and in worktrees using its database, that no sales channel
# uses any more. Reported as "theme" lines with their size. WTO_PRUNE_THEMES=0
# turns this off.
#
# Likewise the redis db number pair of every worktree that no longer exists
# (see apply.sh, WTO_SHARE_REDIS): freed, and its two databases emptied in the
# primary's redis when that runs. Reported as "redis" lines.
#
# And the Docker data of every worktree that no longer exists: the containers,
# volumes and built images of its ddev project, its ddev list entry and its
# rabbitmq vhost (see lib-cleanup.sh). Reported as "project" and "rabbitmq"
# lines. WTO_PRUNE_PROJECTS=0 turns this off.
#
# And the search indices (<prefix>_*) of every removed Magento clone worktree
# that used the primary's search (lib-magento.sh), deleted by name inside the
# primary's search container. Only a recorded worktree prefix is ever matched.
# Reported as "search" lines. WTO_PRUNE_SEARCH=0 turns this off.
#
# And the db seed volume (WTO_DB_CLONE_SCHEMA_ONLY, lib-clonedb.sh) of every
# repo that no longer sets it or is gone. Reported as "seed" lines.
# WTO_PRUNE_SEEDS=0 turns this off.
#
# Then the orphaned Docker volumes, whoever left them (see lib-cleanup.sh): a
# volume no container mounts, shaped like a ddev project's (<p>-mariadb,
# <p>_project_mutagen, ddev-<p>_redis, ...) or anonymous, whose project is not
# in the ddev list with an existing checkout. Reported as "volume" lines with
# project and size, then a total; --apply removes them and reports the space
# reclaimed. WTO_PRUNE_VOLUMES=0 turns this off; WTO_PRUNE_KEEP_PROJECTS (names,
# default "") are never touched. With --images, ddev-built
# images of such projects that no container uses are "image" lines.
#
# Output is one tab-separated line per decision — action, path, detail — then
# a summary line. Sizes are du's apparent size: APFS clones share blocks, so
# the disk actually freed can be less.
set -uo pipefail

WTO_HOME="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
. "$WTO_HOME/lib.sh"

usage() { sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//' >&2; exit 2; }

apply=0
images=0
min_age_hours=24
while [ $# -gt 0 ]; do
  case "$1" in
    --apply) apply=1 ;;
    --dry-run) apply=0 ;;
    --images) images=1 ;;
    --min-age-hours)
      [ $# -ge 2 ] && [[ "$2" =~ ^[0-9]+$ ]] || usage
      min_age_hours="$2"; shift ;;
    -h|--help) usage ;;
    *) printf 'prune.sh: unknown argument: %s\n' "$1" >&2; usage ;;
  esac
  shift
done

human() { awk -v k="$1" 'BEGIN { if (k >= 1048576) printf "%.1fG", k/1048576; else if (k >= 1024) printf "%.0fM", k/1024; else printf "%dK", k }'; }

# ---- worktree sales channel domains (primary-ddev) --------------------------

# Separate from the store: it needs Docker, the store pass does not. Each
# project runs in a subshell so its opt-in file cannot leak into the next.
prune_domains() {
  local root c
  [ -r "$1" ] || return 0
  command -v docker >/dev/null 2>&1 || return 0
  awk '/^[[:space:]]+approot:/ { sub(/^[[:space:]]+approot:[[:space:]]*/, ""); gsub(/^["\047]|["\047][[:space:]]*$/, ""); print }' "$1" \
  | while IFS= read -r root; do
    [ -d "$root/.ddev" ] && ! wto_is_linked_worktree "$root" || continue
    [ "$(wto_project_type "$root")" = "shopware6" ] || continue
    (
      wto_load_config "$root" 2>/dev/null && [ "$WTO_DB_MODE" = "primary-ddev" ] || exit 0
      c="$WTO_SHARED_DB_CONTAINER"
      db="$(wto_db_name "$root")"
      wto_container_running "$c" || { printf 'keep\t%s\tdomains not checked, %s is not running\n' "$root" "$c"; exit 0; }
      wto_sql_domain_hosts | wto_primary_mysql "$c" "$db" 2>/dev/null | wto_worktree_domain_hosts "$root" \
      | while read -r h state; do
        [ "$state" = "stale" ] || continue
        if [ "$apply" = "1" ]; then
          wto_sql_remove_domains "$h" | wto_primary_mysql "$c" "$db" 2>/dev/null \
            && wto_domain_registry_remove "$root" "$h" \
            && printf 'domain\t%s\tremoved from %s, worktree is gone\n' "$h" "$c"
        else
          printf 'domain\t%s\tin %s, worktree is gone\n' "$h" "$c"
        fi
      done
    )
  done
}

# ---- redis db number pairs (primary-ddev) -----------------------------------

# Free the pair of every worktree that no longer exists, and empty its two
# databases in the primary's redis so the next worktree that takes the numbers
# starts clean. Needs no Docker to free the numbers, only to empty the databases.
prune_redis() {
  local root rc p line cache http
  [ -r "$1" ] || return 0
  awk '/^[[:space:]]+approot:/ { sub(/^[[:space:]]+approot:[[:space:]]*/, ""); gsub(/^["\047]|["\047][[:space:]]*$/, ""); print }' "$1" \
  | while IFS= read -r root; do
    [ -d "$root/.ddev" ] && [ -e "$root/.git" ] && ! wto_is_linked_worktree "$root" || continue
    rc="$(wto_primary_container "$root" redis)"
    for p in $(wto_redis_stale "$root"); do
      line="$(wto_redis_entry_of "$root" "$p")"
      cache="$(printf '%s' "$line" | cut -f2)"; http="$(printf '%s' "$line" | cut -f3)"
      if [ "$apply" = "1" ]; then
        if command -v docker >/dev/null 2>&1 && wto_container_running "$rc"; then
          docker exec "$rc" redis-cli -n "$cache" flushdb >/dev/null 2>&1
          docker exec "$rc" redis-cli -n "$http" flushdb >/dev/null 2>&1
        fi
        wto_redis_forget "$root" "$p"
        printf 'redis\t%s\tfreed db %s and %s of %s, worktree is gone\n' "$p" "$cache" "$http" "$rc"
      else
        printf 'redis\t%s\tdb %s and %s of %s, worktree is gone\n' "$p" "$cache" "$http" "$rc"
      fi
    done
  done
}

# ---- Docker data of removed worktrees ---------------------------------------

# Containers, volumes, built images and the ddev list entry of every worktree
# apply.sh recorded whose path is gone (lib-cleanup.sh), plus its rabbitmq
# vhost in the primary's broker. Live worktrees are recorded here too, so one
# that never sees another ddev start is still cleaned up after removal.
prune_projects() {
  local root name path n p rc sv
  [ -r "$1" ] || return 0
  command -v docker >/dev/null 2>&1 || return 0
  awk '/^[[:space:]]+approot:/ { sub(/^[[:space:]]+approot:[[:space:]]*/, ""); gsub(/^["\047]|["\047][[:space:]]*$/, ""); print }' "$1" \
  | while IFS= read -r root; do
    [ -d "$root/.ddev" ] && [ -e "$root/.git" ] && ! wto_is_linked_worktree "$root" || continue
    git -C "$root" worktree list --porcelain 2>/dev/null | sed -n 's/^worktree //p' | tail -n +2 \
      | while IFS= read -r p; do [ -d "$p/.ddev" ] && wto_project_register "$p" "$(wto_project_name "$p")"; done
    wto_project_stale "$root" | while IFS=$'\t' read -r name path; do
      if [ "$apply" = "1" ]; then
        n="$(wto_project_remove "$name")"
        wto_project_forget "$root" "$name"
        printf 'project\t%s\tremoved %s docker objects of %s, worktree is gone\n' "$path" "${n:-0}" "$name"
      else
        n="$(wto_project_docker "$name" | sort -u | grep -c .)"
        printf 'project\t%s\t%s docker objects of %s, worktree is gone\n' "$path" "${n:-0}" "$name"
      fi
    done
    rc="$(wto_primary_container "$root" rabbitmq)"
    wto_rabbit_stale "$root" | while IFS= read -r p; do
      sv="$(wto_rabbit_saved "$root" "$p" | cut -f2 | head -n 1)"
      # A live worktree that reuses the same git id owns that vhost now.
      if [ -z "$sv" ] || wto_rabbit_vhost_live "$root" "$sv"; then
        [ "$apply" = "1" ] && wto_rabbit_forget "$root" "$p"
        continue
      fi
      if [ "$apply" = "1" ]; then
        # Without a running broker the line stays, so a later run drops it.
        wto_container_running "$rc" || { printf 'rabbitmq\t%s\tvhost %s kept, %s is not running\n' "$p" "$sv" "$rc"; continue; }
        wto_rabbit_drop_vhost "$rc" "$sv"
        wto_rabbit_forget "$root" "$p"
        printf 'rabbitmq\t%s\tdropped vhost %s of %s, worktree is gone\n' "$p" "$sv" "$rc"
      else
        printf 'rabbitmq\t%s\tvhost %s of %s, worktree is gone\n' "$p" "$sv" "$rc"
      fi
    done
  done
}

# ---- stale compiled theme folders (Shopware) --------------------------------

# public/theme/<hash> folders no sales channel points at any more (see
# wto_live_theme_dirs), in the primary and in its worktrees that read the
# primary's database. Never a live folder, never one younger than
# --min-age-hours, nothing at all when the live set cannot be worked out.
prune_themes() {
  local root c live d name kb total_kb=0 count=0 age
  [ -r "$1" ] || return 0
  live="$work/live-themes"
  awk '/^[[:space:]]+approot:/ { sub(/^[[:space:]]+approot:[[:space:]]*/, ""); gsub(/^["\047]|["\047][[:space:]]*$/, ""); print }' "$1" \
  | while IFS= read -r root; do
    [ -d "$root/.ddev" ] && [ -e "$root/.git" ] && ! wto_is_linked_worktree "$root" || continue
    wto_is_shopware "$root" || continue
    # A subshell per project, so its opt-in file (WTO_DB_NAME) cannot leak into the next.
    (
      wto_load_config "$root" 2>/dev/null || exit 0
      if ! wto_live_theme_dirs "$root" > "$live" 2>/dev/null; then
        printf 'keep\t%s\ttheme folders not checked, live set unknown\n' "$root/public/theme"
        exit 0
      fi
      wto_all_checkouts "$root" | while IFS= read -r c; do
        [ -d "$c/public/theme" ] && [ ! -L "$c/public/theme" ] || continue
        if [ "$c" != "$root" ]; then
          ( wto_load_config "$c" 2>/dev/null && [ "$WTO_DB_MODE" = "primary-ddev" ] ) || continue
        fi
        for d in "$c/public/theme"/*; do
          [ -d "$d" ] || continue
          name="$(basename "$d")"
          [[ "$name" =~ ^[0-9a-f]{32}$ ]] || continue
          grep -qxF -- "$name" "$live" && continue
          age=$(( ($(date +%s) - $(stat -c %Y "$d" 2>/dev/null || stat -f %m "$d")) / 3600 ))
          if [ "$age" -lt "$min_age_hours" ]; then
            printf 'keep\t%s\tstale theme folder, but under %s hours old\n' "$d" "$min_age_hours"
            continue
          fi
          kb="$(du -sk "$d" 2>/dev/null | awk '{print $1}')"
          if [ "$apply" = "1" ]; then
            rm -rf -- "$d"
            printf 'theme\t%s\tremoved, %s, no sales channel uses it\n' "$d" "$(human "${kb:-0}")"
          else
            printf 'theme\t%s\t%s, no sales channel uses it\n' "$d" "$(human "${kb:-0}")"
          fi
        done
      done
    )
  done
}

# ---- search indices of removed worktrees (Magento) ---------------------------

# Listed first, then deleted one by one by name: Elasticsearch refuses a
# wildcard DELETE by default. A stopped search container keeps the record, so
# a later run deletes them.
prune_search() {
  local root p prefix sc names n
  [ -r "$1" ] || return 0
  command -v docker >/dev/null 2>&1 || return 0
  awk '/^[[:space:]]+approot:/ { sub(/^[[:space:]]+approot:[[:space:]]*/, ""); gsub(/^["\047]|["\047][[:space:]]*$/, ""); print }' "$1" \
  | while IFS= read -r root; do
    [ -d "$root/.ddev" ] && [ -e "$root/.git" ] && ! wto_is_linked_worktree "$root" || continue
    wto_search_stale "$root" | while IFS=$'\t' read -r p prefix sc; do
      [ -n "$prefix" ] || continue
      # git reuses worktree ids: a live worktree with the same prefix owns them now.
      if wto_search_prefix_live "$root" "$prefix"; then
        [ "$apply" = "1" ] && wto_search_forget "$root" "$p"
        continue
      fi
      if ! wto_container_running "$sc"; then
        printf 'keep\t%s\tsearch indices %s_* kept, %s is not running\n' "$p" "$prefix" "$sc"
        continue
      fi
      names="$(wto_search_indices "$sc" "$prefix")"
      n="$(printf '%s' "$names" | grep -c . || true)"
      if [ "$apply" = "1" ]; then
        n="$(wto_search_drop "$sc" "$prefix")"
        wto_search_forget "$root" "$p"
        printf 'search\t%s\tdeleted %s indices %s_* from %s, worktree is gone\n' "$p" "$n" "$prefix" "$sc"
      else
        printf 'search\t%s\t%s indices %s_* in %s, worktree is gone\n' "$p" "$n" "$prefix" "$sc"
      fi
    done
  done
}

# ---- db seeds (WTO_DB_CLONE_SCHEMA_ONLY) -------------------------------------

# The seed volume of a repo that no longer sets WTO_DB_CLONE_SCHEMA_ONLY, or
# whose checkout is gone (lib-clonedb.sh). Found by the label apply.sh gives
# it, which names the repo, so a repo ddev no longer lists is found too. Its
# record goes with it. A seed that is being built or copied (its lock is held)
# is kept. Worktree volumes already copied from it are their own and stay.
prune_db_seeds() {
  local v root why lock
  command -v docker >/dev/null 2>&1 || return 0
  docker volume ls -q --filter "label=$WTO_SEED_LABEL" 2>/dev/null | sort -u | while IFS= read -r v; do
    [ -n "$v" ] || continue
    root="$(docker volume inspect -f "{{index .Labels \"$WTO_SEED_LABEL\"}}" "$v" 2>/dev/null)"
    why=""
    if [ -z "$root" ]; then
      why="its label names no repo"
    elif [ ! -d "$root/.ddev" ]; then
      why="its repo $root is gone"
    elif ! ( wto_load_config "$root" 2>/dev/null && wto_seed_enabled ); then
      why="$root no longer sets WTO_DB_CLONE_SCHEMA_ONLY"
    fi
    [ -n "$why" ] || continue
    if [ "$apply" != "1" ]; then
      printf 'seed\t%s\t%s\n' "$v" "$why"
      continue
    fi
    lock=""
    if [ -d "$root/.ddev" ]; then
      lock="$(wto_seed_meta_path "$root" 2>/dev/null || true)"
      if [ -n "$lock" ] && ! wto_lock_entry "$lock" 0; then
        printf 'keep\t%s\tlocked by a running apply.sh or hub-db reseed\n' "$v"
        continue
      fi
    fi
    if docker volume rm "$v" >/dev/null 2>&1; then
      [ -n "$lock" ] && rm -f "$lock"
      printf 'seed\t%s\tremoved, %s\n' "$v" "$why"
    else
      printf 'keep\t%s\tcould not remove, a container still uses it\n' "$v"
    fi
    [ -n "$lock" ] && wto_unlock_entry "$lock"
  done
  return 0
}

# ---- orphaned volumes and images --------------------------------------------

# Everything prune_projects cannot know about: see lib-cleanup.sh. One pass,
# one total. The volume sizes come from `docker system df -v`, which can take
# minutes on a Mac with hundreds of volumes.
prune_volumes() {
  local live="$work/live-projects" v p why kb total_kb=0 count=0 sizes rest img sz img_kb=0 img_count=0
  command -v docker >/dev/null 2>&1 || return 0
  if ! wto_ddev_live_projects > "$live" 2>/dev/null; then
    printf 'keep\t%s\tvolumes not checked, ddev project list unreadable or empty\n' "$list"
    return 0
  fi
  sizes="$work/volume-sizes"; wto_volume_sizes > "$sizes"
  while IFS=$'\t' read -r v p why; do
    kb="$(awk -F'\t' -v v="$v" '$1 == v { print $2; exit }' "$sizes" | wto_size_kb)"
    kb="${kb:-0}"
    if [ "$apply" = "1" ]; then
      wto_volume_remove "$v" || { printf 'keep\t%s\tcould not remove, a container still uses it\n' "$v"; continue; }
    fi
    printf 'volume\t%s\t%s, %s\n' "$v" "$(human "$kb")" "$why"
    total_kb=$((total_kb + kb)); count=$((count + 1))
  done < <(wto_orphan_volumes "$live")
  if [ "$images" = "1" ]; then
    while IFS=$'\t' read -r img p sz; do
      kb="$(printf '%s\n' "$sz" | wto_size_kb)"
      if [ "$apply" = "1" ]; then
        docker rmi "$img" >/dev/null 2>&1 || { printf 'keep\t%s\tcould not remove, still in use\n' "$img"; continue; }
      fi
      printf 'image\t%s\t%s, built for %s which is gone\n' "$img" "$(human "$kb")" "$p"
      img_kb=$((img_kb + kb)); img_count=$((img_count + 1))
    done < <(wto_orphan_images "$live")
  fi
  if [ "$apply" = "1" ]; then
    printf 'volume\ttotal\tremoved %d, reclaimed %s\n' "$count" "$(human "$total_kb")"
    [ "$images" = "1" ] && printf 'image\ttotal\tremoved %d, reclaimed %s\n' "$img_count" "$(human "$img_kb")"
  else
    printf 'volume\ttotal\t%d orphaned, %s reclaimable, pass --apply to remove\n' "$count" "$(human "$total_kb")"
    [ "$images" = "1" ] && printf 'image\ttotal\t%d orphaned, %s reclaimable\n' "$img_count" "$(human "$img_kb")"
  fi
}

store="${WTO_STORE_ROOT:-$HOME/.cache/ddev-worktree-deps}"
store="${store%/}"
list="${WTO_DDEV_PROJECT_LIST:-$HOME/.ddev/project_list.yaml}"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

case "$store" in
  ""|/|"$HOME") wto_die "refusing to prune store root '$store'" ;;
esac
[ "${WTO_PRUNE_DOMAINS:-1}" = "1" ] && prune_domains "$list"
[ "${WTO_PRUNE_REDIS:-1}" = "1" ] && prune_redis "$list"
[ "${WTO_PRUNE_SEARCH:-1}" = "1" ] && prune_search "$list"
[ "${WTO_PRUNE_THEMES:-1}" = "1" ] && prune_themes "$list"
# Volumes first: a stale worktree's volumes without a container are sized and
# removed here, the ones with containers by prune_projects right after.
[ "${WTO_PRUNE_VOLUMES:-1}" = "1" ] && prune_volumes
[ "${WTO_PRUNE_PROJECTS:-1}" = "1" ] && prune_projects "$list"
[ "${WTO_PRUNE_SEEDS:-1}" = "1" ] && prune_db_seeds
[ -d "$store" ] || { printf 'summary\t%s\tno store — nothing to prune\n' "$store"; exit 0; }
[ -r "$list" ] || wto_die "cannot read ddev project list $list — without it every entry looks unreferenced, refusing"
# One spelling for the store: a symlinked root is scanned through its real
# path, and every reference is resolved the same way before comparing.
store="$(cd -P "$store" && pwd -P)"

# canon <path> [<base>] — absolute, slash-squeezed, parent resolved through
# symlinks. A relative symlink target resolves against <base>.
canon() {
  local p="$1" d
  case "$p" in /*) ;; *) p="${2:-$PWD}/$p" ;; esac
  p="$(printf '%s' "$p" | tr -s /)"
  p="${p%/}"
  d="$(dirname "$p")"
  if [ -d "$d" ]; then
    printf '%s/%s\n' "$(cd -P "$d" && pwd -P)" "$(basename "$p")"
  else
    printf '%s\n' "$p"
  fi
}

# Anything touched from here on was used after the reference scan began, so
# the scan may have missed its new link. The under-lock re-check keeps it.
scan_start="$(date +%s)"

# ---- who is still pointing into the store -----------------------------------

awk '/^[[:space:]]+approot:/ {
       sub(/^[[:space:]]+approot:[[:space:]]*/, "")
       gsub(/^["\047]|["\047][[:space:]]*$/, "")
       print
     }' "$list" > "$work/approots"
[ -s "$work/approots" ] || wto_die "no approot entries in $list — refusing rather than treating every entry as unreferenced"

# Registered projects and every linked worktree of theirs. A repo whose
# worktrees cannot be listed would hide their references, so that aborts.
# (No pipe into this loop: wto_die has to end the script, not a subshell.)
while IFS= read -r root; do
  [ -d "$root" ] || continue
  printf '%s\n' "$root"
  [ -e "$root/.git" ] || continue
  git -C "$root" worktree list --porcelain > "$work/wt" 2>/dev/null \
    || wto_die "git worktree list failed in $root — refusing rather than missing its worktrees"
  sed -nE 's/^worktree (.*)$/\1/p' "$work/wt"
done < "$work/approots" > "$work/checkouts.raw"

# Plus every root apply.sh recorded as a user (see wto_mark_store_use). That
# catches a checkout ddev no longer lists; it still has to link here to count.
find "$store" -mindepth 4 -maxdepth 4 -path '*/.users/*' -type f 2>/dev/null \
  | while IFS= read -r u; do head -n 1 "$u"; done >> "$work/checkouts.raw"
sort -u "$work/checkouts.raw" > "$work/checkouts"

# Every scan must succeed: a checkout whose links or compose file cannot be
# read would hide its references, so that aborts like a git failure does.
while IFS= read -r c; do
  [ -d "$c" ] || continue
  find "$c" -mindepth 1 -maxdepth 1 -type l > "$work/links" 2>/dev/null \
    || wto_die "cannot list $c — refusing rather than missing its references"
  while IFS= read -r l; do
    canon "$(readlink "$l")" "$c"
  done < "$work/links"
  # An untraversable .ddev makes the compose file look absent, not unreadable.
  if [ -d "$c/.ddev" ] && [ ! -x "$c/.ddev" ]; then
    wto_die "cannot enter $c/.ddev — refusing rather than missing its mounts"
  fi
  compose="$c/.ddev/docker-compose.deps.yaml"
  if [ -e "$compose" ]; then
    [ -r "$compose" ] || wto_die "cannot read $compose — refusing rather than missing its mounts"
    sed -nE 's/^[[:space:]]*-[[:space:]]*"?([^":]+):.*$/\1/p' "$compose" > "$work/mounts" \
      || wto_die "cannot read $compose — refusing rather than missing its mounts"
    while IFS= read -r m; do canon "$m"; done < "$work/mounts"
  fi
done < "$work/checkouts" > "$work/refs.raw"
awk -v s="$store/" 'index($0, s) == 1' "$work/refs.raw" | sort -u > "$work/refs"

is_referenced() {
  awk -v e="$1" '$0 == e || index($0, e "/") == 1 { found = 1; exit } END { exit !found }' "$work/refs"
}

# ---- decide -----------------------------------------------------------------

now="$(date +%s)"
# GNU `stat -f` means --file-system and prints plenty before failing, so pick
# the dialect once instead of chaining a fallback.
if stat -c %Y / >/dev/null 2>&1; then
  mtime() { stat -c %Y "$1"; }
else
  mtime() { stat -f %m "$1"; }
fi
age_hours() { echo $(( (now - $(mtime "$1")) / 3600 )); }
size_kb() { du -sk "$1" 2>/dev/null | awk '{print $1}'; }

remove() {
  case "$1" in
    "$store"/?*/?*) rm -rf -- "$1" ;;
    *) wto_die "refusing to remove '$1' — not inside $store/<project>/" ;;
  esac
}

reclaim_kb=0
count=0
: > "$work/pruned"

# Entries first: removing a stale tmp inside one bumps its mtime, which would
# otherwise reset the age gate on an entry that is already unreferenced.
while IFS= read -r e; do
  [[ "$(basename "$e")" =~ -[0-9a-f]{12}$ ]] || continue
  is_referenced "$e" && continue
  age_h="$(age_hours "$e")"
  if [ "$age_h" -lt "$min_age_hours" ]; then
    printf 'keep\t%s\tunreferenced, but %sh old < %sh\n' "$e" "$age_h" "$min_age_hours"
    continue
  fi
  kb="$(size_kb "$e")"
  if [ "$apply" = "1" ]; then
    # Under the lock apply.sh takes while it links: a concurrent start either
    # touched the entry before we got here (re-check sees it) or waits and then
    # finds it gone and reseeds. Rename first, delete after — the rm of a big
    # tree takes seconds, the rename is atomic. A crash mid-rm leaves an
    # <entry>.tmp.<pid> that the tmp pass below reclaims next run.
    if ! wto_lock_entry "$e"; then
      printf 'keep\t%s\tlocked by a running apply.sh\n' "$e"
      continue
    fi
    # Independent of the age gate: at --min-age-hours 0 an apply.sh that linked
    # the entry mid-run would otherwise still lose it.
    m="$(mtime "$e")"
    if [ "$m" -ge "$scan_start" ] || [ "$(( ($(date +%s) - m) / 3600 ))" -lt "$min_age_hours" ]; then
      wto_unlock_entry "$e"
      printf 'keep\t%s\tused during this run\n' "$e"
      continue
    fi
    doomed="$e.tmp.$$"
    mv "$e" "$doomed" || { wto_unlock_entry "$e"; wto_die "could not move $e aside"; }
    wto_unlock_entry "$e"
  fi
  printf 'prune\t%s\t%s, unreferenced, %sd old\n' "$e" "$(human "$kb")" "$((age_h / 24))"
  reclaim_kb=$((reclaim_kb + kb)); count=$((count + 1))
  printf '%s\n' "$e" >> "$work/pruned"
  if [ "$apply" = "1" ]; then
    remove "$doomed"
    # A flat entry's user records live beside it, not inside it.
    flat_users="$(dirname "$e")/.users/$(basename "$e")"
    [ -d "$flat_users" ] && remove "$flat_users"
  fi
done < <(find "$store" -mindepth 2 -maxdepth 2 -type d 2>/dev/null | sort)

# Leftovers of an interrupted apply.sh: <entry>.tmp.<pid> beside the entries,
# or <entry>/<dir>.tmp.<pid> inside one. Anything else named *.tmp.* is not ours.
while IFS= read -r t; do
  name="$(basename "$t")"
  pid="${name##*.tmp.}"
  [[ "$pid" =~ ^[0-9]+$ ]] || continue
  parent="$(basename "$(dirname "$t")")"
  if [ "$(dirname "$(dirname "$t")")" = "$store" ]; then
    [[ "$name" =~ -[0-9a-f]{12}\.tmp\.[0-9]+$ ]] || continue
  else
    [[ "$parent" =~ ^(.+)-[0-9a-f]{12}$ ]] && [ "$name" = "${BASH_REMATCH[1]}.tmp.$pid" ] || continue
    grep -qxF "$(dirname "$t")" "$work/pruned" && continue   # goes with its entry
  fi
  if wto_pid_alive "$pid"; then
    printf 'keep\t%s\tpid %s still running\n' "$t" "$pid"
    continue
  fi
  # A seed or migration mid-flight holds the only copy between two mv's; a
  # dead pid alone is not proof enough for something that young.
  if [ "$(age_hours "$t")" -lt 1 ]; then
    printf 'keep\t%s\tpid %s gone, but under an hour old\n' "$t" "$pid"
    continue
  fi
  kb="$(size_kb "$t")"
  printf 'tmp\t%s\t%s, pid %s not running\n' "$t" "$(human "$kb")" "$pid"
  reclaim_kb=$((reclaim_kb + kb)); count=$((count + 1))
  [ "$apply" = "1" ] && remove "$t"
done < <(find "$store" -mindepth 2 -maxdepth 3 -type d -name '*.tmp.*' -prune 2>/dev/null)

if [ "$apply" = "1" ]; then
  find "$store" -mindepth 2 -maxdepth 2 -type d -name .users -empty -delete 2>/dev/null
  find "$store" -mindepth 1 -maxdepth 1 -type d -empty -delete 2>/dev/null
  printf 'summary\t%s\tremoved %d, %s\n' "$store" "$count" "$(human "$reclaim_kb")"
else
  printf 'summary\t%s\tdry run: %d to remove, %s — pass --apply to delete\n' \
    "$store" "$count" "$(human "$reclaim_kb")"
fi
