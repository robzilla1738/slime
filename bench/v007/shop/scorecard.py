"""Bounded Shop scorecard driver: 100+ cold launches, 1000+ warm commits/retries, RSS & size."""

import argparse
import concurrent.futures
import gzip
import hashlib
import json
import math
import platform
import shutil
import sqlite3
import subprocess
import tempfile
import threading
import time
from pathlib import Path

from http_client import send_request
from launcher import ServerSpec, launch_server
from model import LedgerModel, ORDER_A, ORDER_B

TARGETS = {
    "download_compressed_bytes_max": 5 * 1024 * 1024,
    "download_compressed_bytes_stretch": 2 * 1024 * 1024,
    "peak_rss_bytes_32_clients_max": 64 * 1024 * 1024,
    "peak_rss_bytes_32_clients_stretch": 32 * 1024 * 1024,
    "cold_launch_p95_ms_max": 50.0,
    "cold_launch_p95_ms_stretch": 20.0,
    "warm_commit_p95_ms_max": 5.0,
    "warm_commit_p95_ms_stretch": 2.0,
    "warm_retry_p95_ms_max": 2.0,
    "warm_retry_p95_ms_stretch": 1.0,
}


def _order(identity: int, qty: int = 1) -> dict:
    return {"id": identity, "sku": 101, "qty": qty}


def _summarize(samples_ns: list[int]) -> dict[str, float | int]:
    ordered = sorted(samples_ns)
    out: dict[str, float | int] = {"samples": len(ordered)}
    for pct in (50, 95, 99):
        ns = ordered[math.ceil(len(ordered) * pct / 100) - 1]
        out[f"p{pct}_ms"] = round(ns / 1_000_000, 3)
    return out


