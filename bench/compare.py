#!/usr/bin/env python3
import json
import os
import random
import re
import statistics
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

USAGE = "usage: bench/compare.py <project from fixture.sh> [result.json]"
DATADIR = "/lazy-tree/data"
IMPORTS = 10
COPIES = 10
WORKTREES = 20
BURST = 10
LOADER = "mydumper/mydumper:latest"
MYSQL = "mirror.gcr.io/library/mysql:8.0"
FAST_LOAD = [
    "--skip-log-bin", "--performance-schema=OFF", "--innodb-buffer-pool-size=1G",
    "--innodb-redo-log-capacity=128M", "--innodb-flush-log-at-trx-commit=0", "--innodb-doublewrite=OFF",
]
TABLES = ["product", "customer", "order", "order_line", "cart", "log_entry"]

project = Path(sys.argv[1] if len(sys.argv) > 1 else sys.exit(USAGE)).resolve()
store = project.parent / "store"
binary = os.environ.get("LAZY_TREE_BIN", "lazy-tree")
env = {**os.environ, "WTO_STORE_ROOT": str(store)}
prefix = f"lt-compare-{os.getpid()}"


def run(*args, check=True):
    done = subprocess.run([str(a) for a in args], env=env, capture_output=True, text=True)
    if check and done.returncode:
        sys.exit(f"{' '.join(map(str, args))}\n{done.stdout}{done.stderr}")
    return done.stdout.strip()


def sql(container, text, db="mysql", check=True):
    return run("docker", "exec", container, "mysql", "-h127.0.0.1", "-uroot", "-proot", "-N", db, "-e", text, check=check)


def wait_for(container):
    for _ in range(6000):
        if sql(container, "SELECT 1", check=False) == "1":
            return
        time.sleep(0.05)
    sys.exit(f"{container} never answered")


def timed(work):
    start = time.perf_counter()
    work()
    return (time.perf_counter() - start) * 1000


def datadir_mb(container):
    return int(run("docker", "exec", container, "du", "-sm", DATADIR).split()[0])


def layer_mb(container):
    changed = re.findall(rf"^[AC] ({DATADIR}/.+)$", run("docker", "diff", container), re.M)
    sizes = run("docker", "exec", container, "du", "-k", "--", *changed, check=False)
    kb = {path: int(size) for size, path in (line.split("\t") for line in sizes.splitlines())}
    return round(sum(size for path, size in kb.items() if not any(p.startswith(path + "/") for p in kb)) / 1024)


def full_import(i):
    name, net = f"{prefix}-import-{i}", f"{prefix}-{i}"
    run("docker", "network", "create", net)

    def work():
        run("docker", "run", "-d", "--name", name, "--network", net, "-e", "MYSQL_ROOT_PASSWORD=root",
            "-v", f"{name}:{DATADIR}", MYSQL, f"--datadir={DATADIR}", *FAST_LOAD)
        wait_for(name)
        run("docker", "run", "--rm", "--network", net, "--entrypoint", "myloader", "--volumes-from", f"{prefix}-dump",
            LOADER, "-h", name, "-u", "root", "-p", "root", "-d", "/database/dump", "-B", "db", "-t", os.cpu_count(), "-v", "1")

    ms, size = timed(work), datadir_mb(name)
    run("docker", "rm", "-f", "-v", name)
    run("docker", "volume", "rm", name)
    run("docker", "network", "rm", net)
    return ms, size


def seed_copy(i, seed, command):
    name = f"{prefix}-copy-{i}"

    def work():
        run("docker", "run", "--rm", "--entrypoint", "sh", "-v", f"{name}:/to", seed, "-c", f"cp -a {DATADIR}/. /to/")
        run("docker", "run", "-d", "--name", name, "-v", f"{name}:{DATADIR}", seed, *command)
        wait_for(name)

    ms, size = timed(work), datadir_mb(name)
    run("docker", "rm", "-f", "-v", name)
    run("docker", "volume", "rm", name)
    return ms, size


def seed_run(i, seed):
    name = f"{prefix}-run-{i}"

    def work():
        run("docker", "run", "-d", "--name", name, seed)
        wait_for(name)

    ms = timed(work)
    run("docker", "rm", "-f", "-v", name)
    return ms


def worktree(name):
    path = project.parent / name
    run("git", "-C", project, "worktree", "add", "-q", "--detach", path)
    return path, f"lt-ltbench-{name}-db"


def apply(path):
    run(binary, "ddev", "apply", path)


def remove(path, container):
    run("docker", "rm", "-f", "-v", container, check=False)
    run("git", "-C", project, "worktree", "remove", "--force", path, check=False)


def set_spare(value):
    file = project / ".lazy-tree.toml"
    file.write_text(re.sub(r"(?m)^spare = .*$", f"spare = {value}", file.read_text()))
    run("git", "-C", project, "-c", "user.email=b@example.com", "-c", "user.name=b", "commit", "-qam", "spare", check=False)


def spares():
    return [n for n in run("docker", "ps", "--format", "{{.Names}}").splitlines() if n.startswith("lt-spare-lazy-tree-ltbench-seed")]


def drop_spares():
    for name in spares():
        run("docker", "rm", "-f", "-v", name)


def wait_spares(count):
    for _ in range(1200):
        if len(spares()) >= count:
            break
        time.sleep(0.05)
    for name in spares():
        wait_for(name)


