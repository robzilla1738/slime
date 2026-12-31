"""Inspect Blood sources or build and replay the pinned native module pairs."""
import argparse
import difflib
import hashlib
import json
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile
import time

from source_inventory import compare_functions, inspect_source

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
BENCH = ROOT / "bench/v03"
EXAMPLE = ROOT / "examples/blood_bridge"
PIN = json.loads((HERE / "blood.lock.json").read_text())
PROGRAMS = {2: "w2_stable_filter", 3: "w3_particles", 4: "w4_order_policy"}


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def run(*args, cwd=ROOT):
    result = subprocess.run(args, cwd=cwd, stdout=subprocess.PIPE, text=True, timeout=120)
    if result.returncode:
        raise RuntimeError(f"{Path(args[0]).name} exited {result.returncode}: {result.stdout[-1500:]}")
    return result.stdout.strip()


def identify(executable):
    fingerprint = digest(executable)
    host = f"{platform.system()}-{platform.machine()}"
    archive = PIN["archives"].get(host)
    if archive and fingerprint != archive["executable_sha256"]:
        raise ValueError(f"{host} executable differs from the pinned Blood {PIN['tag']} release")
    banner = run(executable, "--version")
    if banner != PIN["banner"]:
        raise ValueError(f"expected {PIN['banner']}, found {banner}")
    return dict(host=host, banner=banner, sha256=fingerprint, binary_hash_verified=bool(archive))


def inventory(source, target):
    before = source.read_text()
    after = target.read_text()
    counts = compare_functions(before, after)
    changes = list(difflib.ndiff(before.splitlines(), after.splitlines()))
    return dict(**counts, removed=sum(line.startswith("- ") for line in changes),
                added=sum(line.startswith("+ ") for line in changes),
                original_sha256=digest(source), port_sha256=digest(target))


def replay_pair(args, number, work):
    service = number == 0
    name = "orders" if service else PROGRAMS[number]
    original = EXAMPLE / "original" if service else BENCH / "blood" / name
    source = EXAMPLE / "port/src/orders.slime" if service else BENCH / "slime" / f"{name}.slime"
    out = work / name
    package = out / "package"
    package.mkdir(parents=True)
    for unit in original.glob("*.blood"):
        shutil.copyfile(unit, package / unit.name)
    # A private database avoids reusing another package's namespace or build.
    cmd = (args.blood, "--db", out / "db")
    run(*cmd, "load", ".", cwd=package)
    run(*cmd, "check", ".", cwd=package)
    header = "blood_orders.h" if service else "original.h"
    lib = out / "original.a"
    run(*cmd, "build", "--release", "--opt", "3", "--emit", "staticlib",
        "--emit-header", out / header, "-o", lib, cwd=package)
    run(args.slime, "build", source, "--lib", "--target", "c", "--release", "--out", out)
    obj = out / f"lib{name}.o"
    flags = [] if service else [f"-DPAIR={number}", f'-DPORT_HEADER="{name}.h"']
    harness = HERE / "tests" / ("orders.c" if service else "matched.c")
    exe = out / "replay"
    run(args.cc, "-std=c11", "-Wall", "-Wextra", "-Werror", "-I", out, *flags,
        harness, lib, obj, "-lm", "-lpthread", "-ldl", "-o", exe)
    start = time.perf_counter_ns()
    result = run(exe)
    elapsed = time.perf_counter_ns() - start
    return dict(**inventory(original / "main.blood", source), output=result,
                original_archive_bytes=lib.stat().st_size, slime_object_bytes=obj.stat().st_size,
                replay_wall_ns=elapsed, harness_sha256=digest(harness))


def replay(args):
    args.blood = args.blood.resolve(strict=True)
    args.slime = args.slime.resolve(strict=True)
    identity = identify(args.blood)
    # Never reuse a previous output directory or touch the caller's source.
    args.out.mkdir(exist_ok=True, parents=True)
    work = Path(tempfile.mkdtemp(dir=args.out.resolve(), prefix="blood-"))
    pairs = {PROGRAMS.get(n, "orders"): replay_pair(args, n, work) for n in [*PROGRAMS, 0]}
    run(args.slime, "test", EXAMPLE / "port", "--no-record")
    worker = run(args.slime, "run", EXAMPLE / "worker.slime", "--backend", "vm")
    if worker != "625":
        raise ValueError(f"worker returned {worker!r}")
    report = dict(blood=identity, slime_sha256=digest(args.slime), pairs=pairs,
                  worker_cents=int(worker), schema_version=1)
    (work / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    inspect = commands.add_parser("inspect", help="list declarations and manual decisions")
    inspect.add_argument("source", type=Path)
    inspect.add_argument("--port", type=Path)
    paired = commands.add_parser("replay", help="verify the original examples and their ports")
    paired.add_argument("--blood", required=True, type=Path)
    paired.add_argument("--slime", required=True, type=Path)
    paired.add_argument("--cc", default="clang")
    paired.add_argument("--out", type=Path, default=ROOT / "target/blood")
    args = parser.parse_args()
    if args.command == "inspect":
        report = inspect_source(args.source.read_text(), args.port.read_text() if args.port else "")
    else:
        report = replay(args)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, ValueError, subprocess.TimeoutExpired) as exc:
        sys.exit(f"migration failed: {exc}")
