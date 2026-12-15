#!/usr/bin/env bash
set -euo pipefail

seed="${1:?usage: bench/io.sh <seed image> [rows]}"
rows="${2:-3000}"
flags=(--skip-log-bin --performance-schema=OFF --innodb-doublewrite=OFF --innodb-change-buffering=none
  --innodb-buffer-pool-size=32M --innodb-redo-log-capacity=8M --innodb-buffer-pool-load-at-startup=OFF
  --innodb-buffer-pool-dump-at-shutdown=OFF --innodb-data-file-path=ibdata1:5M:autoextend
  --innodb-autoextend-increment=1)
ms() { perl -MTime::HiRes=time -e 'printf "%d", time * 1000'; }

workload() {
  python3 - "$rows" "$1" <<'PY'
import random, sys
n, base = int(sys.argv[1]), int(sys.argv[2])
random.seed(base)
for i in range(n):
    print(f"UPDATE product SET price=price+1 WHERE id={random.randint(1, 150000)};")
    print(f"INSERT INTO `order` (id, customer_id, created_at, total) VALUES ({base + i}, {random.randint(1, 300000)}, NOW(), 10);")
    print(f"SELECT name, price FROM product WHERE id={random.randint(1, 150000)};")
PY
}

start() {
  local name="$1"; shift
  docker run -d --name "$name" "$@" >/dev/null
  local tries=0
  until docker exec "$name" mysqladmin ping -uroot -proot --silent >/dev/null 2>&1; do
    tries=$((tries + 1))
    if [ "$tries" -gt 600 ]; then
      docker logs --tail 5 "$name" >&2
      exit 1
    fi
    sleep 0.1
  done
}

run() {
  local name="$1" label="$2" sql="$3" t0 t1
  t0=$(ms); printf '%s\n' "$sql" | docker exec -i "$name" mysql -uroot -proot db >/dev/null 2>&1; t1=$(ms)
  echo "$label $((t1 - t0)) ms"
}

scan() {
  local name="$1" label="$2" t0 t1
  t0=$(ms)
  docker exec "$name" mysql -uroot -proot db -N -e "SELECT COUNT(*), SUM(total) FROM \`order\`; SELECT COUNT(*) FROM customer WHERE email LIKE '%7@%'" >/dev/null 2>&1
  t1=$(ms)
  echo "$label $((t1 - t0)) ms"
}

trial() {
  local name="$1"
  docker exec "$name" sh -c 'sync; echo 3 > /proc/sys/vm/drop_caches' >/dev/null 2>&1 || true
  scan "$name" "  cold scan:"
  scan "$name" "  warm scan:"
  run "$name" "  first writes ($((rows * 3)) statements):" "$(workload 5000000)"
  run "$name" "  next writes ($((rows * 3)) statements):" "$(workload 9000000)"
}

echo "== image layer (lazy-tree)"
start lt-io-layer "$seed" mysqld --datadir=/lazy-tree/data "${flags[@]}"
trial lt-io-layer
docker rm -f -v lt-io-layer >/dev/null

echo "== named volume (plain docker, what ddev uses)"
docker volume create lt-io-vol >/dev/null
docker run --rm --entrypoint sh -v lt-io-vol:/vol "$seed" -c 'cp -a /lazy-tree/data/. /vol/'
start lt-io-vol -v lt-io-vol:/lazy-tree/data "$seed" mysqld --datadir=/lazy-tree/data "${flags[@]}"
trial lt-io-vol
docker rm -f -v lt-io-vol >/dev/null
docker volume rm lt-io-vol >/dev/null
