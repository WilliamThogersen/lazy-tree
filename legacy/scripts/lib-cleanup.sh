# shellcheck shell=bash
# lib-cleanup.sh - the Docker data a removed worktree leaves behind. Sourced by
# lib.sh.
#
# `git worktree remove` deletes the checkout, but its DDEV project lives on in
# Docker: the db volume (a full import is 15 GB for a Shopware shop), the
# mutagen, redis, search and rabbitmq volumes, the ddev-webserver and
# ddev-dbserver images built for it, stopped containers and the ddev project
# list entry. Measured on one machine: 86 GB of it, and a full Docker disk.
#
# apply.sh records the ddev project name of every linked worktree it prepares
# in wto-worktree-projects in the git common dir (name, path). prune.sh removes
# the Docker data of a recorded name once its path is gone. Only recorded names
# are ever touched, never a look-alike: shop-crm is another project, not a
# worktree of shop.

# wto_projects_registry <root> - where the names are recorded.
wto_projects_registry() {
  local c
  c="$(git -C "$1" rev-parse --git-common-dir 2>/dev/null)" || return 1
  case "$c" in /*) ;; *) c="$(cd "$1" && cd "$c" && pwd -P)" ;; esac
  printf '%s/wto-worktree-projects' "$c"
}

# wto_project_register <root> <name> - record a worktree's ddev project name.
wto_project_register() {
  local f
  f="$(wto_projects_registry "$1")" || return 0
  grep -qxF "$2	$1" "$f" 2>/dev/null && return 0
  printf '%s\t%s\n' "$2" "$1" >> "$f"
}

# wto_project_forget <root> <name> - drop a name from the record.
wto_project_forget() {
  local f tmp
  f="$(wto_projects_registry "$1")" || return 0
  [ -f "$f" ] || return 0
  tmp="$(mktemp)"
  awk -F'\t' -v n="$2" '$1 != n' "$f" > "$tmp" || true
  cat "$tmp" > "$f"; rm -f "$tmp"
}

# wto_project_stale <root> - "name<TAB>path" of recorded worktrees whose path is
# gone. A name a live checkout still uses (a worktree re-added at another path
# under the same git id) is never stale.
wto_project_stale() {
  local f live name path p
  f="$(wto_projects_registry "$1")" || return 0
  [ -f "$f" ] || return 0
  local listed approot
  listed="$(git -C "$1" worktree list --porcelain 2>/dev/null | sed -n 's/^worktree //p')"
  live="$(printf '%s\n' "$listed" | while IFS= read -r p; do [ -d "$p" ] && wto_project_name "$p"; echo; done)"
  while IFS=$'\t' read -r name path; do
    [ -n "$name" ] && [ ! -d "$path" ] || continue
    printf '%s\n' "$live" | grep -qxF "$name" && continue
    # Still a git worktree (on a disk that is not mounted, say): not gone.
    printf '%s\n' "$listed" | grep -qxF "$path" && continue
    # ddev knows the name at another path: another clone of the repo owns it.
    approot="$(wto_ddev_approot "$name")"
    [ -z "$approot" ] || [ "$approot" = "$path" ] || continue
    printf '%s\t%s\n' "$name" "$path"
  done < "$f"
}

# wto_ddev_approot <name> - the approot ddev's project list records for a
# project name, empty when it has none.
wto_ddev_approot() {
  wto_ddev_projects | awk -F'\t' -v n="$1" '$1 == n { print $2; exit }'
}

# wto_project_docker <name> - the Docker objects of one ddev project, as
# "container|volume|image <id>" lines. Names are matched exactly: ddev's
# container prefix ddev-<name>-, its volumes <name>-mariadb, <name>_*,
# ddev-<name>_* and ddev-<name>-snapshots, its images' -<name>-built tags.
wto_project_docker() {
  local n="$1" re
  re="$(printf '%s' "$n" | sed 's/[.[\*^$()+?{|]/\\&/g')"
  docker ps -a --filter "label=com.ddev.site-name=$n" --format 'container {{.Names}}' 2>/dev/null
  docker ps -a --format '{{.Names}}' 2>/dev/null \
    | grep -E "^ddev-${re}-[a-z0-9_]+$" | sed 's/^/container /'
  docker volume ls -q 2>/dev/null \
    | grep -E "^(${re}-mariadb|${re}_.+|ddev-${re}_.+|ddev-${re}-snapshots)$" | sed 's/^/volume /'
  docker images --format '{{.Repository}}:{{.Tag}}' 2>/dev/null \
    | grep -E "^ddev/ddev-(webserver|dbserver-[a-z0-9.-]+):v[0-9]+\.[0-9]+\.[0-9]+-${re}-built$" | sed 's/^/image /'
}

# wto_project_remove <name> - remove those objects and unlist the project.
# Containers first: a volume or image a container holds cannot be removed.
wto_project_remove() {
  local n="$1" objs kind id
  objs="$(wto_project_docker "$n" | sort -u)"
  for kind in container volume image; do
    printf '%s\n' "$objs" | sed -n "s/^$kind //p" | while IFS= read -r id; do
      [ -n "$id" ] || continue
      case "$kind" in
        container) docker rm -f "$id" >/dev/null 2>&1 ;;
        volume)
          # DDEV's short-lived start-chown-* helpers can hold a volume too.
          docker ps -aq --filter "volume=$id" 2>/dev/null | while IFS= read -r h; do
            docker rm -f "$h" >/dev/null 2>&1
          done
          docker volume rm -f "$id" >/dev/null 2>&1 ;;
        image) docker rmi "$id" >/dev/null 2>&1 ;;
      esac
    done
  done
  if command -v ddev >/dev/null 2>&1; then ddev stop --unlist "$n" >/dev/null 2>&1 || true; fi
  printf '%s\n' "$objs" | grep -c . || true
}

# ---- orphaned volumes and images --------------------------------------------
#
# The registry above only knows worktrees apply.sh saw. Volumes also outlive
# projects removed before it existed, ddev projects whose approot is gone,
# every `ddev stop --unlist`, and the anonymous volumes of stopped containers.
# These helpers find them from Docker and ddev's own list instead. A volume is
# only ever an orphan when ALL of these hold:
#   * no container, running or stopped, mounts it (docker's dangling filter),
#   * its name has a ddev project shape (<p>-mariadb, <p>_project_mutagen,
#     <p>_rabbitmq, ddev-<p>_elasticsearch, ddev-<p>-snapshots, ...) or it is an
#     anonymous volume, and
#   * its project (from its name and, where it has them, its com.ddev.site-name
#     and ddev-<name> compose project labels) is not in the ddev list with an approot that still exists.
# Anything that does not match a known shape (ddev-global-cache, another
# compose project's data) is never touched.

# wto_ddev_live_projects - names in ddev's list whose approot still exists, and
# of every ddev checkout next to such an approot (or its .worktrees dir). An
# approot on a volume that is not mounted counts as existing. Fails when the
# list cannot be read or names nothing, since every volume would look orphaned.
wto_ddev_live_projects() {
  local list="${WTO_DDEV_PROJECT_LIST:-$HOME/.ddev/project_list.yaml}" n a out
  [ -r "$list" ] || return 1
  out="$(wto_ddev_projects)"
  [ -n "$out" ] || return 1
  while IFS=$'\t' read -r n a; do
    [ -n "$n" ] || continue
    if [ -d "$a" ]; then
      printf '%s\n' "$n"
      # A checkout beside it that ddev does not list (unlisted after a
      # poweroff, never started) still owns its volumes.
      for d in "$(dirname "$a")"/*/ "$(dirname "$a")"/*.worktrees/*/; do
        [ -f "${d}.ddev/config.yaml" ] || continue
        # The ddev name: key, which need not match the directory name.
        for f in "${d}.ddev/config.yaml" "${d}.ddev/config.local.yaml"; do
          sed -nE 's/^name:[[:space:]]*["\047]?([^"\047#[:space:]]+).*/\1/p' "$f" 2>/dev/null
        done
        wto_project_name "${d%/}"; echo
      done
      continue
    fi
    case "$a" in /Volumes/*) [ -d "/Volumes/$(printf '%s' "${a#/Volumes/}" | cut -d/ -f1)" ] || printf '%s\n' "$n" ;; esac
  done <<< "$out"
  # Projects the user pinned: a ticket-named project that ddev does not list.
  printf '%s\n' ${WTO_PRUNE_KEEP_PROJECTS-} | tr ',' '\n'
}

# wto_volume_project <volume> - the ddev project a volume belongs to by its
# name, empty when the name has no ddev project shape.
wto_volume_project() {
  local v="$1"
  case "$v" in
    ddev-*-snapshots) v="${v#ddev-}"; printf '%s' "${v%-snapshots}" ;;
    ddev-*_elasticsearch|ddev-*_opensearch|ddev-*_redis) v="${v#ddev-}"; printf '%s' "${v%_*}" ;;
    *-mariadb) printf '%s' "${v%-mariadb}" ;;
    *-mysql) printf '%s' "${v%-mysql}" ;;
    *-postgres) printf '%s' "${v%-postgres}" ;;
    *_project_mutagen) printf '%s' "${v%_project_mutagen}" ;;
    *_rabbitmq) printf '%s' "${v%_rabbitmq}" ;;
  esac
}

# wto_size_kb - "10.5GB", "512MB", "3kB", "0B" lines on stdin to whole KB.
wto_size_kb() {
  awk '{
    n = $0; u = $0; sub(/[A-Za-z]+$/, "", n); sub(/^[0-9.]+/, "", u); u = toupper(u)
    m = (u == "GB") ? 1048576 : (u == "MB") ? 1024 : (u == "KB") ? 1 : (u == "TB") ? 1073741824 : 1/1024
    printf "%d\n", n * m
  }'
}

# wto_volume_sizes - "volume<TAB>size" for every volume, from the "Local
# Volumes" table of `docker system df -v`. That call is slow with hundreds of
# volumes, so callers ask once.
wto_volume_sizes() {
  docker system df -v 2>/dev/null | awk '
    /^Local Volumes space usage/ { on = 1; next }
    on && /^VOLUME NAME/ { next }
    on && NF == 0 { if (seen) exit; next }
    on { seen = 1; print $1 "\t" $NF }
  '
}

# wto_orphan_volumes <live-projects-file> - "volume<TAB>project<TAB>why" for each
# orphaned volume. project is "-" for an anonymous one.
wto_orphan_volumes() {
  local live="$1" v p lab site
  docker volume ls -q --filter dangling=true 2>/dev/null | sort -u | while IFS= read -r v; do
    [ -n "$v" ] || continue
    if [[ "$v" =~ ^[0-9a-f]{64}$ ]]; then
      # Only docker's own anonymous label counts; a 64-hex name alone does not.
      docker volume inspect -f '{{json .Labels}}' "$v" 2>/dev/null | grep -q 'com.docker.volume.anonymous' || continue
      printf '%s\t-\tanonymous volume, no container uses it\n' "$v"
      continue
    fi
    p="$(wto_volume_project "$v")"
    [ -n "$p" ] || continue
    # The label ddev's compose project gives it (ddev-<name>) names the project
    # too: when the two disagree, either one being live keeps the volume.
    lab="$(docker volume inspect -f '{{index .Labels "com.ddev.site-name"}}{{"\t"}}{{index .Labels "com.docker.compose.project"}}' "$v" 2>/dev/null)"
    site="${lab%%$'\t'*}"; lab="${lab#*$'\t'}"
    [ -n "$site" ] && grep -qxF "$site" "$live" && continue
    case "$lab" in ddev-?*) grep -qxF "${lab#ddev-}" "$live" && continue ;; ?*) continue ;; esac
    grep -qxF "$p" "$live" && continue
    printf '%s\t%s\tproject %s is not in ddev list or its checkout is gone\n' "$v" "$p" "$p"
  done
}

# wto_orphan_images <live-projects-file> - "image<TAB>project<TAB>size" for every
# ddev-built image whose project is no longer live and that no container uses.
wto_orphan_images() {
  local live="$1" img sz p used
  used="$(docker ps -a --format '{{.Image}}' 2>/dev/null)"
  docker images --format '{{.Repository}}:{{.Tag}}{{"\t"}}{{.Size}}' 2>/dev/null \
  | while IFS=$'\t' read -r img sz; do
    p="$(printf '%s' "$img" | sed -nE 's#^ddev/ddev-(webserver|dbserver-[a-z0-9.-]+):v[0-9]+\.[0-9]+\.[0-9]+-(.+)-built$#\2#p')"
    [ -n "$p" ] || continue
    grep -qxF "$p" "$live" && continue
    printf '%s\n' "$used" | grep -qxF "$img" && continue
    printf '%s\t%s\t%s\n' "$img" "$p" "${sz:-0B}"
  done
}

# wto_volume_remove <volume> - remove one volume; DDEV's short-lived
# start-chown-* helpers can hold it, a real container makes this fail.
wto_volume_remove() {
  local h
  # Only DDEV's chown helpers; any other container makes `volume rm` fail.
  docker ps -a --filter "volume=$1" --format '{{.Names}}' 2>/dev/null | grep -E '^(ddev-)?start-chown' | while IFS= read -r h; do
    docker rm -f "$h" >/dev/null 2>&1
  done
  docker volume rm "$1" >/dev/null 2>&1
}
