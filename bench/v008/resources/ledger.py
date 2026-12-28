# /// script
# requires-python = ">=3.11"
# dependencies = ["psutil==7.2.2"]
# ///
"""Build a private Dispatch release and observe just its native process tree."""

import argparse
import ctypes
import gzip
import http.client
import itertools
import json
import math
import os
import platform
import re
import select
import shutil
import shlex
import sqlite3
import subprocess
import threading
import time
import tomllib
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from hashlib import sha256
from pathlib import Path

import psutil

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
PROFILE = tomllib.loads((HERE / "profile.toml").read_text())
OS = platform.system()


def command(*args, **kwargs):
    return subprocess.run(
        args, capture_output=True, text=True, check=True, timeout=120, **kwargs
    ).stdout.strip()


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def size(path):
    data = path.read_bytes()
    return {
        "bytes": len(data),
        "gzip9_bytes": len(gzip.compress(data, compresslevel=9, mtime=0)),
        "sha256": sha256(data).hexdigest(),
    }


def attribution(binary):
    """File ranges, excluding zero-filled sections that exist only in memory."""
    raw = command("llvm-readobj", "--sections", binary)
    sections = []
    for entry in raw.split("  Section {")[1:]:
        fields = dict(
            re.findall(
                r"^    (Name|Type|Offset|Size|Segment): (\S+)", entry, re.MULTILINE
            )
        )
        if fields["Type"].lower() in ("zerofill", "threadlocalzerofill", "sht_nobits"):
            continue
        start, length = int(fields["Offset"], 0), int(fields["Size"], 0)
        if length:
            sections.append(
                (start, length, fields.get("Segment", "") + "/" + fields["Name"])
            )
    return partition(sections, binary.stat().st_size)


def partition(sections, total):
    if not sections:
        raise ValueError("missing binary section evidence")
    cursor = 0
    ledger = []
    for start, length, label in sorted(sections):
        if not cursor <= start < start + length <= total:
            raise ValueError("invalid or overlapping section")
        if start > cursor:
            ledger.append(
                {"offset": cursor, "bytes": start - cursor, "section": "unknown"}
            )
        ledger.append({"offset": start, "bytes": length, "section": label})
        cursor = start + length
    if cursor < total:
        ledger.append({"offset": cursor, "bytes": total - cursor, "section": "unknown"})
    return ledger


def dependencies(binary):
    if OS == "Darwin":
        return [
            line.strip().split(" (compatibility")[0]
            for line in command("otool", "-L", binary).splitlines()[1:]
        ]
    return re.findall(r"\(NEEDED\).*?\[(.*?)\]", command("readelf", "-d", binary))


def static_pie_evidence(binary):
    """Empty DT_NEEDED is insufficient. Check the actual ELF and bind the inspection to its bytes."""
    if OS != "Linux":
        raise ValueError("static PIE requires Linux")
    env = dict(os.environ, LC_ALL="C")
    headers = command("readelf", "-Whl", binary, env=env)
    dynamic = command("readelf", "-Wd", binary, env=env)
    symbols = command("readelf", "--dyn-syms", "-W", binary, env=env)
    if (not re.search(r"Type:\s+DYN\b", headers) or not re.search(r"^\s*LOAD\s+", headers, re.M)
            or re.search(r"^\s*INTERP\s+", headers, re.M)
            or not re.search(r"\(FLAGS_1\).*\bPIE\b", dynamic)
            or re.search(r"\((NEEDED|FILTER|AUXILIARY|AUDIT|DEPAUDIT)\)", dynamic)
            or not re.search(r"^\s*0:.*\bUND\s*$", symbols, re.M)
            or re.search(r"^\s*[1-9]\d*:.*\bUND\b", symbols, re.M)):
        raise ValueError("static PIE requires a self-contained ELF without an interpreter or imports")
    return {"format": "linux-static-pie-v1", "sha256": digest(binary)}


def forbidden_symbols(symbols):
    return [
        line
        for line in symbols.splitlines()
        if re.search(
            r"\b_?slime_(?:runtime_record|record|recorder|replay|planner|profile|profiler|gpu|tls)(?:_|$)",
            line,
            re.IGNORECASE,
        )
    ]


