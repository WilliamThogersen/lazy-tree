# shellcheck shell=bash
# lib-magento.sh - what a Magento 2 worktree (`type: magento2`) needs to serve
# its own code, and the fixed host ports any worktree must give up. Sourced by
# lib.sh.
#
# In clone mode a Magento worktree runs on its own copy of the primary's
# database, which still names the primary everywhere: its base URLs and cookie
# domain (core_config_data, every scope) and its search engine host and index
# prefix. apply.sh writes the worktree's values into .ddev/wto-worktree-domains.sql,
# which a post-start hook in the db service applies to the worktree's own
# database, never the primary's. With the primary on the same database
# (primary-ddev) none of that can be rewritten: the rows are shared.

# Which rows are rewritten: every core_config_data value whose first URL names
# one of the primary's hosts, not only the web/*/base_*url paths. Modules keep
# absolute URLs of their own (a redirect URL, a callback), and one left on the
# primary's host sends the worktree's visitors to the primary. Placeholders
# such as {{unsecure_base_url}} hold no "://" and are left as they are.

# The core_config_data row the reindex hook leaves in a worktree's database
# once it has reindexed it. A fresh clone or seed copy (from the primary)
# lacks it, which is what makes the reindex run once per fresh database.
WTO_MAGENTO_REINDEX_FLAG="wto/worktree/reindexed"

# wto_sql_in_list <word>... - 'a', 'b', ... for an SQL IN (); the words are
# hostnames, paths and names this plugin checked, never free text.
wto_sql_in_list() {
  local w out=""
  for w in "$@"; do out="${out:+$out, }'$w'"; done
  printf '%s' "$out"
}

# wto_sql_url_host <column> - the lowercased host part of a URL column.
wto_sql_url_host() {
  printf "LOWER(SUBSTRING_INDEX(SUBSTRING_INDEX(SUBSTRING(%s, LOCATE('://', %s) + 3), '/', 1), ':', 1))" "$1" "$1"
}

# wto_sql_magento_urls <map-file> - the URL and cookie domain rewrite: each
# "<primary host> <worktree host>" line of <map-file>, in every row and scope
# whose value's first URL names that host, in one UPDATE, so no host is
# rewritten twice. Scheme, port, path and any text around the URL stay. Only
# the first URL of a value is rewritten.
wto_sql_magento_urls() {
  local map="$1" h wt cases="" hosts=() expr cookie
  while read -r h wt; do
    [ -n "$wt" ] || continue
    cases="$cases WHEN '$h' THEN '$wt'"
    hosts+=("$h")
  done < "$map"
  [ "${#hosts[@]}" -gt 0 ] || return 0
  expr="$(wto_sql_url_host value)"
  printf "UPDATE core_config_data SET value = CONCAT(SUBSTRING_INDEX(value, '://', 1), '://', CASE %s%s END, SUBSTRING(value, LOCATE('://', value) + 3 + CHAR_LENGTH(%s))) WHERE value LIKE '%%://%%' AND %s IN (%s);\n" \
    "$expr" "$cases" "$expr" "$expr" "$(wto_sql_in_list "${hosts[@]}")"
  # A cookie domain names a host, optionally with a leading dot. One that
  # names a parent domain (.ddev.site) or anything else is left alone.
  cookie="LOWER(TRIM(LEADING '.' FROM TRIM(value)))"
  printf "UPDATE core_config_data SET value = CONCAT(IF(LEFT(TRIM(value), 1) = '.', '.', ''), CASE %s%s END) WHERE path = 'web/cookie/cookie_domain' AND value IS NOT NULL AND TRIM(value) <> '' AND %s IN (%s);\n" \
    "$cookie" "$cases" "$cookie" "$(wto_sql_in_list "${hosts[@]}")"
}

# wto_sql_magento_search <engine> <host> <port> <prefix> - point the worktree's
# database at a search server: every scope's row of the three settings, and a
# default-scope row when there is none.
wto_sql_magento_search() {
  local engine="$1" key val
  for key in server_hostname server_port index_prefix; do
    case "$key" in server_hostname) val="$2" ;; server_port) val="$3" ;; *) val="$4" ;; esac
    printf "UPDATE core_config_data SET value = '%s' WHERE path = 'catalog/search/%s_%s';\n" "$val" "$engine" "$key"
    printf "INSERT INTO core_config_data (scope, scope_id, path, value) VALUES ('default', 0, 'catalog/search/%s_%s', '%s') ON DUPLICATE KEY UPDATE value = VALUES(value);\n" "$engine" "$key" "$val"
  done
}

