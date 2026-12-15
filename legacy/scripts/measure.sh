#!/usr/bin/env bash
set -uo pipefail

WTO_HOME="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)"
. "$WTO_HOME/lib.sh"

usage() {
  cat <<'EOF'
measure.sh [report] [dir]   store entries, each checkout's deps, Docker volumes per project
measure.sh used [path]      KiB in use on the filesystem holding <path>
measure.sh reflink [path]   yes/no/unknown: can <path>'s filesystem clone a file (unknown: not writable)

du counts every APFS clone or btrfs/XFS reflink in full, so report sizes are
"apparent". Real usage is the change in `used` around an operation:

  before=$(measure.sh used "$WTO_STORE_ROOT"); apply.sh <worktree>
  echo $(( $(measure.sh used "$WTO_STORE_ROOT") - before ))   # KiB really added

Run it while nothing else writes to that volume.
EOF
}

mm_kib() { du -sk "$1" 2>/dev/null | awk '{print $1}'; }

mm_human() {
  awk -v k="${1:-0}" 'BEGIN {
    if (k >= 1048576) printf "%.2f GiB", k / 1048576
    else if (k >= 1024) printf "%.1f MiB", k / 1024
    else printf "%d KiB", k
  }'
}

mm_existing() {
  local p="$1"
  while [ ! -d "$p" ] && [ "$p" != / ]; do p="$(dirname "$p")"; done
  printf '%s' "$p"
}

mm_fs_type() {
  set -- "$(mm_existing "$1")"
  case "$(uname -s)" in
    Darwin) diskutil info "$(df -P "$1" | awk 'NR==2 {print $1}')" 2>/dev/null | awk -F': *' '/Type \(Bundle\)/ {print $2; exit}' ;;
    *) df -PT "$1" 2>/dev/null | awk 'NR==2 {print $2}' ;;
  esac
}

mm_used() { df -Pk "$(mm_existing "$1")" | awk 'NR==2 {print $3}'; }

mm_can_reflink() {
  local d rc=1
  d="$(mktemp -d "$(mm_existing "$1")/.wto-reflink-probe.XXXXXX" 2>/dev/null)" || return 2
  printf 'probe' > "$d/a"
  if [ "$(uname -s)" = "Darwin" ]; then
    cp -c "$d/a" "$d/b" 2>/dev/null && rc=0
  else
    cp --reflink=always "$d/a" "$d/b" 2>/dev/null && rc=0
  fi
  rm -rf "$d"
  return "$rc"
}

mm_reflink_word() {
  mm_can_reflink "$1"
  case $? in 0) echo yes ;; 1) echo no ;; *) echo unknown ;; esac
}

MM_VOLUME_TABLE=""
mm_load_volumes() {
  command -v docker >/dev/null 2>&1 || return 0
  MM_VOLUME_TABLE="$(wto_volume_sizes)"
}

mm_volumes() {
  local name size
  while IFS=$'\t' read -r name size; do
    [ -n "$name" ] || continue
    [ "$(wto_volume_project "$name")" = "$1" ] && printf '%s\t%s\n' "$name" "$size"
  done <<< "$MM_VOLUME_TABLE"
}

mm_report() {
  local root="$1" primary entry dir store_dir c total_apparent=0 kib name p
  primary="$(wto_primary_root "$root")" || wto_die "$root is not in a git repository"
  wto_load_config "$primary" || wto_die "$primary has not opted in (.ddev/worktree-optimizer.env)"

  local base fs reflink
  base="$(wto_base_name "$primary")"
  fs="$(mm_fs_type "$WTO_STORE_ROOT")"
  reflink="$(mm_reflink_word "$WTO_STORE_ROOT")"

  printf 'project            %s\n' "$base"
  printf 'store root         %s\n' "$WTO_STORE_ROOT"
  printf 'filesystem         %s\n' "${fs:-unknown}"
  printf 'clones share disk  %s  (probe: %s)\n' "$reflink" \
    "$([ "$(uname -s)" = Darwin ] && echo 'cp -c' || echo 'cp --reflink=always')"
  printf 'volume in use      %s  (%s)\n' "$(mm_human "$(mm_used "$WTO_STORE_ROOT")")" 'df -Pk'
  printf '\nStore and checkout sizes are du, which counts every clone in full ("apparent"); real use is the df delta, see `measure.sh --help`.\n'

  printf '\nstore entries (seeds, never mounted)\n'
  if [ -d "$WTO_STORE_ROOT/$base" ]; then
    for store_dir in "$WTO_STORE_ROOT/$base"/*; do
      [ -d "$store_dir" ] || continue
      kib="$(mm_kib "$store_dir")"
      printf '  %-12s %s\n' "$(mm_human "$kib")" "${store_dir#"$WTO_STORE_ROOT/"}"
      total_apparent=$((total_apparent + kib))
    done
  else
    printf '  (none)\n'
  fi

  printf '\ncheckouts (apparent size of each deps dir)\n'
  while IFS= read -r c; do
    [ -n "$c" ] || continue
    for entry in $WTO_DEPS; do
      dir="${entry%%:*}"
      if [ -L "$c/$dir" ]; then
        printf '  %-12s %s/%s -> symlink\n' "-" "$c" "$dir"
      elif [ -d "$c/$dir" ]; then
        kib="$(mm_kib "$c/$dir")"
        printf '  %-12s %s/%s\n' "$(mm_human "$kib")" "$c" "$dir"
        total_apparent=$((total_apparent + kib))
      fi
    done
  done < <(wto_all_checkouts "$primary")
  printf '  %-12s total apparent (store + checkouts)\n' "$(mm_human "$total_apparent")"

  printf '\nDocker volumes per project (docker system df, not du)\n'
  mm_load_volumes
  while IFS= read -r c; do
    [ -n "$c" ] || continue
    p="$(wto_project_name "$c")"
    printf '  %s\n' "$p"
    mm_volumes "$p" | while IFS=$'\t' read -r name size; do
      printf '    %-10s %s\n' "$size" "$name"
    done
  done < <(wto_all_checkouts "$primary")
}

cmd="${1:-report}"
case "$cmd" in
  report) [ -d "${2:-.}" ] || wto_die "no such directory: ${2:-.}"; mm_report "$(cd "${2:-.}" && pwd -P)" ;;
  used) mm_used "${2:-$HOME}" ;;
  reflink)
    answer="$(mm_reflink_word "${2:-$HOME}")"
    echo "$answer"
    [ "$answer" != unknown ] || { echo "measure.sh: cannot create a probe directory under ${2:-$HOME}" >&2; exit 2; } ;;
  -h|--help|help) usage ;;
  *) [ -d "$cmd" ] || { usage >&2; exit 2; }; mm_report "$(cd "$cmd" && pwd -P)" ;;
esac