SQLITE = "link/libsqlite3.a"


def check_sqlite(symbols, deps):
    if any("sqlite" in name.lower() for name in deps) or not re.search(
        r"^[\da-fA-F]+ [Tt] sqlite3_open_v2$", symbols, re.MULTILINE
    ):
        raise ValueError(
            "SQLite archive requested but not linked into the executable. "
            "Use a compiler with SLIME_SQLITE_ARCHIVE support."
        )


def build(out, compiler, proof, sqlite_archive=None, static_pie=False):
    # Both build scripts and generated assets stay in a private directory.
    stage = out / "stage"
    for directory in ("apps/dispatch", "packages/dispatch_score"):
        shutil.copytree(
            ROOT / directory,
            stage / directory,
            ignore=shutil.ignore_patterns(
                "generated", "__pycache__", "node_modules", "target"
            ),
        )
    if sqlite_archive is not None:
        if OS != "Linux":
            raise ValueError("--sqlite-archive requires Linux")
        archive = stage / SQLITE
        archive.parent.mkdir()
        shutil.copyfile(sqlite_archive, archive)
    inputs = {
        str(p.relative_to(stage)): digest(p)
        for p in sorted(stage.rglob("*"))
        if p.is_file()
    }
    env = dict(
        os.environ, SLIME_BIN=str(compiler), DISPATCH_OUT=str(stage / "target/dispatch")
    )
    env.pop("SLIME_SQLITE_ARCHIVE", None)
    if sqlite_archive is not None:
        env["SLIME_SQLITE_ARCHIVE"] = str(archive)
    server_env = env.copy()
    if static_pie:
        if OS != "Linux" or sqlite_archive is None:
            raise ValueError("--static-pie requires Linux and --sqlite-archive")
        # Limit the link settings to the server build. The compute and
        # browser workflows retain the original toolchain.
        clang = shutil.which("clang")
        if not clang:
            raise ValueError("clang is required")
        link = out / "native-link"
        link.mkdir()
        wrapper = link / "clang"
        wrapper.write_text("#!/bin/sh\nexec " + shlex.quote(str(Path(clang).absolute()))
                           + ' -static-pie -Wl,--start-group "$@" -lm -Wl,--end-group\n')
        wrapper.chmod(0o700)
        server_env["PATH"] = str(link) + os.pathsep + env["PATH"]
    command("bash", "apps/dispatch/server/build.sh", cwd=stage, env=server_env)
    command("bash", "apps/dispatch/compute/build.sh", cwd=stage, env=env)
    bundle = ["node", "apps/dispatch/bundle.mjs"]
    if proof is not None:
        evidence = out / "proof.json"
        shutil.copyfile(proof, evidence)
        inputs["proof.json"] = digest(evidence)
        bundle.append(evidence)
    command(*bundle, cwd=stage, env=env)
    built = stage / "target/dispatch"
    binary = built / "dispatch"
    native = out / "dispatch"
    command("/usr/bin/strip", "-o", native, binary)
    if OS == "Darwin":
        command("codesign", "--force", "--sign", "-", native)
    symbols = command("nm", binary)
    if sqlite_archive is not None:
        check_sqlite(symbols, dependencies(native))
    (out / "symbols.txt").write_text(symbols + "\n")
    raw = size(binary)
    packed = size(native)
    html = size(built / "index.html")
    extras = {
        p.name: size(p)
        for p in sorted(built.iterdir())
        if p.is_file() and p.name not in ("dispatch", "index.html")
    }
    return {
        "inputs": inputs,
        "unstripped": raw,
        "stripped": packed,
        "installed_native_bytes": packed["bytes"],
        "stripped_sections": attribution(native),
        "native_dependencies": dependencies(native),
        "static_pie": static_pie_evidence(native) if static_pie else None,
        "unexpected_symbols": forbidden_symbols(symbols),
        "symbol_inventory": size(out / "symbols.txt"),
        "browser": html,
        "generated_build_only": extras,
        "kernel_before_inlining": size(
            stage / "apps/dispatch/compute/generated/kernel.mjs"
        ),
        "compiler_build_only": size(compiler),
    }