# wto_sql_magento_search_read - the primary's search settings, "path<TAB>value".
wto_sql_magento_search_read() {
  printf "SELECT path, value FROM core_config_data WHERE scope = 'default' AND scope_id = 0 AND path LIKE 'catalog/search/%%';\n"
}

# wto_magento_setting <rows> <path> - one value of the rows above.
wto_magento_setting() { printf '%s\n' "$1" | awk -F'\t' -v p="$2" '$1 == p { print $2; exit }'; }

# wto_magento_prefix <primary-prefix> <slug> - this worktree's index prefix:
# <primary prefix>_wt-<slug>, lowercase [a-z0-9_-]. The "wt-" keeps it apart
# from the primary's own index names (<prefix>_<entity>_<store>_v<n>, entities
# never hold a hyphen), so a worktree called "product" or "search" can never
# claim, or have prune.sh delete, an index of the primary's.
wto_magento_prefix() {
  printf '%s_wt-%s' "${1:-magento2}" "$2" | tr '[:upper:]' '[:lower:]' | sed -E 's/[^a-z0-9_-]+/_/g'
}

# wto_magento_deploy_path <root> - the web post-start script that puts
# Magento's base files in place.
wto_magento_deploy_path() { printf '%s/.ddev/wto-magento-deploy.php' "$1"; }

# wto_write_magento_deploy <root> - write it. bin/magento, app/bootstrap.php,
# pub/index.php and the rest are gitignored: Magento's composer installer
# copies them from vendor/magento/magento2-base (its composer.json extra.map)
# when it installs that package. A worktree whose vendor/ came from the store
# never installed it, and `composer install` with vendor/ in place installs
# nothing, so nothing is deployed. This does the same copy: every mapped file
# that is missing, never one that exists, then the package's chmod list.
wto_write_magento_deploy() {
  cat > "$(wto_magento_deploy_path "$1")" <<'PHP'
<?php
// Generated by the ddev-worktree-optimizer plugin (apply.sh) - do not edit.
// Copies Magento's base files from vendor/magento/magento2-base into the
// project, as its composer installer does: only files that are missing.
$base = 'vendor/magento/magento2-base';
$json = is_file("$base/composer.json") ? json_decode((string) file_get_contents("$base/composer.json"), true) : null;
if (!is_array($json)) {
    fwrite(STDERR, "ddev-worktree: no $base/composer.json; Magento's base files were not deployed\n");
    exit(0);
}
$copied = 0;
$copy = function (string $from, string $to) use (&$copied): void {
    if (file_exists($to) || is_link($to)) {
        return;
    }
    if (!is_dir(dirname($to))) {
        mkdir(dirname($to), 0777, true);
    }
    if (copy($from, $to)) {
        chmod($to, fileperms($from) & 0777);
        $copied++;
    }
};
foreach ($json['extra']['map'] ?? [] as $entry) {
    [$source, $target] = $entry;
    $from = "$base/$source";
    if (is_file($from)) {
        $copy($from, $target);
    } elseif (is_dir($from)) {
        $files = new RecursiveIteratorIterator(new RecursiveDirectoryIterator($from, FilesystemIterator::SKIP_DOTS));
        foreach ($files as $file) {
            if ($file->isFile()) {
                $copy($file->getPathname(), $target . substr($file->getPathname(), strlen($from)));
            }
        }
    }
}
foreach ($json['extra']['chmod'] ?? [] as $mode) {
    if (isset($mode['path'], $mode['mask']) && is_file($mode['path'])) {
        chmod($mode['path'], octdec($mode['mask']));
    }
}
echo "ddev-worktree: deployed $copied Magento base file(s) from $base\n";
PHP
}

# wto_magento_reindex_path <root> - the script the web post-start hook runs.
wto_magento_reindex_path() { printf '%s/.ddev/wto-magento-reindex.sh' "$1"; }

