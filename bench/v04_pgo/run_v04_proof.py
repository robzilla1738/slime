#!/usr/bin/env python3
"""V04 Day-1/Day-2 proof harness for Slime Order Service and Shop.

Builds baseline (--release), instrumented (--release --pgo-generate), and
PGO-tuned (--release --pgo-use day1.pgo) native executables, tunes strictly on
Day-1 traffic, replays Day-2 traffic against both baseline and tuned builds on
fresh SQLite databases, asserts every single response body/status and final
SQLite logical state match identically, and reports interleaved AB/BA latency,
throughput, and CPU time per request linked to exact SHA-256 digests.
"""

import argparse
import ctypes
import hashlib
import http.client
import json
import math
import os
import platform
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def git_rev(repo: Path) -> str:
    try:
        return subprocess.check_output(["git", "-C", str(repo), "rev-parse", "HEAD"], text=True, stderr=subprocess.DEVNULL).strip()
    except subprocess.CalledProcessError:
        return "unknown"


def find_llvm_profdata() -> str | None:
    for cand in ("llvm-profdata", "llvm-profdata-23", "llvm-profdata-22", "llvm-profdata-21"):
        found = shutil.which(cand)
        if found:
            return found
    if sys.platform == "darwin":
        try:
            out = subprocess.check_output(["xcrun", "--find", "llvm-profdata"], text=True, stderr=subprocess.DEVNULL).strip()
            if out:
                return out
        except (FileNotFoundError, subprocess.CalledProcessError):
            pass
    return None


def pick_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def wait_port(port: int, proc: subprocess.Popen, timeout_s: float = 10.0) -> None:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"server exited early with {proc.returncode}")
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.2):
                return
        except OSError:
            time.sleep(0.02)
    raise RuntimeError(f"server did not listen on 127.0.0.1:{port} within {timeout_s}s")


def stop_server(proc: subprocess.Popen, timeout_s: float = 5.0) -> None:
    if proc.poll() is None:
        proc.send_signal(signal.SIGTERM)
        try:
            proc.wait(timeout=timeout_s)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=timeout_s)


def http_req(port: int, method: str, path: str, body: bytes = b"") -> tuple[int, bytes]:
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5.0)
    try:
        headers = {"Connection": "close"}
        if body:
            headers["Content-Type"] = "application/json"
            headers["Content-Length"] = str(len(body))
        conn.request(method, path, body=body if body else None, headers=headers)
        resp = conn.getresponse()
        data = resp.read()
        return resp.status, data
    finally:
        conn.close()


def dump_sqlite(db_path: Path) -> list[tuple]:
    conn = sqlite3.connect(str(db_path))
    try:
        assert conn.execute("PRAGMA quick_check").fetchone()[0] == "ok"
        tables = [
            row[0]
            for row in conn.execute(
                "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name"
            ).fetchall()
        ]
        snapshot = []
        for tbl in tables:
            rows = conn.execute(f'SELECT * FROM "{tbl}"').fetchall()
            snapshot.append((tbl, sorted(rows, key=lambda r: repr(r))))
        return snapshot
    finally:
        conn.close()


def build_variant(slime: Path, src: Path, out_dir: Path, extra_args: list[str]) -> tuple[Path, dict]:
    out_dir.mkdir(parents=True, exist_ok=True)
    cmd = [str(slime), "build", str(src), "--target", "native", "--release", "--out", str(out_dir), "--json"] + extra_args
    proc = subprocess.run(cmd, capture_output=True, text=True, check=False)
    if proc.returncode != 0:
        raise RuntimeError(f"build failed ({' '.join(cmd)}):\n{proc.stderr}\n{proc.stdout}")
    report = json.loads(proc.stdout)
    bin_path = Path(report["size"]["artifact"])
    return bin_path, report


