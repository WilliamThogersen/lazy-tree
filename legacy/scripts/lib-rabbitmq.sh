# shellcheck shell=bash
# lib-rabbitmq.sh - shared rabbitmq for linked worktrees. Sourced by lib.sh.
#
# A worktree on the primary's database (primary-ddev) or on a clone of it
# (clone) would otherwise start its own rabbitmq just to queue messages. It
# uses the primary's ddev-<primary>-rabbitmq instead, on a vhost of its own
# (wto_<slug>), so a consumer in one checkout never eats another's messages.
#
# Every MESSENGER_*DSN key with an amqp:// value in the env file is rewritten:
# the host becomes the primary's container, the first path segment the vhost.
# The value it had before is saved in wto-worktree-rabbitmq in the git common
# dir (root, vhost, env file, key, value) and written back by
# wto_rabbit_restore when the worktree leaves the mode.

# wto_rabbit_registry <root> - the saved originals, one line per key.
wto_rabbit_registry() {
  local c
  c="$(git -C "$1" rev-parse --git-common-dir 2>/dev/null)" || return 1
  case "$c" in /*) ;; *) c="$(cd "$1" && cd "$c" && pwd -P)" ;; esac
  printf '%s/wto-worktree-rabbitmq' "$c"
}

# wto_rabbit_vhost <root> - the vhost of a linked worktree: wto_<slug>.
wto_rabbit_vhost() {
  printf 'wto_%s' "$(wto_worktree_slug "$1" | tr '-' '_')"
}

# wto_amqp_keys <env-file> - the MESSENGER_*DSN keys whose value is amqp(s)://.
wto_amqp_keys() {
  [ -f "$1" ] || return 0
  sed -nE 's/^(MESSENGER_[A-Z0-9_]*DSN)=["'\'']?amqps?:\/\/.*/\1/p' "$1"
}

# wto_amqp_rewrite <dsn> <host> <vhost> - the DSN with its host (port kept,
# 5672 when none) and vhost replaced. Credentials, any path after the vhost
# (Symfony's exchange name) and the query string are kept.
wto_amqp_rewrite() {
  local dsn="$1" host="$2" vhost="$3" scheme rest auth hp path query port
  scheme="${dsn%%://*}"; rest="${dsn#*://}"
  query=""; case "$rest" in *\?*) query="?${rest#*\?}"; rest="${rest%%\?*}" ;; esac
  auth=""; case "$rest" in *@*) auth="${rest%@*}@"; rest="${rest##*@}" ;; esac
  hp="${rest%%/*}"; path=""
  case "$rest" in */*) path="${rest#*/}" ;; esac
  port="5672"; case "$hp" in *:*) port="${hp##*:}" ;; esac
  # Drop the old vhost, keep what follows it.
  case "$path" in */*) path="/${path#*/}" ;; *) path="" ;; esac
  printf '%s://%s%s:%s/%s%s%s' "$scheme" "$auth" "$host" "$port" "$vhost" "$path" "$query"
}

# wto_amqp_user <dsn> - the user name in a DSN, "guest" when it has none.
wto_amqp_user() {
  local rest="${1#*://}"
  case "$rest" in *@*) rest="${rest%@*}"; printf '%s' "${rest%%:*}" ;; *) printf guest ;; esac
}

# wto_rabbit_ready <container> [seconds] - wait until the broker app runs.
# docker start returns about 20 seconds before rabbitmqctl works.
wto_rabbit_ready() {
  local c="$1" n="${2:-60}"
  for _ in $(seq 1 "$n"); do
    docker exec "$c" rabbitmq-diagnostics -q check_running >/dev/null 2>&1 && return 0
    sleep 1
  done
  return 1
}

# wto_rabbit_ensure_vhost <container> <vhost> <user> - create the vhost and
# give the user full rights on it. Both rabbitmqctl calls are idempotent.
wto_rabbit_ensure_vhost() {
  docker exec "$1" sh -c "rabbitmqctl -q add_vhost '$2' >/dev/null && rabbitmqctl -q set_permissions -p '$2' '$3' '.*' '.*' '.*' >/dev/null"
}

# wto_rabbit_drop_vhost <container> <vhost> - delete it; a missing one is fine.
wto_rabbit_drop_vhost() {
  docker exec "$1" rabbitmqctl -q delete_vhost "$2" >/dev/null 2>&1 || true
}

# wto_rabbit_saved <root> <path> - the saved lines of one checkout.
wto_rabbit_saved() {
  local f
  f="$(wto_rabbit_registry "$1")" || return 0
  [ -f "$f" ] || return 0
  awk -F'\t' -v p="$2" '$1 == p' "$f"
}

# wto_rabbit_forget <root> <path> - drop every saved line of <path>.
wto_rabbit_forget() {
  local f tmp
  f="$(wto_rabbit_registry "$1")" || return 0
  [ -f "$f" ] || return 0
  tmp="$(mktemp)"
  awk -F'\t' -v p="$2" '$1 != p' "$f" > "$tmp" || true
  cat "$tmp" > "$f"; rm -f "$tmp"
}

