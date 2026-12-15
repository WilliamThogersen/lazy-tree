#!/bin/sh
my() { mysql -h@HOST@ -udb -pdb -N -B "@DB@" "$@" 2>/dev/null; }
flag="$(my -e "SELECT value FROM core_config_data WHERE path = '@FLAG@' AND scope = 'default' AND scope_id = 0")"
[ "$flag" = "@PREFIX@" ] && exit 0
if [ ! -f bin/magento ]; then
  echo "lazy-tree: no bin/magento yet, the search reindex runs on the next start" >&2
  exit 0
fi
echo "lazy-tree: fresh database, reindexing @IDS@ into the index prefix @PREFIX@"
if bin/magento indexer:reindex @IDS@; then
  my -e "INSERT INTO core_config_data (scope, scope_id, path, value) VALUES ('default', 0, '@FLAG@', '@PREFIX@') ON DUPLICATE KEY UPDATE value = VALUES(value)"
else
  echo "lazy-tree: the reindex failed (is the primary's search container running?); it runs again on the next start" >&2
fi
exit 0