def shop_workload(day: int, count: int) -> list[tuple[str, str, bytes]]:
    reqs = []
    # Shop starts with stock=10 on sku=101: issue 10 distinct commits followed by
    # idempotent receipt replays, GET /orders/<id>, GET /state, and GET /health.
    # Day 1 and Day 2 use disjoint order IDs.
    base = 1 if day == 1 else 50001
    for i in range(count):
        oid = base + (i % 10)
        body = json.dumps({"id": oid, "sku": 101, "qty": 1}, separators=(",", ":")).encode()
        reqs.append(("POST", "/checkout", body))
        if i % 4 == 0:
            reqs.append(("GET", f"/orders/{oid}", b""))
        if i % 5 == 0:
            reqs.append(("GET", "/state", b""))
        if i % 7 == 0:
            reqs.append(("GET", "/health", b""))
    return reqs


def order_workload(day: int, count: int) -> list[tuple[str, str, bytes]]:
    reqs = []
    base = 1 if day == 1 else 100000
    for i in range(count):
        rid = str(base + i)
        body = json.dumps({"req_id": rid, "csv": f"{rid},1"}, separators=(",", ":")).encode()
        reqs.append(("POST", "/import", body))
    return reqs


def launch_service(service: str, binary: Path, db: Path, port: int, work: Path, extra_env: dict[str, str]) -> subprocess.Popen:
    env = dict(os.environ)
    env["SLIME_GRANT_NET"] = "loopback"
    env["SLIME_GRANT_DB"] = str(work) + "/"
    env["SLIME_GRANT_FS_ROOT"] = str(work)
    env.update(extra_env)
    if service == "shop":
        cmd = [str(binary), "--db", str(db), "--port", str(port)]
    else:
        cmd = [
            str(binary),
            "--db", str(db),
            "--port", str(port),
            "--fault", "none",
            "--capacity", "64",
            "--max-connections", "128",
            "--timeout-ms", "2000",
        ]
    return subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def process_cpu_ns(pid: int) -> int | None:
    """Samples user+system CPU time in nanoseconds strictly for `pid` without spawning subprocesses."""
    if sys.platform == "linux":
        try:
            stat = Path(f"/proc/{pid}/stat").read_text()
            rest = stat.rsplit(")", 1)[1].split()
            ticks = int(rest[11]) + int(rest[12])
            hz = os.sysconf("SC_CLK_TCK")
            return int(ticks * 1_000_000_000 // hz)
        except Exception:
            return None
    if sys.platform == "darwin":
        try:
            class ProcTaskInfo(ctypes.Structure):
                _fields_ = [
                    ("pti_virtual_size", ctypes.c_uint64),
                    ("pti_resident_size", ctypes.c_uint64),
                    ("pti_total_user", ctypes.c_uint64),
                    ("pti_total_system", ctypes.c_uint64),
                    ("pti_threads_user", ctypes.c_uint64),
                    ("pti_threads_system", ctypes.c_uint64),
                    ("pti_policy", ctypes.c_int32),
                    ("pti_faults", ctypes.c_int32),
                    ("pti_pageins", ctypes.c_int32),
                    ("pti_cow_faults", ctypes.c_int32),
                    ("pti_messages_sent", ctypes.c_int32),
                    ("pti_messages_received", ctypes.c_int32),
                    ("pti_syscalls_mach", ctypes.c_int32),
                    ("pti_syscalls_unix", ctypes.c_int32),
                    ("pti_csw", ctypes.c_int32),
                    ("pti_threadnum", ctypes.c_int32),
                    ("pti_numrunning", ctypes.c_int32),
                    ("pti_priority", ctypes.c_int32),
                ]
            libproc = ctypes.CDLL("/usr/lib/libproc.dylib")
            info = ProcTaskInfo()
            ret = libproc.proc_pidinfo(pid, 4, 0, ctypes.byref(info), ctypes.sizeof(info))
            if ret != ctypes.sizeof(info):
                return None
            class MachTimebaseInfo(ctypes.Structure):
                _fields_ = [("numer", ctypes.c_uint32), ("denom", ctypes.c_uint32)]
            libc = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
            tb = MachTimebaseInfo()
            libc.mach_timebase_info(ctypes.byref(tb))
            raw = int(info.pti_total_user) + int(info.pti_total_system)
            return raw * tb.numer // tb.denom
        except Exception:
            return None
    return None


def run_sequence(service: str, binary: Path, work: Path, reqs: list[tuple[str, str, bytes]], tag: str, extra_env: dict[str, str] | None = None) -> dict:
    port = pick_port()
    db = work / f"{service}_{tag}.sqlite"
    proc = launch_service(service, binary, db, port, work, extra_env or {})
    latencies = []
    responses = []
    cpu_before = None
    cpu_after = None
    try:
        wait_port(port, proc)
        # Warm 3 health probes excluded from both wall and CPU request windows.
        for _ in range(3):
            http_req(port, "GET", "/health")
        cpu_before = process_cpu_ns(proc.pid)
        t_start = time.perf_counter_ns()
        for method, path, body in reqs:
            r0 = time.perf_counter_ns()
            st, data = http_req(port, method, path, body)
            latencies.append(time.perf_counter_ns() - r0)
            responses.append((st, data.decode("utf-8", errors="replace")))
        elapsed_ns = time.perf_counter_ns() - t_start
        cpu_after = process_cpu_ns(proc.pid)
    finally:
        stop_server(proc)
    cpu_us = (
        (cpu_after - cpu_before) / 1000.0
        if cpu_before is not None and cpu_after is not None and cpu_after >= cpu_before
        else 0.0
    )
    db_snap = dump_sqlite(db)
    s_lat = sorted(latencies)
    p50_ms = s_lat[math.ceil(len(s_lat) * 0.50) - 1] / 1_000_000.0
    p95_ms = s_lat[math.ceil(len(s_lat) * 0.95) - 1] / 1_000_000.0
    p99_ms = s_lat[math.ceil(len(s_lat) * 0.99) - 1] / 1_000_000.0
    rps = len(reqs) / (elapsed_ns / 1_000_000_000.0)
    return {
        "responses": responses,
        "db": db_snap,
        "elapsed_ms": elapsed_ns / 1_000_000.0,
        "rps": rps,
        "p50_ms": p50_ms,
        "p95_ms": p95_ms,
        "p99_ms": p99_ms,
        "cpu_us_per_req": cpu_us / len(reqs),
        "samples": len(reqs),
    }


def pct_faster(base_val: float, tuned_val: float) -> float:
    return (base_val - tuned_val) / base_val * 100.0 if base_val > 0 else 0.0


def evaluate_service(repo: Path, slime: Path, service: str, work: Path, day1_n: int, day2_n: int, rounds: int) -> dict:
    src = (
        repo / "apps/slime_shop/server/main.slime"
        if service == "shop"
        else repo / "apps/order_service/slime_native/src/main.slime"
    )
    base_bin, base_rep = build_variant(slime, src, work / f"{service}_base", [])
    gen_bin, _ = build_variant(slime, src, work / f"{service}_gen", ["--pgo-generate"])

    d1_reqs = shop_workload(1, day1_n) if service == "shop" else order_workload(1, day1_n)
    d2_reqs = shop_workload(2, day2_n) if service == "shop" else order_workload(2, day2_n)
    pgo_path = work / f"{service}_day1.pgo"
    profraw_path = work / f"{service}_day1.profraw"
    profdata_path = work / f"{service}_day1.pgo.profdata"

    run_sequence(
        service,
        gen_bin,
        work,
        d1_reqs,
        "train",
        {"SLIME_PGO_OUT": str(pgo_path), "LLVM_PROFILE_FILE": str(profraw_path)},
    )
    if not pgo_path.is_file():
        raise RuntimeError(f"{service}: instrumented run did not write {pgo_path}")

    c_pgo_status = "none"
    profdata_tool = find_llvm_profdata()
    if profraw_path.is_file() and profraw_path.stat().st_size > 0:
        if profdata_tool:
            merge = subprocess.run(
                [profdata_tool, "merge", "-o", str(profdata_path), str(profraw_path)],
                capture_output=True,
                text=True,
                check=False,
            )
            if merge.returncode == 0 and profdata_path.is_file():
                c_pgo_status = "applied"
            else:
                c_pgo_status = f"merge_failed:{merge.returncode}"
        else:
            c_pgo_status = "missing_llvm_profdata"
    elif profdata_tool is None:
        c_pgo_status = "missing_profraw_and_tool"

    tuned_bin, tuned_rep = build_variant(slime, src, work / f"{service}_tuned", ["--pgo-use", str(pgo_path)])

    base_metrics = []
    tuned_metrics = []
    for r in range(rounds):
        order = [("base", base_bin), ("tuned", tuned_bin)] if r % 2 == 0 else [("tuned", tuned_bin), ("base", base_bin)]
        pair = {}
        for label, bpath in order:
            res = run_sequence(service, bpath, work, d2_reqs, f"r{r}_{label}")
            pair[label] = res
        assert pair["base"]["responses"] == pair["tuned"]["responses"], (
            f"{service} round {r}: Day-2 HTTP response mismatch between baseline and tuned build!"
        )
        assert pair["base"]["db"] == pair["tuned"]["db"], (
            f"{service} round {r}: Day-2 SQLite final state mismatch between baseline and tuned build!"
        )
        base_metrics.append(pair["base"])
        tuned_metrics.append(pair["tuned"])

    def med(items: list[dict], key: str) -> float:
        vals = sorted(x[key] for x in items)
        return vals[len(vals) // 2]

    b_ms = med(base_metrics, "elapsed_ms")
    t_ms = med(tuned_metrics, "elapsed_ms")
    b_cpu = med(base_metrics, "cpu_us_per_req")
    t_cpu = med(tuned_metrics, "cpu_us_per_req")
    b_p50 = med(base_metrics, "p50_ms")
    t_p50 = med(tuned_metrics, "p50_ms")
    b_rps = med(base_metrics, "rps")
    t_rps = med(tuned_metrics, "rps")
    return {
        "service": service,
        "base_sha256": sha256_file(base_bin),
        "base_bytes": base_rep["raw_bytes"],
        "tuned_sha256": sha256_file(tuned_bin),
        "tuned_bytes": tuned_rep["raw_bytes"],
        "size_delta_pct": round((tuned_rep["raw_bytes"] - base_rep["raw_bytes"]) / base_rep["raw_bytes"] * 100.0 if base_rep["raw_bytes"] else 0.0, 2),
        "pgo_sha256": tuned_rep.get("pgo_sha256", sha256_file(pgo_path)),
        "c_pgo_profdata": c_pgo_status,
        "day1_requests": len(d1_reqs),
        "day2_requests": len(d2_reqs),
        "day2_all_answers_identical": True,
        "rounds": rounds,
        "baseline": {"elapsed_ms": round(b_ms, 3), "rps": round(b_rps, 2), "p50_ms": round(b_p50, 3), "cpu_us_per_req": round(b_cpu, 2)},
        "tuned": {"elapsed_ms": round(t_ms, 3), "rps": round(t_rps, 2), "p50_ms": round(t_p50, 3), "cpu_us_per_req": round(t_cpu, 2)},
        "wall_faster_pct": round(pct_faster(b_ms, t_ms), 2),
        "cpu_faster_pct": round(pct_faster(b_cpu, t_cpu), 2),
        "rps_gain_pct": round((t_rps - b_rps) / b_rps * 100.0 if b_rps > 0 else 0.0, 2),
    }


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--day1-count", type=int, default=120)
    parser.add_argument("--day2-count", type=int, default=120)
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--out", type=Path, default=None)
    args = parser.parse_args()

    repo = Path(__file__).resolve().parents[2]
    work = Path(tempfile.mkdtemp(prefix="slime_v04_proof_"))
    try:
        results = [
            evaluate_service(repo, args.slime.resolve(), svc, work, args.day1_count, args.day2_count, args.rounds)
            for svc in ("shop", "order_service")
        ]
        report = {
            "compiler_commit": git_rev(repo),
            "platform": platform.platform(),
            "python": platform.python_version(),
            "sqlite": sqlite3.sqlite_version,
            "slime_sha256": sha256_file(args.slime.resolve()),
            "results": results,
        }
        rendered = json.dumps(report, indent=2)
        if args.out:
            args.out.write_text(rendered + "\n")
        print(rendered)
        return 0
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