if OS == "Darwin":
    list_children = ctypes.CDLL(
        "/usr/lib/libproc.dylib", use_errno=True
    ).proc_listchildpids
    list_children.argtypes = [ctypes.c_int, ctypes.c_void_p, ctypes.c_int]
    list_children.restype = ctypes.c_int


def descendants(root):
    if OS != "Darwin":
        return root.children(recursive=True)
    # Avoid walking unrelated processes via psutil's system-wide parent map.
    queue = [root]
    seen = {root.pid}
    for parent in queue:
        size = 32
        while True:
            pids = (ctypes.c_int * size)()
            n = list_children(parent.pid, pids, ctypes.sizeof(pids))
            if n < 0:
                raise OSError(ctypes.get_errno(), "proc_listchildpids")
            if n < size:
                break
            size *= 2
        for pid in pids[:n]:
            child = psutil.Process(pid)
            if pid in seen or child.ppid() != parent.pid:
                raise ValueError("unstable child process tree")
            queue.append(child)
            seen.add(pid)
    return queue[1:]


def sample(process, start):
    # Only descendants of the service PID, never the shell, driver or compiler.
    rows = []
    for member in [process, *descendants(process)]:
        with member.oneshot():
            cpu = member.cpu_times()
            rows.append(
                {
                    "pid": member.pid,
                    "rss": member.memory_info().rss,
                    "cpu_s": cpu.user + cpu.system,
                    "pss": member.memory_full_info().pss if OS == "Linux" else None,
                }
            )
    return {"t": time.monotonic() - start, "members": rows}


def observe(process, action):
    samples = []
    stop = threading.Event()
    start = time.monotonic()

    def sampler():
        while not stop.wait(PROFILE["sample_seconds"]):
            samples.append(sample(process, start))

    samples.append(sample(process, start))
    with ThreadPoolExecutor(max_workers=1) as pool:
        pending = pool.submit(sampler)
        try:
            result = action()
        finally:
            stop.set()
            pending.result()
    samples.append(sample(process, start))
    return samples, result


def request(port, route, body=None):
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=10)) as client:
        client.request(
            "GET" if body is None else "POST",
            "/" + route,
            None if body is None else json.dumps(body),
        )
        with client.getresponse() as response:
            expected = 200 if body is None else 201
            if response.status != expected:
                raise ValueError(
                    f"{route}: HTTP {response.status}, expected {expected}"
                )
            return response.read()


def exercise(port, out):
    raw = request(port, "points")
    (out / "points.json").write_bytes(raw)
    points = json.loads(raw)["points"]
    if len(points) != PROFILE["points"] or len({p["id"] for p in points}) != len(
        points
    ):
        raise ValueError("incorrect fixture")
    results = []
    for key, (x, y) in enumerate(
        [(10, 10), (10, 10), (0, 0), (32767, 32767), (837, 2049)], 1
    ):
        point = min(
            (p for p in points if p["capacity"] > 0),
            key=lambda p: ((p["x"] - x) ** 2 + (p["y"] - y) ** 2, p["id"]),
        )
        query = {
            "id": key,
            "point": point["id"],
            "version": 0,
            "x": x,
            "y": y,
            "radius": 65535,
        }
        start = time.monotonic()
        receipt = json.loads(request(port, "reserve", query))
        elapsed = (time.monotonic() - start) * 1000
        if receipt != {"id": key, "point": point["id"], "version": 1}:
            raise ValueError(f"wrong receipt for {query}: {receipt}")
        point["capacity"] -= 1
        results.append({"request": query, "receipt": receipt, "ms": elapsed})
    return results