def burst(label, spare):
    drop_spares()
    set_spare(spare)
    warm = worktree(f"{label}-warm")
    apply(warm[0])
    if spare != "false":
        wait_spares(int(spare) if spare.isdigit() else 1)
    made = [worktree(f"{label}-{i}") for i in range(BURST)]
    with ThreadPoolExecutor(BURST) as pool:
        start = time.perf_counter()
        each = list(pool.map(lambda w: timed(lambda: apply(w[0])), made))
        wall = (time.perf_counter() - start) * 1000
    for w in [warm, *made]:
        remove(*w)
    return {"wall_ms": wall, "each_ms": each}


def summary(values):
    v = sorted(values)
    return f"p50 {statistics.median(v):.0f} ms, p95 {v[round(0.95 * (len(v) - 1))]:.0f} ms, n={len(v)}"


def ratio(slow, fast, rounds=10000):
    rng = random.Random(1)
    medians = sorted(
        statistics.median(rng.choices(slow, k=len(slow))) / statistics.median(rng.choices(fast, k=len(fast)))
        for _ in range(rounds))
    return {"ratio": statistics.median(slow) / statistics.median(fast),
            "ci95": [medians[int(0.025 * rounds)], medians[int(0.975 * rounds)]]}


def main():
    result = {"binary": run(binary, "--version"), "docker": run("docker", "info", "--format", "{{.OperatingSystem}}, {{.Driver}}, {{.KernelVersion}}, {{.NCPU}} CPUs")}
    dump = re.search(r'source = "(.+)"', (project / ".lazy-tree.toml").read_text()).group(1)
    run("docker", "run", "--name", f"{prefix}-dump", dump, "true")
    try:
        imports = [full_import(i) for i in range(IMPORTS)]
    finally:
        run("docker", "rm", "-f", "-v", f"{prefix}-dump")
    result["import_ms"], result["import_mb"] = [m for m, _ in imports], imports[0][1]

    result["seed_build_ms"] = timed(lambda: run(binary, "db", "-C", project, "reseed"))
    seed = run("docker", "images", "--filter", "reference=lazy-tree/ltbench-seed", "--format", "{{.Repository}}:{{.Tag}}").splitlines()[0]
    command = json.loads(run("docker", "image", "inspect", "--format", "{{json .Config.Cmd}}", seed))
    copies = [seed_copy(i, seed, command) for i in range(COPIES)]
    result["trimmed_copy_ms"], result["trimmed_copy_mb"] = [m for m, _ in copies], copies[0][1]
    result["docker_run_ms"] = [seed_run(i, seed) for i in range(COPIES)]

    set_spare("true")
    first = worktree("first")
    apply(first[0])
    times = []
    for i in range(WORKTREES):
        wait_spares(1)
        w = worktree(f"w{i}")
        times.append(timed(lambda: apply(w[0])))
        if i < WORKTREES - 1:
            remove(*w)
    result["spare_ms"] = times
    path, container = w
    time.sleep(5)
    result["layer_mb_at_start"] = layer_mb(container)
    rows = {t: int(sql(container, f"SELECT COUNT(*) FROM `{t}`", "db")) for t in TABLES}
    result["rows"], result["layer_mb_after_reading_every_table"] = rows, layer_mb(container)
    sql(container, "ALTER TABLE product ADD COLUMN only_here INT", "db")
    leaked = sql(f"lt-ltbench-first-db", "SHOW COLUMNS FROM product LIKE 'only_here'", "db")
    result["isolated"] = leaked == ""
    remove(path, container)
    remove(*first)

    result["burst_no_spare"] = burst("bn", "false")
    result["burst_one_spare"] = burst("bo", "true")
    if os.environ.get("ONE_SPARE_ONLY") != "1":
        result["burst_five_spares"] = burst("bf", "5")
    drop_spares()
    set_spare("true")

    result["import_vs_spare"] = ratio(result["import_ms"], times)
    result["trimmed_copy_vs_spare"] = ratio(result["trimmed_copy_ms"], times)
    for key in ("import_ms", "trimmed_copy_ms", "docker_run_ms", "spare_ms"):
        print(f"{key:<18} {summary(result[key])}")
    for key in ("import_vs_spare", "trimmed_copy_vs_spare"):
        r = result[key]
        print(f"{key:<18} {r['ratio']:.0f}x, 95% CI {r['ci95'][0]:.0f}-{r['ci95'][1]:.0f}x")
    for n in (1, 10, 25):
        total = n * statistics.median(result["import_ms"]) / (result["seed_build_ms"] + n * statistics.median(times))
        print(f"with the seed build, {n:>2} worktrees: {total:.1f}x")
    for key in ("seed_build_ms", "import_mb", "trimmed_copy_mb", "layer_mb_at_start", "layer_mb_after_reading_every_table", "isolated"):
        print(f"{key:<36} {result[key] if isinstance(result[key], (bool, int)) else round(result[key])}")
    for key in (k for k in result if k.startswith("burst_")):
        print(f"{key:<18} all {BURST} ready in {result[key]['wall_ms']:.0f} ms, {summary(result[key]['each_ms'])}")
    if len(sys.argv) > 2:
        Path(sys.argv[2]).write_text(json.dumps(result, indent=1) + "\n")


main()
