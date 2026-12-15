#!/usr/bin/env bash
set -euo pipefail

primary="$(cd "${1:?usage: bench/bench.sh <primary checkout> [worktrees]}" && pwd -P)"
count="${2:-5}"
lt="${LAZY_TREE_BIN:-lazy-tree}"
ms() { python3 -c 'import time; print(int(time.time()*1000))'; }

copied_kb() {
  local c="$1" files
  files="$(docker diff "$c" | awk '$1 != "D" {print $2}' | grep '^/lazy-tree/data/' | tr '\n' ' ')"
  docker exec "$c" sh -c "t=0; for f in $files; do [ -f \"\$f\" ] && t=\$((t + \$(du -k \"\$f\" | cut -f1))); done; echo \$t"
}

mem_mib() {
  docker stats --no-stream --format '{{.MemUsage}}' "$1" | awk '{v=$1; if (v ~ /GiB/) {sub("GiB","",v); v*=1024} else {sub("MiB","",v)} printf "%.0f", v}'
}

cd "$primary"
echo "== seed"
t0=$(ms); "$lt" db reseed >/dev/null 2>&1 || "$lt" db -C "$primary" reseed >/dev/null; t1=$(ms)
seed="$(docker images --filter reference='lazy-tree/*-seed' --format '{{.CreatedAt}}|{{.Repository}}:{{.Tag}}' | sort -r | head -1 | cut -d'|' -f2)"
seed_mb="$(docker run --rm --entrypoint du "$seed" -sm /lazy-tree/data | cut -f1)"
echo "seed_image=$seed seed_build_ms=$((t1 - t0)) seed_datadir_mb=$seed_mb"

echo "== floor: docker run of the seed until mysqld answers"
t0=$(ms)
docker run -d --name lt-bench-floor "$seed" >/dev/null
tries=0
until docker exec lt-bench-floor mysqladmin ping -uroot -proot --silent >/dev/null 2>&1; do
  tries=$((tries + 1))
  [ "$tries" -le 600 ] || { docker logs --tail 5 lt-bench-floor >&2; exit 1; }
  sleep 0.1
done
t1=$(ms)
docker rm -f -v lt-bench-floor >/dev/null
echo "floor_ready_ms=$((t1 - t0))"

echo "== worktrees"
total_kb=0
total_mem=0
for i in $(seq 1 "$count"); do
  wt="$primary/../lt-bench-$i"
  git worktree add -q --detach "$wt" >/dev/null 2>&1
  t0=$(ms); "$lt" ddev apply "$wt" >/dev/null 2>&1; t1=$(ms)
  c="$("$lt" status --json "$primary" | python3 -c "import json,sys; print([r['db_container'] for r in json.load(sys.stdin) if r['path'].endswith('lt-bench-$i')][0])")"
  sleep 5
  kb="$(copied_kb "$c")"; mem="$(mem_mib "$c")"
  total_kb=$((total_kb + kb)); total_mem=$((total_mem + mem))
  echo "worktree=$i apply_ms=$((t1 - t0)) copied_kb=$kb mem_mib=$mem"
done
echo "total_copied_mb=$((total_kb / 1024)) total_mem_mib=$total_mem worktrees=$count"

if [ "${LAZY_TREE_BENCH_KEEP:-0}" != 1 ]; then
  for i in $(seq 1 "$count"); do
    c="lt-$(basename "$primary")-lt-bench-$i-db"
    docker rm -f -v "$c" >/dev/null 2>&1 || true
    git worktree remove --force "$primary/../lt-bench-$i" >/dev/null 2>&1 || true
  done
fi