# wto_write_magento_reindex <root> <prefix> <indexer ids> <db> - write it: once
# per fresh database, `bin/magento indexer:reindex <ids>`, then the flag row.
# A failed reindex (the primary's search down) leaves no flag, so the next
# start tries again; it never fails the start.
wto_write_magento_reindex() {
  local f
  f="$(wto_magento_reindex_path "$1")"
  cat > "$f" <<SH
#!/bin/sh
# Generated by the ddev-worktree-optimizer plugin (apply.sh) - do not edit.
# Reindexes this worktree's search index ($2_*) once per fresh database, in
# the primary's search container. Run by a post-start hook in the web service.
my() { mysql -hdb -udb -pdb -N -B "$4" "\$@" 2>/dev/null; }
flag="\$(my -e "SELECT value FROM core_config_data WHERE path = '$WTO_MAGENTO_REINDEX_FLAG' AND scope = 'default' AND scope_id = 0")"
[ "\$flag" = "$2" ] && exit 0
if [ ! -f bin/magento ]; then
  echo "ddev-worktree: no bin/magento yet, the search reindex runs on the next start" >&2
  exit 0
fi
echo "ddev-worktree: fresh database, reindexing $3 into the index prefix $2"
if bin/magento indexer:reindex $3; then
  my -e "INSERT INTO core_config_data (scope, scope_id, path, value) VALUES ('default', 0, '$WTO_MAGENTO_REINDEX_FLAG', '$2') ON DUPLICATE KEY UPDATE value = VALUES(value)"
else
  echo "ddev-worktree: the reindex failed (is the primary's search container running?); it runs again on the next start" >&2
fi
exit 0
SH
}

# ---- the search prefixes of worktrees, for prune.sh ---------------------------