def run_native(out):
    db = out / "dispatch.db"
    environment = {
        **os.environ,
        "SLIME_GRANT_NET": "loopback",
        "SLIME_GRANT_DB": str(db),
    }
    start = time.monotonic()
    with subprocess.Popen(
        [out / "dispatch", "--db", db, "--large", "--port", "0"],
        env=environment,
        stdout=subprocess.PIPE,
        stdin=subprocess.DEVNULL,
        cwd=out,
    ) as service:
        try:
            process = psutil.Process(service.pid)
            if not select.select([service.stdout], [], [], 15)[0]:
                raise TimeoutError("no startup announcement")
            port = int(service.stdout.readline())
            if not 1024 < port < 65536:
                raise ValueError("no service port")
            request(port, "health")
            startup = (time.monotonic() - start) * 1000
            ready = sample(process, start)
            idle, _ = observe(process, lambda: time.sleep(PROFILE["idle_seconds"]))
            active, results = observe(process, lambda: exercise(port, out))
            if service.poll() is not None:
                raise ValueError("early service exit")
        finally:
            if service.poll() is None:
                service.terminate()
                try:
                    service.wait(timeout=6)
                except subprocess.TimeoutExpired:
                    service.kill()
                    raise
    if service.returncode != 0:
        raise ValueError(f"unexpected shutdown code {service.returncode}")
    storage = {p.name: size(p) for p in out.glob("dispatch.db*")}
    with closing(sqlite3.connect(f"file:{db}?mode=ro", uri=True)) as conn:
        if conn.execute("SELECT id,point FROM reservations ORDER BY id").fetchall() != [
            (r["receipt"]["id"], r["receipt"]["point"]) for r in results
        ]:
            raise ValueError("receipt differs from durable state")
    return {
        "root_pid": process.pid,
        "startup_ms": startup,
        "ready": ready,
        "idle": idle,
        "active": active,
        "results": results,
        "data": size(out / "points.json"),
        "storage": storage,
    }


def number(value, *, positive=False):
    if (
        type(value) not in (int, float)
        or not math.isfinite(value)
        or value < 0
        or (positive and not value)
    ):
        raise ValueError("invalid or absent telemetry value")
    return value


def summarize(rows, root):
    if len(rows) < 3:
        raise ValueError("too few tree samples")
    root_rss, tree_rss, tree_pss, totals, times = [], [], [], [], []
    previous = None
    for row in rows:
        times.append(number(row["t"]))
        members = row["members"]
        pids = {number(m["pid"], positive=True) for m in members}
        if root not in pids or len(pids) != len(members):
            raise ValueError("missing service or duplicate PID")
        if previous is not None and pids != previous:
            raise ValueError("tree topology changed during CPU accounting")
        previous = pids
        cpu = sum(number(m["cpu_s"]) for m in members)
        if totals and cpu < totals[-1]:
            raise ValueError("CPU counter decreased")
        totals.append(cpu)
        root_rss.append(next(m["rss"] for m in members if m["pid"] == root))
        tree_rss.append(sum(number(m["rss"], positive=True) for m in members))
        if OS == "Linux":
            tree_pss.append(sum(number(m["pss"], positive=True) for m in members))
    gaps = [b - a for a, b in itertools.pairwise(times)]
    if min(gaps) <= 0 or max(gaps) > PROFILE["max_gap_seconds"]:
        raise ValueError("lost or unordered telemetry")
    seconds = times[-1] - times[0]
    return {
        "duration_s": seconds,
        "observations": len(rows),
        "max_gap_ms": max(gaps) * 1000,
        "cpu_percent": 100 * (totals[-1] - totals[0]) / seconds,
        "process_rss_peak_bytes": max(root_rss),
        "tree_rss_peak_bytes": max(tree_rss),
        "tree_pss_peak_bytes": max(tree_pss) if tree_pss else None,
    }


