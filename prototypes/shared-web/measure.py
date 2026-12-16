#!/usr/bin/env python3
import os
import statistics
import subprocess
import sys
import time
from pathlib import Path

project = Path(sys.argv[1]).resolve()
shared_runs, ddev_runs = int(sys.argv[2]), int(sys.argv[3])
here = Path(__file__).resolve().parent
binary = os.environ.get("LAZY_TREE_BIN", "lazy-tree")
env = {**os.environ, "WTO_STORE_ROOT": str(project.parent / "store"), "DDEV_NONINTERACTIVE": "true"}


def run(*args, cwd=project, check=True):
    done = subprocess.run([str(a) for a in args], cwd=cwd, env=env, capture_output=True, text=True)
    if check and done.returncode:
        sys.exit(f"{args}\n{done.stdout}{done.stderr}")
    return done.stdout.strip()


def page(url, name):
    for _ in range(600):
        body = run("curl", "-sk", "-m", "5", url, check=False)
        if f"lt-ltbench-{name}-db" in body or body.startswith(f"ok {name} "):
            return
        time.sleep(0.02)
    sys.exit(f"{url} never answered: {body[:300]}")


def once(name, start):
    path = project.parent / name
    began = time.perf_counter()
    run("git", "worktree", "add", "-q", "--detach", path)
    run(binary, "ddev", "apply", path)
    page(start(path, name), name)
    took = (time.perf_counter() - began) * 1000
    ram = run("docker", "stats", "--no-stream", "--format", "{{.Name}} {{.MemUsage}}")
    web = [line for line in ram.splitlines() if line.startswith((f"ddev-ltbench-{name}-web", "lt-ltbench-shared-web"))]
    return took, web


def shared(path, name):
    return run(here / "shared-web.sh", "url", path)


def ddev(path, name):
    run("ddev", "start", "-y", cwd=path)
    return f"https://ltbench-{name}.ddev.site/"


def clean(name, with_ddev):
    path = project.parent / name
    if with_ddev:
        run("ddev", "delete", "-Oy", f"ltbench-{name}", cwd=path, check=False)
    run("docker", "rm", "-f", "-v", f"lt-ltbench-{name}-db", check=False)
    run("git", "worktree", "remove", "--force", path, check=False)


for label, start, runs in (("shared web", shared, shared_runs), ("ddev start", ddev, ddev_runs)):
    times = []
    for i in range(runs):
        time.sleep(4)
        name = f"{label[:2]}{i}"
        try:
            took, web = once(name, start)
        finally:
            clean(name, start is ddev)
        times.append(took)
    if times:
        print(f"{label}: p50 {statistics.median(times):.0f} ms, {[round(t) for t in times]}, last web RAM {web}", flush=True)
