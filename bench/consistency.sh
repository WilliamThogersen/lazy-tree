#!/usr/bin/env bash
set -euo pipefail

worktree="$(cd "${1:?usage: bench/consistency.sh <worktree> [runs]}" && pwd -P)"
runs="${2:-20}"
lt="${LAZY_TREE_BIN:-lazy-tree}"
ms() { perl -MTime::HiRes=time -e 'printf "%d", time * 1000'; }

times=()
for _ in $(seq 1 "$runs"); do
  t0=$(ms)
  "$lt" ddev apply --reclone-db "$worktree" >/dev/null 2>&1
  t1=$(ms)
  times+=($((t1 - t0)))
  sleep 1
done
printf '%s\n' "${times[@]}" | python3 -c '
import statistics, sys
v = sorted(int(x) for x in sys.stdin)
p = lambda q: v[min(len(v) - 1, int(round(q * (len(v) - 1))))]
print(f"runs={len(v)} p50={p(0.5)}ms p95={p(0.95)}ms min={v[0]}ms max={v[-1]}ms stdev={statistics.pstdev(v):.0f}ms")
'
