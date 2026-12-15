# shellcheck shell=bash
# lib-clonedb.sh - WTO_DB_MODE=clone: a worktree's own database, seeded in
# seconds from the primary's. Sourced by lib.sh.
#
# The worktree keeps DDEV's own db service. Before its first start, its db
# volume (<project>-mariadb) is filled with a copy-on-write clone of the
# primary's whole datadir: the primary's db container is paused (so every file
# is read at the same instant, like a power cut InnoDB recovers from), the
# volume is copied with `cp -a --reflink=always`, and the container is
# unpaused. Measured on a 14 GB Shopware database on OrbStack (btrfs): paused
# for 6 seconds, mysqld up on the clone 10 seconds later, no extra disk until
# the two databases diverge. A dump and import of the same data takes 15 to 30
# minutes and a full copy of the disk.
#
# Without reflink support (Docker Desktop's ext4) the copy would be a full one
# while the primary stays paused, so it is refused unless
# WTO_DB_CLONE_FULL_COPY=1.
#
# With WTO_DB_CLONE_SCHEMA_ONLY set, none of the above happens: the worktree's
# volume is copied from the repo's seed instead (see "the seed" below).

# The marker a clone in progress leaves in the volume. A volume that still has
# it was interrupted and is cloned again; one without it is never touched.
WTO_CLONE_MARKER="wto-clone-incomplete"

# wto_db_volume_of <container> - the volume mounted at /var/lib/mysql.
wto_db_volume_of() {
  docker container inspect -f '{{range .Mounts}}{{if eq .Destination "/var/lib/mysql"}}{{.Name}}{{end}}{{end}}' "$1" 2>/dev/null
}

# wto_worktree_db_volume <root> - DDEV's db volume name for this checkout.
# DDEV names it <project>-mariadb for MySQL as well.
wto_worktree_db_volume() { printf '%s-mariadb' "$(wto_project_name "$1")"; }

# wto_worktree_db_container <root> - DDEV's db container for this checkout.
wto_worktree_db_container() { printf 'ddev-%s-db' "$(wto_project_name "$1")"; }

# wto_volume_state <volume> <image> - missing, empty, incomplete or data.
wto_volume_state() {
  local out
  docker volume inspect "$1" >/dev/null 2>&1 || { printf missing; return; }
  out="$(docker run --rm --user 0 -v "$1:/v" --entrypoint sh "$2" -c \
    "if [ -e /v/$WTO_CLONE_MARKER ]; then echo incomplete; elif [ -n \"\$(ls -A /v)\" ]; then echo data; else echo empty; fi" 2>/dev/null)"
  printf '%s' "${out:-data}"
}