def _process_tree_rss_bytes(root_pid: int) -> int:
    proc = subprocess.run(
        ["ps", "-axo", "pid=,ppid=,rss="],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        return 0
    children: dict[int, list[int]] = {}
    rss_kib: dict[int, int] = {}
    for line in proc.stdout.splitlines():
        parts = line.split()
        if len(parts) != 3:
            continue
        pid, ppid, rss = int(parts[0]), int(parts[1]), int(parts[2])
        children.setdefault(ppid, []).append(pid)
        rss_kib[pid] = rss
    total_kib = 0
    stack = [root_pid]
    seen: set[int] = set()
    while stack:
        pid = stack.pop()
        if pid in seen:
            continue
        seen.add(pid)
        total_kib += rss_kib.get(pid, 0)
        stack.extend(children.get(pid, ()))
    return total_kib * 1024


def _measure_rss_32_clients(spec: ServerSpec, work: Path) -> dict[str, int | str]:
    db = work / "rss32.db"
    with launch_server(spec, db) as server:
        stop_evt = threading.Event()
        peak_bytes = _process_tree_rss_bytes(server.proc.pid)

        def sampler() -> None:
            nonlocal peak_bytes
            while not stop_evt.is_set():
                current = _process_tree_rss_bytes(server.proc.pid)
                if current > peak_bytes:
                    peak_bytes = current
                time.sleep(0.01)

        thread = threading.Thread(target=sampler, daemon=True)
        thread.start()
        try:
            # Wave 1: 32 concurrent clients submit A and B (saturating lock + retries)
            bodies = [ORDER_A if i % 2 == 0 else ORDER_B for i in range(32)]
            for _ in range(10):
                with concurrent.futures.ThreadPoolExecutor(max_workers=32) as pool:
                    replies = list(pool.map(lambda b: send_request(server.port, b), bodies))
                for status, _ in replies:
                    if status != 201:
                        raise AssertionError(f"expected 201 during RSS load, got {status}")
        finally:
            stop_evt.set()
            thread.join(timeout=2)
    return {
        "clients": 32,
        "peak_process_tree_rss_bytes": peak_bytes,
        "peak_process_tree_rss_mib": round(peak_bytes / (1024 * 1024), 3),
        "method": "ps_tree_rss_10ms_poll",
    }


def _inventory_artifact(artifact: Path, work: Path) -> dict:
    raw = artifact.read_bytes()
    gzip_bytes = len(gzip.compress(raw, compresslevel=9))
    stripped_raw = len(raw)
    stripped_gzip = gzip_bytes
    stripped = False
    strip_bin = "/usr/bin/strip" if Path("/usr/bin/strip").is_file() else shutil.which("strip")
    if strip_bin:
        copy = work / f"stripped_{artifact.name}"
        shutil.copy2(artifact, copy)
        cmd = [strip_bin, "-x", str(copy)] if platform.system() == "Darwin" else [strip_bin, str(copy)]
        if subprocess.run(cmd, capture_output=True).returncode == 0:
            sdata = copy.read_bytes()
            stripped_raw = len(sdata)
            stripped_gzip = len(gzip.compress(sdata, compresslevel=9))
            stripped = True
    libs: list[str] = []
    if platform.system() == "Darwin":
        out = subprocess.run(["otool", "-L", str(artifact)], capture_output=True, text=True, check=False)
        if out.returncode == 0:
            libs = [line.strip() for line in out.stdout.splitlines()[1:] if line.strip()]
    else:
        out = subprocess.run(["ldd", str(artifact)], capture_output=True, text=True, check=False)
        if out.returncode == 0:
            libs = [line.strip() for line in out.stdout.splitlines() if line.strip()]
    return {
        "path": str(artifact),
        "sha256": hashlib.sha256(raw).hexdigest(),
        "raw_bytes": len(raw),
        "gzip_level9_bytes": gzip_bytes,
        "stripped": stripped,
        "stripped_raw_bytes": stripped_raw,
        "stripped_gzip_level9_bytes": stripped_gzip,
        "installed_non_system_bytes": stripped_raw,
        "linked_libraries": libs,
    }


def main() -> None:
    if not __debug__:
        raise RuntimeError("scorecard requires Python assertions")
    parser = argparse.ArgumentParser(description="Bounded Slime Shop v0.0.7 scorecard driver")
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--library", type=Path, help="Path to shop.so for Python reference")
    source.add_argument("--server-cmd", help="Command template for standalone Shop server")
    parser.add_argument("--launches", type=int, default=100, help="Cold launch samples (roadmap: >=100)")
    parser.add_argument("--warm-requests", type=int, default=1000, help="Warm commits and retries (roadmap: >=1000)")
    parser.add_argument("--inventory", type=Path, help="Binary/library artifact to inventory")
    parser.add_argument("--out", type=Path, help="Write JSON report to this path")
    args = parser.parse_args()

    if args.launches <= 0 or args.warm_requests <= 0:
        parser.error("launches and warm-requests must be positive")

    spec = ServerSpec.python_reference(args.library) if args.library else ServerSpec.from_command(args.server_cmd)
    work = Path(tempfile.mkdtemp(prefix="v007-shop-scorecard-"))

    launch_ns: list[int] = []
    warm_commit_ns: list[int] = []
    warm_retry_ns: list[int] = []

    # Stock=10 allows 1 cold commit + 9 warm commits + 10 retries per fresh DB.
    total_rounds = max(args.launches, math.ceil(args.warm_requests / 9))
    for index in range(total_rounds):
        db = work / f"round_{index}.db"
        expected = LedgerModel()
        start = time.perf_counter_ns()
        with launch_server(spec, db) as server:
            first_order = _order(1, 1)
            first_exp = expected.post(first_order)
            first_res = send_request(server.port, first_order)
            first_elapsed = time.perf_counter_ns() - start
            if first_res != first_exp:
                raise AssertionError(f"round {index} cold purchase mismatch: {first_res!r} != {first_exp!r}")
            if index < args.launches:
                launch_ns.append(first_elapsed)

            for req_id in range(2, 11):
                body = _order(req_id, 1)
                exp = expected.post(body)
                t0 = time.perf_counter_ns()
                res = send_request(server.port, body)
                dt = time.perf_counter_ns() - t0
                if res != exp:
                    raise AssertionError(f"round {index} warm commit {req_id} mismatch: {res!r} != {exp!r}")
                if len(warm_commit_ns) < args.warm_requests:
                    warm_commit_ns.append(dt)

            for req_id in range(1, 11):
                body = _order(req_id, 1)
                exp = expected.post(body)
                t0 = time.perf_counter_ns()
                res = send_request(server.port, body)
                dt = time.perf_counter_ns() - t0
                if res != exp:
                    raise AssertionError(f"round {index} warm retry {req_id} mismatch: {res!r} != {exp!r}")
                if len(warm_retry_ns) < args.warm_requests:
                    warm_retry_ns.append(dt)
        expected.check(db)

    rss_info = _measure_rss_32_clients(spec, work)
    inventory_target = args.inventory or args.library
    inventory = _inventory_artifact(inventory_target.resolve(), work) if inventory_target else None

    summary = {
        "launch_and_first_commit": _summarize(launch_ns),
        "warm_commit": _summarize(warm_commit_ns),
        "warm_retry": _summarize(warm_retry_ns),
    }
    checks = {
        "cold_launch_p95_ok": summary["launch_and_first_commit"]["p95_ms"] <= TARGETS["cold_launch_p95_ms_max"],
        "warm_commit_p95_ok": summary["warm_commit"]["p95_ms"] <= TARGETS["warm_commit_p95_ms_max"],
        "warm_retry_p95_ok": summary["warm_retry"]["p95_ms"] <= TARGETS["warm_retry_p95_ms_max"],
        "peak_rss_32_ok": rss_info["peak_process_tree_rss_bytes"] <= TARGETS["peak_rss_bytes_32_clients_max"],
    }
    if inventory is not None:
        checks["download_compressed_ok"] = (
            inventory["stripped_gzip_level9_bytes"] <= TARGETS["download_compressed_bytes_max"]
        )

    report = {
        "platform": platform.platform(),
        "machine": platform.machine(),
        "python": platform.python_version(),
        "sqlite": sqlite3.sqlite_version,
        "server_mode": "python_reference" if args.library else "external_command",
        "server_cmd": args.server_cmd,
        "rounds": total_rounds,
        "targets": TARGETS,
        "summary": summary,
        "rss_32_clients": rss_info,
        "inventory": inventory,
        "target_checks": checks,
        "samples_ns": {
            "launch_and_first_commit": launch_ns,
            "warm_commit": warm_commit_ns,
            "warm_retry": warm_retry_ns,
        },
        **({"note": "Python reference includes Python interpreter RSS and omits interpreter bytes from shop.so inventory."}
           if args.library is not None else {}),
    }
    text = json.dumps(report, indent=2) + "\n"
    out_path = args.out or (work / "scorecard.json")
    out_path.write_text(text)
    print(json.dumps({k: report[k] for k in ("summary", "rss_32_clients", "inventory", "target_checks")}, indent=2))
    print(f"report: {out_path}")


if __name__ == "__main__":
    main()