# wto_rabbit_stale <root> - checkouts with saved lines that no longer exist.
wto_rabbit_stale() {
  local f p
  f="$(wto_rabbit_registry "$1")" || return 0
  [ -f "$f" ] || return 0
  cut -f1 "$f" | sort -u | while IFS= read -r p; do
    [ -n "$p" ] && [ ! -d "$p" ] && printf '%s\n' "$p"
  done
  return 0
}

# wto_rabbit_vhost_live <root> <vhost> - true when a checkout that exists
# still uses <vhost>. Git reuses worktree ids, so a new worktree at another
# path can carry the vhost a removed one left behind.
wto_rabbit_vhost_live() {
  local p
  git -C "$1" worktree list --porcelain 2>/dev/null | sed -n 's/^worktree //p' | tail -n +2 \
    | while IFS= read -r p; do
        [ -d "$p" ] && [ "$(wto_rabbit_vhost "$p")" = "$2" ] && exit 0
      done
}

# wto_rabbit_share <root> <env-file> - point this worktree's amqp DSNs at the
# primary's rabbitmq on its own vhost. Returns 1 (with the reason logged when
# it is more than "this repo does not use amqp") to keep the worktree's own
# rabbitmq. WTO_SHARE_RABBITMQ: auto (when an amqp DSN is set), 1, 0.
wto_rabbit_share() {
  local root="$1" env_file="$2" rc vhost keys k raw val user reg p sv
  case "${WTO_SHARE_RABBITMQ:-auto}" in 0|off|no) return 1 ;; esac
  keys="$(wto_amqp_keys "$env_file")"
  if [ -z "$keys" ]; then
    [ "${WTO_SHARE_RABBITMQ:-auto}" = "1" ] && wto_log "rabbitmq: no amqp:// MESSENGER_*DSN in $(basename "$env_file"); keeping this worktree's own rabbitmq"
    return 1
  fi
  rc="$(wto_primary_container "$root" rabbitmq)"
  if ! docker container inspect "$rc" >/dev/null 2>&1; then
    wto_log "rabbitmq: the primary's container $rc does not exist (run ddev start in the primary first); keeping this worktree's own rabbitmq"
    return 1
  fi
  if ! wto_container_running "$rc"; then
    wto_log "starting the primary's rabbitmq container $rc"
    docker start "$rc" >/dev/null 2>&1 || { wto_log "rabbitmq: could not start $rc; keeping this worktree's own rabbitmq"; return 1; }
  fi
  wto_rabbit_ready "$rc" || { wto_log "rabbitmq: $rc did not come up; keeping this worktree's own rabbitmq"; return 1; }

  reg="$(wto_rabbit_registry "$root")" || return 1
  # A removed worktree has left its vhost behind; drop both.
  wto_rabbit_stale "$root" | while IFS= read -r p; do
    sv="$(wto_rabbit_saved "$root" "$p" | cut -f2 | head -n 1)"
    [ -n "$sv" ] && ! wto_rabbit_vhost_live "$root" "$sv" && wto_rabbit_drop_vhost "$rc" "$sv"
    wto_rabbit_forget "$root" "$p"
  done

  vhost="$(wto_rabbit_vhost "$root")"
  user=""
  for k in $keys; do
    raw="$(wto_env_raw "$env_file" "$k")"
    val="$(wto_env_value "$env_file" "$k")"
    [ -n "$user" ] || user="$(wto_amqp_user "$val")"
    # Only the first run saves the original; later runs see our own value.
    if ! wto_rabbit_saved "$root" "$root" | awk -F'\t' -v k="$k" '$4 == k { f = 1 } END { exit !f }'; then
      printf '%s\t%s\t%s\t%s\t%s\n' "$root" "$vhost" "${env_file#"$root"/}" "$k" "$raw" >> "$reg"
    fi
    wto_set_env "$env_file" "$k=$(wto_amqp_rewrite "$val" "$rc" "$vhost")"
  done
  if ! wto_rabbit_ensure_vhost "$rc" "$vhost" "$user"; then
    wto_log "rabbitmq: could not create vhost $vhost on $rc; keeping this worktree's own rabbitmq"
    wto_rabbit_restore "$root" quiet
    return 1
  fi
  wto_log "rabbitmq: using the primary's ${rc}, vhost ${vhost}"
}

# wto_rabbit_restore <root> [quiet] - put the saved DSNs back and forget them.
# The vhost stays: the worktree may come back, and prune.sh drops it once the
# worktree is gone. Silent when nothing was saved.
wto_rabbit_restore() {
  local root="$1" saved file key raw
  saved="$(wto_rabbit_saved "$root" "$root")"
  [ -n "$saved" ] || return 0
  while IFS=$'\t' read -r _ _ file key raw; do
    [ -f "$root/$file" ] || continue
    wto_set_env "$root/$file" "$key=$raw"
  done <<EOF
$saved
EOF
  wto_rabbit_forget "$root" "$root"
  [ "${2:-}" = "quiet" ] || wto_log "rabbitmq: this worktree uses its own rabbitmq again"
}