def evaluate(build, run):
    # Require an explicit inventory even when it contains zero libraries.
    # The independent audit repeats the ELF checks against the shipped binary.
    proof = build.get("static_pie")
    if proof is not None and (OS != "Linux" or SQLITE not in build["inputs"] or proof != {
        "format": "linux-static-pie-v1", "sha256": build["stripped"]["sha256"]
    }):
        raise ValueError("invalid static PIE evidence")
    if (not isinstance(build["native_dependencies"], list)
            or (not build["native_dependencies"] and not proof) or not build["symbol_inventory"]["bytes"]):
        raise ValueError("absent dependency or symbol evidence")
    deps = sorted(set(build["native_dependencies"]) - set(PROFILE["system"][OS]))
    failures = []
    if deps:
        failures.append("unbudgeted non-system dependencies: " + str(deps))
    if build["unexpected_symbols"]:
        failures.append("unused runtime feature linked")
    if not run["storage"]["dispatch.db"]["bytes"]:
        raise ValueError("missing persistent storage")
    if len(run["results"]) != PROFILE["queries"]:
        raise ValueError("incomplete requests")
    for row in run["results"]:
        number(row["ms"], positive=True)
    ready = run["ready"]["members"]
    if len(ready) != 1 or ready[0]["pid"] != run["root_pid"]:
        raise ValueError("startup CPU unavailable for this topology")
    idle = summarize(run["idle"], run["root_pid"])
    active = summarize(run["active"], run["root_pid"])
    if idle["duration_s"] < PROFILE["idle_seconds"]:
        raise ValueError("incomplete idle observation")
    if idle["cpu_percent"] > PROFILE["idle_cpu_percent"]:
        failures.append("busy idle worker")
    install = number(build["installed_native_bytes"], positive=True)
    native = number(build["stripped"]["gzip9_bytes"], positive=True)
    web = number(build["browser"]["gzip9_bytes"], positive=True)
    if (
        native > PROFILE["native_download_bytes"]
        or web > PROFILE["browser_download_bytes"]
    ):
        failures.append("download ceiling exceeded")
    tree = max(
        active["tree_rss_peak_bytes"],
        idle["tree_rss_peak_bytes"],
        number(ready[0]["rss"], positive=True),
    )
    metrics = {
        "native_download_bytes": native if not deps else None,
        "browser_download_bytes": web,
        "tree_rss_bytes": tree,
    }
    stretch = {
        k: v is not None and v <= PROFILE["stretch"][k] for k, v in metrics.items()
    }
    # The service generates its own dataset. A connected client receives /points as raw JSON.
    data = number(run["data"]["bytes"], positive=True)
    return {
        "verdict": "FAIL" if failures else "PASS",
        "failures": failures,
        "stretch": stretch,
        "metrics": metrics,
        "idle": idle,
        "active": active,
        "startup_to_health_ms": number(run["startup_ms"], positive=True),
        "startup_cpu_ms": 1000 * number(ready[0]["cpu_s"], positive=True),
        "browser_including_points_bytes": web + data,
        "native_installed_including_storage_bytes": (
            install + sum(f["bytes"] for f in run["storage"].values())
            if not deps
            else None
        ),
        "unavailable": [
            "allocator high-water",
            "device memory",
            "energy",
            "source attribution",
            "pinned baseline delta",
        ],
    }


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("compiler", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument(
        "--proof", type=Path, help="embed the reviewed synthetic replay evidence"
    )
    parser.add_argument(
        "--sqlite-archive", type=Path,
        help="Linux static libsqlite3.a to include in the measured executable",
    )
    parser.add_argument("--static-pie", action="store_true",
                        help="link a self-contained Linux static PIE and verify its ELF metadata")
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir()
    compiler = out / "slime"
    shutil.copy2(args.compiler, compiler)
    report = {
        "profile": PROFILE,
        "revision": command("git", "rev-parse", "HEAD", cwd=ROOT),
        "dirty": bool(command("git", "status", "--porcelain", cwd=ROOT)),
        "compiler_sha256": digest(compiler),
        "version": command(compiler, "--version"),
        "platform": platform.platform(),
        "qualification": "local, uncontrolled host",
        "verdict": "INCONCLUSIVE",
    }
    try:
        report["build"] = build(out, compiler, args.proof, args.sqlite_archive, args.static_pie)
        report["run"] = run_native(out)
        report["summary"] = evaluate(report["build"], report["run"])
        report["verdict"] = report["summary"]["verdict"]
    except Exception as error:
        report["error"] = str(error)
        if isinstance(error, subprocess.CalledProcessError):
            report["stderr"] = error.stderr
        raise
    finally:
        (out / "report.json").write_text(
            json.dumps(report, indent=2, allow_nan=False) + "\n"
        )
    print(json.dumps(report["summary"], indent=2))
    if report["verdict"] != "PASS":
        raise SystemExit(1)


if __name__ == "__main__":
    main()