# wto_search_registry <root> - "<worktree path><TAB><prefix><TAB><container>"
# per worktree whose database points at the primary's search. In the git
# common dir, like the other worktree records.
wto_search_registry() {
  local c
  c="$(git -C "$1" rev-parse --git-common-dir 2>/dev/null)" || return 1
  case "$c" in /*) ;; *) c="$(cd "$1" && cd "$c" && pwd -P)" ;; esac
  printf '%s/wto-worktree-search' "$c"
}

# wto_search_record <root> <prefix> <container> - this worktree's line.
wto_search_record() {
  local f tmp
  f="$(wto_search_registry "$1")" || return 0
  tmp="$(mktemp)"
  {
    if [ -f "$f" ]; then awk -F'\t' -v p="$1" '$1 != p' "$f"; fi
    printf '%s\t%s\t%s\n' "$1" "$2" "$3"
  } > "$tmp"
  cat "$tmp" > "$f"; rm -f "$tmp"
}

# wto_search_entry <root> <path> - the line of <path>, empty when none.
wto_search_entry() {
  local f
  f="$(wto_search_registry "$1")" || return 0
  awk -F'\t' -v p="$2" '$1 == p { print; exit }' "$f" 2>/dev/null || true
}

# wto_search_forget <root> <path>
wto_search_forget() {
  local f tmp
  f="$(wto_search_registry "$1")" || return 0
  [ -f "$f" ] || return 0
  tmp="$(mktemp)"
  awk -F'\t' -v p="$2" '$1 != p' "$f" > "$tmp"
  cat "$tmp" > "$f"; rm -f "$tmp"
}

# wto_search_stale <root> - the lines of worktrees that are gone.
wto_search_stale() {
  local f live p rest
  f="$(wto_search_registry "$1")" || return 0
  [ -f "$f" ] || return 0
  live="$(wto_all_checkouts "$1")"
  while IFS=$'\t' read -r p rest; do
    [ -n "$p" ] || continue
    [ -d "$p" ] && wto_is_linked_worktree "$p" && printf '%s\n' "$live" | grep -qxF "$p" && continue
    printf '%s\t%s\n' "$p" "$rest"
  done < "$f"
}

# wto_search_prefix_live <root> <prefix> - true when a worktree that still
# exists has <prefix> recorded (git reuses the ids of removed worktrees).
wto_search_prefix_live() {
  local f p pr stale
  f="$(wto_search_registry "$1")" || return 1
  [ -f "$f" ] || return 1
  stale="$(wto_search_stale "$1" | cut -f1)"
  while IFS=$'\t' read -r p pr _; do
    [ "$pr" = "$2" ] || continue
    printf '%s\n' "$stale" | grep -qxF "$p" || return 0
  done < "$f"
  return 1
}

# wto_search_indices <container> <prefix> - the indices named <prefix>_*,
# listed inside the search container and checked again here: only names that
# really start with "<prefix>_". A prefix that is not a worktree prefix
# (<something>_wt-<slug>) lists nothing.
wto_search_indices() {
  local c="$1" p="$2"
  case "$p" in *_wt-?*) ;; *) return 0 ;; esac
  [[ "$p" =~ ^[a-z0-9_-]+$ ]] || return 0
  docker exec "$c" curl -s "http://localhost:9200/_cat/indices/${p}_*?h=index" 2>/dev/null \
    | tr -d '\r' | awk -v p="${p}_" 'index($1, p) == 1 && $1 ~ /^[a-z0-9_.-]+$/ { print $1 }' | sort -u
}

# wto_search_drop <container> <prefix> - delete those indices by name (no
# wildcard delete, which Elasticsearch refuses by default). Prints the count.
wto_search_drop() {
  local c="$1" p="$2" i n=0
  while IFS= read -r i; do
    [ -n "$i" ] || continue
    docker exec "$c" curl -s -XDELETE "http://localhost:9200/$i" >/dev/null 2>&1 && n=$((n + 1))
  done < <(wto_search_indices "$c" "$p")
  printf '%s' "$n"
}

# ---- fixed host ports -------------------------------------------------------
#
# An add-on that publishes a fixed host port ("9202:9200") claims it once per
# project: the primary has it, and a worktree's copy of the same service then
# fails to start. A worktree drops those bindings with `ports: !reset []`
# (Docker Compose 2.24+; DDEV already relies on `!reset` for depends_on). The
# service stays reachable inside Docker under its name, and through DDEV's
# router where the add-on exposes it there.

# wto_ports_override_path <root>
wto_ports_override_path() { printf '%s/.ddev/docker-compose.zz-worktree-ports.yaml' "$1"; }

# wto_fixed_port_services <root> - "<service><TAB><host ports>" for every service
# in the repo's add-on compose files that binds a fixed host port: short syntax
# HOST:CONTAINER or IP:HOST:CONTAINER, flow or block list, or long syntax with
# published:. A container port alone (an ephemeral host port) is no clash.
wto_fixed_port_services() {
  local f
  while IFS= read -r f; do
    awk '
      function clean(x) { gsub(/^[[:space:]"\047-]+|[[:space:]"\047,]+$/, "", x); sub(/[[:space:]]+#.*/, "", x); return x }
      function hostport(x,   n, a) {
        x = clean(x); sub(/\/(tcp|udp)$/, "", x)
        if (x ~ /\$\{/) return x
        n = split(x, a, ":")
        if (n == 2 && a[1] != "") return a[1]
        if (n == 3 && a[2] != "") return a[2]
        return ""
      }
      function add(h) { if (h != "" && svc != "") hp[svc] = hp[svc] (hp[svc] == "" ? "" : " ") h }
      /^services:/ { s = 1; next }
      /^[^ #]/ { s = 0 }
      !s { next }
      /^  [A-Za-z0-9_.-]+:/ { svc = $1; sub(/:.*/, "", svc); inp = 0; order[++n] = svc; next }
      /^    ports:[[:space:]]*\[/ {
        l = $0; sub(/^[^[]*\[/, "", l); sub(/\].*$/, "", l)
        m = split(l, it, ","); for (i = 1; i <= m; i++) add(hostport(it[i])); inp = 0; next }
      /^    ports:/ { inp = 1; next }
      /^    [^ -]/ { inp = 0 }
      inp && /^[[:space:]]*-[[:space:]]*["\047]?[^:[:space:]]*:/ && $0 !~ /(target|published|protocol|mode|host_ip):/ { add(hostport($0)); next }
      inp && /published:/ { x = $0; sub(/.*published:[[:space:]]*/, "", x); add(clean(x)); next }
      END { for (i = 1; i <= n; i++) if (hp[order[i]] != "" && !done[order[i]]++) print order[i] "\t" hp[order[i]] }
    ' "$f"
  done < <(wto_compose_files "$1")
}

# wto_write_ports_override <root> <service>... - reset the host ports of the
# named services. Removes the file when none is named.
wto_write_ports_override() {
  local root="$1" f s
  shift
  f="$(wto_ports_override_path "$root")"
  if [ "$#" -eq 0 ]; then rm -f "$f"; return 0; fi
  {
    echo "# Generated by the ddev-worktree-optimizer plugin (apply.sh) - do not edit."
    echo "# Drops fixed host ports the primary checkout already publishes, so this"
    echo "# worktree's copy of the service can start next to the primary's."
    echo "services:"
    for s in "$@"; do
      echo "  ${s}:"
      echo "    ports: !reset []"
    done
  } > "$f"
}