# wto_clone_lock_path <root> - one clone at a time per repo: two clones would
# pause and unpause the same primary under each other.
wto_clone_lock_path() {
  local c
  c="$(git -C "$1" rev-parse --git-common-dir 2>/dev/null)" || return 1
  case "$c" in /*) ;; *) c="$(cd "$1" && cd "$c" && pwd -P)" ;; esac
  printf '%s/wto-db-clone' "$c"
}

# wto_copy_volume <src-volume> <dst-volume> <image> <reflink:always|never>
# - copy one volume into another, behind the in-progress marker.
wto_copy_volume() {
  local flag="--reflink=always"
  [ "$4" = "never" ] && flag=""
  docker run --rm --user 0 -v "$1:/src:ro" -v "$2:/dst" --entrypoint sh "$3" -c \
    "find /dst -mindepth 1 -delete && touch /dst/$WTO_CLONE_MARKER && cp -a $flag /src/. /dst/ && rm -f /dst/$WTO_CLONE_MARKER" >/dev/null 2>&1
}

# wto_clone_db <root> <primary-db-container> - fill this worktree's db volume
# from the primary's, unless it already holds its own data. Dies on failure.
wto_clone_db() {
  local root="$1" src="$2" img srcvol dst state paused=0 rc lock wc
  dst="$(wto_worktree_db_volume "$root")"
  img="$(docker container inspect -f '{{.Config.Image}}' "$src" 2>/dev/null)" \
    || wto_die "the primary's database container $src does not exist; run ddev start in $(wto_primary_root "$root") first"
  srcvol="$(wto_db_volume_of "$src")"
  [ -n "$srcvol" ] || wto_die "$src has no volume at /var/lib/mysql; cannot clone it"
  state="$(wto_volume_state "$dst" "$img")"
  case "$state" in
    data) return 0 ;;
    incomplete) wto_log "db clone: $dst holds an interrupted clone; cloning again" ;;
    empty) wto_log "db clone: $dst is empty; cloning into it" ;;
  esac
  wc="$(wto_worktree_db_container "$root")"
  if wto_container_running "$wc"; then
    wto_log "db clone: $wc is running on an empty volume; stop it (ddev stop) and start again to clone"
    return 0
  fi
  # WTO_DB_CLONE_SCHEMA_ONLY: copy the repo's seed instead, never pausing the
  # primary. The seed is dumped from a running server, so a stopped primary is
  # left for apply.sh's second call, after it has started it.
  if wto_seed_enabled; then
    wto_container_running "$src" || return 0
    wto_seed_run "$root" "$src" "$img" "" "$dst"
    return 0
  fi
  lock="$(wto_clone_lock_path "$root")" || wto_die "db clone: no git dir for $root"
  wto_lock_entry "$lock" "${WTO_LOCK_WAIT:-120}" || wto_die "db clone: another clone of this repo is running; retry"
  # Another apply of this worktree may have cloned while this one waited.
  if [ "$(wto_volume_state "$dst" "$img")" = "data" ]; then wto_unlock_entry "$lock"; return 0; fi
  docker volume create "$dst" >/dev/null || { wto_unlock_entry "$lock"; wto_die "db clone: could not create volume $dst"; }

  # Paused, the primary cannot write, so the copy is one point in time. The
  # trap unpauses it if this script is interrupted mid-copy.
  if wto_container_running "$src"; then
    trap 'docker unpause "'"$src"'" >/dev/null 2>&1' EXIT INT TERM
    if ! docker pause "$src" >/dev/null 2>&1; then
      trap - EXIT INT TERM
      wto_unlock_entry "$lock"
      wto_die "db clone: could not pause $src; a copy of a running database is not consistent, so nothing was cloned"
    fi
    paused=1
  fi
  wto_copy_volume "$srcvol" "$dst" "$img" always && rc=0 || rc=$?
  if [ "$rc" != 0 ] && [ "${WTO_DB_CLONE_FULL_COPY:-0}" = "1" ]; then
    wto_log "db clone: no copy-on-write on this Docker disk; making a full copy (the primary stays paused until it is done)"
    wto_copy_volume "$srcvol" "$dst" "$img" never && rc=0 || rc=$?
  fi
  trap - EXIT INT TERM
  if [ "$paused" = 1 ] && ! docker unpause "$src" >/dev/null 2>&1; then
    wto_unlock_entry "$lock"
    wto_die "db clone: could not unpause $src; the primary's database is frozen. Run: docker unpause $src"
  fi
  wto_unlock_entry "$lock"
  if [ "$rc" != 0 ]; then
    wto_die "db clone: could not clone $srcvol into $dst.
  Copy-on-write needs a Docker disk with reflink support (OrbStack's btrfs has it, Docker Desktop's ext4 does not).
  WTO_DB_CLONE_FULL_COPY=1 makes a full copy instead (full disk use, primary paused while copying),
  or use --db-mode primary-ddev to share the primary's database."
  fi
  wto_log "db clone: $dst is a copy-on-write clone of $srcvol (the primary's database)"
}

# wto_container_paused <container> - true when docker pause froze it.
wto_container_paused() {
  [ "$(docker container inspect -f '{{.State.Paused}}' "$1" 2>/dev/null)" = "true" ]
}

# wto_unpause_stale <root> <container> - a clone killed mid-copy (SIGKILL, so
# no trap ran) leaves the primary paused, and every worktree then waits on a
# mysqld that never answers. When no clone holds the lock, unpause it.
wto_unpause_stale() {
  local root="$1" c="$2" lock
  wto_container_paused "$c" || return 0
  lock="$(wto_clone_lock_path "$root")" || return 0
  # A live clone holds the lock and unpauses it itself; wait for it.
  wto_lock_entry "$lock" "${WTO_LOCK_WAIT:-120}" || wto_die "$c is paused by a db clone that is still running; retry"
  if wto_container_paused "$c"; then
    wto_log "unpausing $c, left paused by an interrupted db clone"
    docker unpause "$c" >/dev/null 2>&1 || { wto_unlock_entry "$lock"; wto_die "could not unpause $c. Run: docker unpause $c"; }
  fi
  wto_unlock_entry "$lock"
}

# wto_drop_worktree_db <root> - remove this worktree's db container and volume,
# so the next wto_clone_db starts from a fresh clone. DDEV recreates the
# container on start.
wto_drop_worktree_db() {
  local root="$1" wc vol
  wc="$(wto_worktree_db_container "$root")"
  vol="$(wto_worktree_db_volume "$root")"
  docker rm -f "$wc" >/dev/null 2>&1 || true
  docker volume rm "$vol" >/dev/null 2>&1 || true
  if docker volume inspect "$vol" >/dev/null 2>&1; then
    wto_die "db clone: could not remove $vol; is another container using it? (docker ps -a --filter volume=$vol)"
  fi
  wto_log "db clone: removed $wc and $vol for a fresh clone"
}

# wto_clone_domains_sql <root> - the SQL the post-start hook runs in the clone
# to add this worktree's sales channel domains. .ddev is mounted at
# /mnt/ddev_config in DDEV's db container.
wto_clone_domains_sql() { printf '%s/.ddev/wto-worktree-domains.sql' "$1"; }

# ---- the seed: WTO_DB_CLONE_SCHEMA_ONLY ---------------------------------------
#
# With WTO_DB_CLONE_SCHEMA_ONLY set, a worktree's db is not copied from the
# primary's live volume. The repo keeps one seed instead: a volume
# (<primary-project>-wto-db-seed) loaded from a mysqldump of the primary's
# database, in which the listed tables have their structure but no rows. The
# dump runs in one transaction (--single-transaction), so the primary is never
# paused. The seed is loaded by a throwaway container from the primary's own
# db image and shut down cleanly, so a copy of it needs no crash recovery.
# Every worktree's volume is then a plain `cp -a` of it (copy-on-write when the
# disk has reflink), which needs no WTO_DB_CLONE_FULL_COPY: nothing is paused.
#
# The seed records when it was built, the list and the image in
# <git-common-dir>/wto-db-seed. It is rebuilt before the next clone when it is
# older than WTO_DB_SEED_MAX_AGE, or the list, image or database changed.
# `hub-db reseed` rebuilds it at once. One build or copy at a time per repo
# (<git-common-dir>/wto-db-seed.lock); a waiter waits WTO_DB_SEED_LOCK_WAIT
# seconds, since a build can take many minutes.

# The label naming the repo a seed belongs to, read by prune.sh.
WTO_SEED_LABEL="com.wexo.wto.db-seed-root"

# wto_seed_enabled - true when WTO_DB_CLONE_SCHEMA_ONLY names any table.
wto_seed_enabled() { [ -n "$(printf '%s' "${WTO_DB_CLONE_SCHEMA_ONLY:-}" | tr -d '[:space:]')" ]; }

# wto_seed_list - the list normalised: one space between names, sorted, no
# duplicates, wildcards unexpanded. What the seed records and compares.
wto_seed_list() {
  # shellcheck disable=SC2086
  ( set -f; printf '%s\n' ${WTO_DB_CLONE_SCHEMA_ONLY:-} ) | LC_ALL=C sort -u | paste -sd' ' -
}

# wto_seed_volume <root> - the repo's seed volume.
wto_seed_volume() {
  local p
  p="$(wto_primary_root "$1" 2>/dev/null || true)"
  printf '%s-wto-db-seed' "$(wto_base_name "${p:-$1}")"
}

# wto_seed_meta_path <root> - the seed's record; its lock is <path>.lock.
wto_seed_meta_path() {
  local c
  c="$(git -C "$1" rev-parse --git-common-dir 2>/dev/null)" || return 1
  case "$c" in /*) ;; *) c="$(cd "$1" && cd "$c" && pwd -P)" ;; esac
  printf '%s/wto-db-seed' "$c"
}

# wto_seed_meta <path> <key> - one value of the record.
wto_seed_meta() { sed -n "s/^$2=//p" "$1" 2>/dev/null | head -n 1; }

# wto_duration_seconds <spec> - "30m", "24h", "7d", "2w", "90s" in seconds; a
# bare number is hours; 0 is 0 (never expires). Fails on anything else.
wto_duration_seconds() {
  local n u
  [[ "$1" =~ ^([0-9]+)([smhdw]?)$ ]] || return 1
  n="${BASH_REMATCH[1]}"; u="${BASH_REMATCH[2]}"
  case "$u" in
    s) printf '%s' "$n" ;;
    m) printf '%s' $((n * 60)) ;;
    ""|h) printf '%s' $((n * 3600)) ;;
    d) printf '%s' $((n * 86400)) ;;
    w) printf '%s' $((n * 604800)) ;;
  esac
}

# wto_age_text <seconds> - "3d 4h", "5h 12m", "7m", "under a minute".
wto_age_text() {
  local s="$1"
  if [ "$s" -ge 86400 ]; then printf '%sd %sh' $((s / 86400)) $((s % 86400 / 3600))
  elif [ "$s" -ge 3600 ]; then printf '%sh %sm' $((s / 3600)) $((s % 3600 / 60))
  elif [ "$s" -ge 60 ]; then printf '%sm' $((s / 60))
  else printf 'under a minute'; fi
}

# wto_seed_match_tables <pattern>... - reads "name<TAB>type" lines (from
# information_schema.TABLES) and prints the base tables any pattern matches.
# `*` is the wildcard. A pattern starting with `!` removes what it matches,
# whatever order the patterns come in: "sales_* !sales_sequence_*" trims every
# sales_ table but the order number sequences. Views never match: they hold no
# rows, and a view must stay in the main pass, after the tables it reads.
wto_seed_match_tables() {
  local name type p hit
  while IFS=$'\t' read -r name type; do
    [ -n "$name" ] && [ "$type" = "BASE TABLE" ] || continue
    hit=0
    for p in "$@"; do
      case "$p" in
        "!"*)
          # shellcheck disable=SC2254
          case "$name" in ${p#!}) hit=0; break ;; esac ;;
        *)
          # shellcheck disable=SC2254
          case "$name" in $p) hit=1 ;; esac ;;
      esac
    done
    [ "$hit" = 1 ] && printf '%s\n' "$name"
  done
  return 0
}

# The dump, run inside the primary's db container: mariadb-dump where the
# image has it (MariaDB 11 deprecates the mysqldump name), else mysqldump.
# MySQL's mysqldump would write SET @@GLOBAL.GTID_PURGED into the dump, which
# the seed's fresh server refuses; MariaDB's does not know the option.
# shellcheck disable=SC2016
WTO_SEED_DUMP_SH='d="$(command -v mariadb-dump || command -v mysqldump)" || { echo "no mariadb-dump or mysqldump in this image" >&2; exit 127; }
g=""; "$d" --help 2>/dev/null | grep -q -- --set-gtid-purged && g="--set-gtid-purged=OFF"
exec "$d" -uroot -proot --single-transaction --no-tablespaces $g "$@"'

# wto_seed_dump <container> <dump args...> - the dump on stdout.
wto_seed_dump() { local c="$1"; shift; docker exec "$c" sh -c "$WTO_SEED_DUMP_SH" sh "$@"; }

# wto_seed_fresh <root> <image> - true when the seed can be used as it is.
# Otherwise WTO_SEED_REASON says why it has to be built.
wto_seed_fresh() {
  local root="$1" img="$2" meta vol built max age old
  meta="$(wto_seed_meta_path "$root")" || { WTO_SEED_REASON="no git dir"; return 1; }
  vol="$(wto_seed_volume "$root")"
  if [ ! -f "$meta" ]; then WTO_SEED_REASON="there is no seed yet"; return 1; fi
  if ! docker volume inspect "$vol" >/dev/null 2>&1; then WTO_SEED_REASON="the seed volume $vol is gone"; return 1; fi
  old="$(wto_seed_meta "$meta" list)"
  if [ "$old" != "$(wto_seed_list)" ]; then
    WTO_SEED_REASON="WTO_DB_CLONE_SCHEMA_ONLY changed (was: $old)"; return 1
  fi
  old="$(wto_seed_meta "$meta" image)"
  if [ "$old" != "$img" ]; then WTO_SEED_REASON="the primary's db image changed ($old -> $img)"; return 1; fi
  old="$(wto_seed_meta "$meta" db)"
  if [ "$old" != "$(wto_db_name "$root")" ]; then WTO_SEED_REASON="the database name changed ($old -> $(wto_db_name "$root"))"; return 1; fi
  built="$(wto_seed_meta "$meta" built)"
  [[ "$built" =~ ^[0-9]+$ ]] || { WTO_SEED_REASON="its record has no build time"; return 1; }
  max="$(wto_duration_seconds "${WTO_DB_SEED_MAX_AGE:-7d}")" \
    || wto_die "WTO_DB_SEED_MAX_AGE must be like 24h, 3d, 2w or 0 (got: $WTO_DB_SEED_MAX_AGE)"
  age=$(( $(date +%s) - built ))
  WTO_SEED_AGE="$age"
  if [ "$max" -gt 0 ] && [ "$age" -gt "$max" ]; then
    WTO_SEED_REASON="it is $(wto_age_text "$age") old, older than WTO_DB_SEED_MAX_AGE=${WTO_DB_SEED_MAX_AGE:-7d}"; return 1
  fi
  return 0
}

# wto_seed_builder <root> - the throwaway container that loads the seed.
wto_seed_builder() { printf '%s-build' "$(wto_seed_volume "$1")"; }

# wto_seed_build <root> <src-container> <image> <reason> - (re)build the seed
# from the running primary. The caller holds the seed lock. Dies on failure,
# leaving no record, so the next clone builds again.
wto_seed_build() {
  local root="$1" src="$2" img="$3" reason="$4" vol meta db builder tables trimmed n t0 cs user cfg t code
  local -a run ign
  vol="$(wto_seed_volume "$root")"
  meta="$(wto_seed_meta_path "$root")" || wto_die "db seed: no git dir for $root"
  db="$(wto_db_name "$root")"
  builder="$(wto_seed_builder "$root")"
  t0="$(date +%s)"
  wto_log "db seed: building $vol from $src, because $reason"
  rm -f "$meta"

  tables="$(printf "SELECT TABLE_NAME, TABLE_TYPE FROM information_schema.TABLES WHERE TABLE_SCHEMA = '%s' ORDER BY TABLE_NAME;\n" "$db" \
    | wto_primary_mysql "$src" "$db" -B 2>/dev/null)" || wto_die "db seed: could not list the tables of $db in $src"
  [ -n "$tables" ] || wto_die "db seed: $db in $src has no tables; nothing to seed from"
  # shellcheck disable=SC2086
  trimmed="$(set -f; printf '%s\n' "$tables" | wto_seed_match_tables ${WTO_DB_CLONE_SCHEMA_ONLY:-})"
  n="$(printf '%s' "$trimmed" | grep -c . || true)"
  if [ "$n" = 0 ]; then
    wto_log "db seed: no table of $db matches WTO_DB_CLONE_SCHEMA_ONLY=\"$(wto_seed_list)\"; every table keeps its rows"
  else
    wto_log "db seed: $n tables get their structure only, no rows: $(printf '%s\n' "$trimmed" | paste -sd' ' -)"
  fi
  cs="$(printf "SELECT CONCAT(DEFAULT_CHARACTER_SET_NAME, ' COLLATE ', DEFAULT_COLLATION_NAME) FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = '%s';\n" "$db" \
    | wto_primary_mysql "$src" "$db" -B 2>/dev/null)"
  [ -n "$cs" ] || cs="utf8mb4 COLLATE utf8mb4_unicode_ci"

  # A fresh volume: one the last build left behind may be half loaded.
  docker rm -f "$builder" >/dev/null 2>&1 || true
  if docker volume inspect "$vol" >/dev/null 2>&1; then
    docker volume rm "$vol" >/dev/null 2>&1 \
      || wto_die "db seed: could not remove the old seed $vol; is a container using it? (docker ps -a --filter volume=$vol)"
  fi
  docker volume create --label "$WTO_SEED_LABEL=$(wto_primary_root "$root")" "$vol" >/dev/null \
    || wto_die "db seed: could not create volume $vol"

  # The primary's image, user and .ddev config (its mysql/*.cnf), so the seed
  # server initialises its datadir the way the worktree's db will read it.
  user="$(docker container inspect -f '{{.Config.User}}' "$src" 2>/dev/null || true)"
  cfg="$(docker container inspect -f '{{range .Mounts}}{{if eq .Destination "/mnt/ddev_config"}}{{.Source}}{{end}}{{end}}' "$src" 2>/dev/null || true)"
  run=(run -d --name "$builder" -v "$vol:/var/lib/mysql")
  [ -n "$user" ] && run+=(--user "$user")
  [ -n "$cfg" ] && run+=(-v "$cfg:/mnt/ddev_config:ro")
  docker "${run[@]}" "$img" >/dev/null || wto_die "db seed: could not start a $img container on $vol"
  wto_wait_mysql "$builder" "${WTO_DB_SEED_START_WAIT:-300}" \
    || wto_die "db seed: the seed's database server in $builder did not start (docker logs $builder)"
  printf 'DROP DATABASE IF EXISTS `%s`; CREATE DATABASE `%s` CHARACTER SET %s;\n' "$db" "$db" "$cs" \
    | docker exec -i "$builder" mysql -uroot -proot >/dev/null \
    || wto_die "db seed: could not create $db in $builder"

  # The schema-only tables first: a view in the main pass may read them, and
  # CREATE VIEW needs its tables. Both dumps turn foreign key checks off.
  if [ "$n" != 0 ]; then
    # shellcheck disable=SC2086
    wto_seed_dump "$src" --no-data --triggers "$db" $trimmed | docker exec -i "$builder" mysql -uroot -proot "$db" \
      || wto_die "db seed: the structure-only dump of $src into $builder failed"
  fi
  ign=()
  for t in $trimmed; do ign+=("--ignore-table=$db.$t"); done
  wto_seed_dump "$src" --routines --triggers --events ${ign[@]+"${ign[@]}"} "$db" \
    | docker exec -i "$builder" mysql -uroot -proot "$db" \
    || wto_die "db seed: the dump of $src into $builder failed"

  # A clean shutdown: InnoDB writes everything back, so a copy of the volume
  # starts without crash recovery. mysqld is the container's main process, so
  # the container stops under the exec and docker exec reports 137 even when
  # the shutdown was clean: its status says nothing. The container's own exit
  # code does.
  docker exec "$builder" mysqladmin -uroot -proot shutdown >/dev/null 2>&1 || true
  for _ in $(seq 1 "${WTO_DB_SEED_START_WAIT:-300}"); do
    wto_container_running "$builder" || break
    sleep 1
  done
  wto_container_running "$builder" && wto_die "db seed: $builder did not stop after shutdown"
  code="$(docker container inspect -f '{{.State.ExitCode}}' "$builder" 2>/dev/null || true)"
  [ "$code" = 0 ] || wto_die "db seed: $builder did not shut down cleanly (exit ${code:-unknown}; docker logs $builder)"
  docker rm -f "$builder" >/dev/null 2>&1 || true

  printf 'built=%s\nlist=%s\nimage=%s\ndb=%s\nsource=%s\nvolume=%s\ntables=%s\n' \
    "$(date +%s)" "$(wto_seed_list)" "$img" "$db" "$src" "$vol" "$(printf '%s\n' "$trimmed" | paste -sd' ' -)" > "$meta"
  wto_log "db seed: built $vol in $(wto_age_text $(( $(date +%s) - t0 )))"
}

# wto_seed_run <root> <src-container> <image> <force-reason> [<dst-volume>] -
# under the seed lock: build the seed when it is stale (or always, with a
# force reason), then copy it into <dst-volume> when one is given. The primary
# is never paused. Dies on failure.
wto_seed_run() {
  local root="$1" src="$2" img="$3" force="$4" dst="${5:-}" lock vol wait how
  vol="$(wto_seed_volume "$root")"
  lock="$(wto_seed_meta_path "$root")" || wto_die "db seed: no git dir for $root"
  wait="${WTO_DB_SEED_LOCK_WAIT:-1800}"
  if ! wto_lock_entry "$lock" 0; then
    wto_log "db seed: another checkout is building or copying the seed of this repo; waiting up to ${wait}s for it"
    wto_lock_entry "$lock" "$wait" \
      || wto_die "db seed: the seed of this repo was still locked after ${wait}s ($lock.lock); retry, or raise WTO_DB_SEED_LOCK_WAIT"
  fi
  # Whatever ends this run, the lock goes and no seed server is left running.
  trap 'docker rm -f "'"$(wto_seed_builder "$root")"'" >/dev/null 2>&1; wto_unlock_entry "'"$lock"'"' EXIT INT TERM
  # Another apply of this worktree may have filled it while this one waited.
  if [ -n "$dst" ] && [ "$(wto_volume_state "$dst" "$img")" = "data" ]; then
    trap - EXIT INT TERM; wto_unlock_entry "$lock"; return 0
  fi
  if [ -n "$force" ]; then
    wto_seed_build "$root" "$src" "$img" "$force"
  elif wto_seed_fresh "$root" "$img"; then
    wto_log "db seed: reusing $vol, built $(wto_age_text "$WTO_SEED_AGE") ago (WTO_DB_SEED_MAX_AGE=${WTO_DB_SEED_MAX_AGE:-7d}; hub-db reseed rebuilds it)"
  else
    wto_seed_build "$root" "$src" "$img" "$WTO_SEED_REASON"
  fi
  if [ -n "$dst" ]; then
    docker volume create "$dst" >/dev/null || wto_die "db seed: could not create volume $dst"
    if wto_copy_volume "$vol" "$dst" "$img" always; then
      how="a copy-on-write copy"
    elif wto_copy_volume "$vol" "$dst" "$img" never; then
      how="a full copy (this Docker disk has no copy-on-write)"
    else
      wto_die "db seed: could not copy $vol into $dst"
    fi
    wto_log "db seed: $dst is $how of the seed $vol; the primary was not paused"
  fi
  trap - EXIT INT TERM
  wto_unlock_entry "$lock"
}
