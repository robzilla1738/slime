#!/usr/bin/env python3
"""Reproducible interleaved paired Shop benchmark: Slime Native vs Rust Native vs Python ref.

Measures:
  - Cold and single-line-edit warm build times (in isolated temp copies)
  - Binary footprint (raw, stripped, gzip-9, SHA-256, linked system libraries)
  - Cold process launch -> first durable WAL+FULL commit (default: 100 interleaved pairs)
  - Warm durable commits & warm idempotent retries (default: 1,000 interleaved pairs)
  - Concurrent throughput, p50/p95/p99 latency, peak RSS, and open FDs at 1, 4, 16, 32 clients
    (retrying the 10 committed orders on the fixed OPENING_STOCK=10 fixture with zero 409/errors)
  - Paired differences with deterministic 95% bootstrap and Student-t confidence intervals
"""

import argparse
import concurrent.futures
import gzip
import hashlib
import json
import math
import os
import platform
import random
import shutil
import sqlite3
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO_ROOT / "bench" / "v007" / "shop"))

from http_client import send_request  # noqa: E402
from launcher import ServerSpec, launch_server  # noqa: E402
from model import LedgerModel, OPENING_STOCK, inspect_db  # noqa: E402

CONCURRENCY_LADDER = (1, 4, 16, 32)
BOOTSTRAP_ITERS = 2000
BOOTSTRAP_SEED = 20261227


def _order(order_id: int, qty: int = 1) -> dict:
    return {"id": order_id, "sku": 101, "qty": qty}


def _pct(sorted_vals: list[float], pct: float) -> float:
    idx = max(0, math.ceil(len(sorted_vals) * pct / 100.0) - 1)
    return sorted_vals[idx]


def _summarize_ms(samples_ns: list[int]) -> dict:
    vals = sorted(ns / 1_000_000.0 for ns in samples_ns)
    return {
        "samples": len(vals),
        "mean_ms": round(statistics.fmean(vals), 4),
        "p50_ms": round(_pct(vals, 50), 4),
        "p95_ms": round(_pct(vals, 95), 4),
        "p99_ms": round(_pct(vals, 99), 4),
        "max_ms": round(vals[-1], 4),
    }


def _t_critical_95(df: int) -> float:
    table = {
        1: 12.706, 2: 4.303, 3: 3.182, 4: 2.776, 5: 2.571, 6: 2.447, 7: 2.365,
        8: 2.306, 9: 2.262, 10: 2.228, 12: 2.179, 15: 2.131, 20: 2.086, 25: 2.060,
        30: 2.042, 40: 2.021, 60: 2.000, 120: 1.980,
    }
    if df in table:
        return table[df]
    for k in sorted(table):
        if df < k:
            return table[k]
    return 1.960


def _paired_stats(a: list[float], b: list[float], unit: str, seed_offset: int) -> dict:
    if len(a) != len(b) or not a:
        return {"n": 0, "unit": unit, "error": "mismatched_or_empty_pairs"}
    diffs = [x - y for x, y in zip(a, b)]
    n = len(diffs)
    mean_a = statistics.fmean(a)
    mean_b = statistics.fmean(b)
    mean_d = statistics.fmean(diffs)
    med_d = statistics.median(diffs)
    ratio = (mean_a / mean_b) if mean_b != 0 else None

    t_ci = None
    boot_ci = None
    if n >= 2:
        sd = statistics.stdev(diffs)
        se = sd / math.sqrt(n)
        half = _t_critical_95(n - 1) * se
        t_ci = [round(mean_d - half, 4), round(mean_d + half, 4)]

        rng = random.Random(BOOTSTRAP_SEED + seed_offset)
        means = sorted(statistics.fmean(rng.choices(diffs, k=n)) for _ in range(BOOTSTRAP_ITERS))
        lo = means[int(0.025 * BOOTSTRAP_ITERS)]
        hi = means[min(BOOTSTRAP_ITERS - 1, int(0.975 * BOOTSTRAP_ITERS))]
        boot_ci = [round(lo, 4), round(hi, 4)]

    return {
        "n": n,
        "unit": unit,
        "a_mean": round(mean_a, 4),
        "b_mean": round(mean_b, 4),
        "mean_diff_a_minus_b": round(mean_d, 4),
        "median_diff_a_minus_b": round(med_d, 4),
        "ratio_a_over_b": round(ratio, 4) if ratio is not None else None,
        "t_ci_95": t_ci,
        "bootstrap_ci_95": boot_ci,
    }


def _process_tree_rss_bytes(root_pid: int) -> int:
    proc = subprocess.run(["ps", "-axo", "pid=,ppid=,rss="], capture_output=True, text=True, check=False)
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


def _open_fd_count(pid: int) -> int:
    proc_fd = Path(f"/proc/{pid}/fd")
    if proc_fd.is_dir():
        try:
            return len(list(proc_fd.iterdir()))
        except OSError:
            return -1
    proc = subprocess.run(["lsof", "-n", "-P", "-p", str(pid)], capture_output=True, text=True, check=False)
    if proc.returncode != 0:
        return -1
    return max(0, len(proc.stdout.strip().splitlines()) - 1)


def _inventory_binary(path: Path, work: Path, extra_note: str | None = None) -> dict:
    raw = path.read_bytes()
    gzip_raw = len(gzip.compress(raw, compresslevel=9))
    stripped_raw = len(raw)
    stripped_gzip = gzip_raw
    strip_bin = "/usr/bin/strip" if Path("/usr/bin/strip").is_file() else shutil.which("strip")
    stripped = False
    if strip_bin:
        copy = work / f"stripped_{path.name}_{abs(hash(str(path)))}"
        shutil.copy2(path, copy)
        cmd = [strip_bin, "-x", str(copy)] if platform.system() == "Darwin" else [strip_bin, str(copy)]
        if subprocess.run(cmd, capture_output=True, check=False).returncode == 0:
            sdata = copy.read_bytes()
            stripped_raw = len(sdata)
            stripped_gzip = len(gzip.compress(sdata, compresslevel=9))
            stripped = True
    lib_cmd = ["otool", "-L", str(path)] if platform.system() == "Darwin" else ["ldd", str(path)]
    out = subprocess.run(lib_cmd, capture_output=True, text=True, check=False)
    libs: list[str] = []
    if out.returncode == 0:
        lines = out.stdout.splitlines()
        libs = [ln.strip() for ln in (lines[1:] if platform.system() == "Darwin" else lines) if ln.strip()]
    info = {
        "path": str(path),
        "sha256": hashlib.sha256(raw).hexdigest(),
        "raw_bytes": len(raw),
        "raw_gzip9_bytes": gzip_raw,
        "stripped": stripped,
        "stripped_raw_bytes": stripped_raw,
        "stripped_gzip9_bytes": stripped_gzip,
        "linked_libraries": libs,
    }
    if extra_note:
        info["note"] = extra_note
    return info


def _time_cmd(cmd: list[str], env: dict[str, str], cwd: Path) -> float:
    t0 = time.perf_counter()
    res = subprocess.run(cmd, env=env, cwd=cwd, capture_output=True, text=True, check=False)
    dt = time.perf_counter() - t0
    if res.returncode != 0:
        raise RuntimeError(f"build failed ({res.returncode}): {' '.join(cmd)}\n{res.stdout}\n{res.stderr}")
    return round(dt * 1000.0, 2)


def _measure_builds(work: Path, slime_compiler: Path | None) -> dict:
    builds: dict[str, dict | str] = {}
    env = dict(os.environ)

    rust_src = work / "build_rust_shop"
    shutil.copytree(REPO_ROOT / "bench" / "v007" / "rust_shop", rust_src)
    rust_out = work / "build_rust_shop_out"
    cold_ms = _time_cmd(["bash", str(rust_src / "build.sh"), str(rust_out)], env, rust_src)
    with open(rust_src / "src" / "main.rs", "a", encoding="utf-8") as fh:
        fh.write("\n// warm edit probe\n")
    warm_ms = _time_cmd(["bash", str(rust_src / "build.sh"), str(rust_out)], env, rust_src)
    builds["rust_shop"] = {"cold_ms": cold_ms, "warm_single_line_edit_ms": warm_ms}

    if slime_compiler and slime_compiler.is_file():
        slime_src = work / "build_slime_shop"
        slime_src.mkdir(parents=True, exist_ok=True)
        main_slime = slime_src / "main.slime"
        shutil.copy2(REPO_ROOT / "apps" / "slime_shop" / "server" / "main.slime", main_slime)
        slime_out = work / "build_slime_shop_out"
        slime_out.mkdir(parents=True, exist_ok=True)
        cmd = [str(slime_compiler), "build", str(main_slime), "--backend", "native", "--release", "-o", str(slime_out)]
        s_cold_ms = _time_cmd(cmd, env, slime_src)
        with open(main_slime, "a", encoding="utf-8") as fh:
            fh.write("\n// warm edit probe\n")
        s_warm_ms = _time_cmd(cmd, env, slime_src)
        builds["slime_shop"] = {"cold_ms": s_cold_ms, "warm_single_line_edit_ms": s_warm_ms}
    else:
        builds["slime_shop"] = "unmeasured (no --slime-compiler)"

    return builds


def _host_info(slime_compiler: Path | None) -> dict:
    def _ver(cmd: list[str]) -> str | None:
        try:
            r = subprocess.run(cmd, capture_output=True, text=True, check=False)
            return r.stdout.strip().splitlines()[0] if r.returncode == 0 and r.stdout.strip() else None
        except OSError:
            return None

    git_sha = _ver(["git", "-C", str(REPO_ROOT), "rev-parse", "--short=12", "HEAD"])
    cpu_brand = _ver(["sysctl", "-n", "machdep.cpu.brand_string"]) if platform.system() == "Darwin" else None
    mem_bytes = _ver(["sysctl", "-n", "hw.memsize"]) if platform.system() == "Darwin" else None
    return {
        "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "git_sha": git_sha,
        "platform": platform.platform(),
        "machine": platform.machine(),
        "cpu_count": os.cpu_count(),
        "cpu_brand": cpu_brand,
        "mem_bytes": int(mem_bytes) if mem_bytes and mem_bytes.isdigit() else None,
        "load_avg": [round(x, 3) for x in os.getloadavg()],
        "python": platform.python_version(),
        "sqlite": sqlite3.sqlite_version,
        "rustc": _ver(["rustc", "--version"]),
        "slime": _ver([str(slime_compiler), "--version"]) if slime_compiler and slime_compiler.is_file() else None,
    }


def _make_slime_spec(binary: Path) -> ServerSpec:
    return ServerSpec.from_command(
        f"env SLIME_GRANT_NET=loopback SLIME_GRANT_DB={{db}} {binary} --db {{db}} --port {{port}} --timeout {{timeout}}"
    )


def _make_rust_spec(binary: Path) -> ServerSpec:
    return ServerSpec.from_command(f"{binary} --db {{db}} --port {{port}} --timeout {{timeout}}")


def _run_launch_and_warm_pairs(
    impls: list[tuple[str, ServerSpec]],
    launches: int,
    warm_pairs: int,
    work: Path,
) -> dict[str, dict[str, list[int]]]:
    data = {name: {"cold_launch": [], "warm_commit": [], "warm_retry": []} for name, _ in impls}
    total_rounds = max(launches, math.ceil(warm_pairs / (OPENING_STOCK - 1)))
    for round_idx in range(total_rounds):
        order = impls[round_idx % len(impls) :] + impls[: round_idx % len(impls)]
        for name, spec in order:
            db = work / f"seq_{round_idx}_{name}.db"
            expected = LedgerModel()
            t_launch = time.perf_counter_ns()
            with launch_server(spec, db) as server:
                first_body = _order(1, 1)
                first_exp = expected.post(first_body)
                first_res = send_request(server.port, first_body)
                first_ns = time.perf_counter_ns() - t_launch
                if first_res != first_exp:
                    raise AssertionError(f"{name} round {round_idx} cold commit mismatch: {first_res!r} != {first_exp!r}")
                if round_idx < launches:
                    data[name]["cold_launch"].append(first_ns)

                for req_id in range(2, OPENING_STOCK + 1):
                    body = _order(req_id, 1)
                    exp = expected.post(body)
                    t0 = time.perf_counter_ns()
                    res = send_request(server.port, body)
                    dt = time.perf_counter_ns() - t0
                    if res != exp:
                        raise AssertionError(f"{name} round {round_idx} warm commit {req_id} mismatch: {res!r} != {exp!r}")
                    if len(data[name]["warm_commit"]) < warm_pairs:
                        data[name]["warm_commit"].append(dt)

                for req_id in range(1, OPENING_STOCK + 1):
                    body = _order(req_id, 1)
                    exp = expected.post(body)
                    t0 = time.perf_counter_ns()
                    res = send_request(server.port, body)
                    dt = time.perf_counter_ns() - t0
                    if res != exp:
                        raise AssertionError(f"{name} round {round_idx} warm retry {req_id} mismatch: {res!r} != {exp!r}")
                    if len(data[name]["warm_retry"]) < warm_pairs:
                        data[name]["warm_retry"].append(dt)
            expected.check(db)
    return data


def _run_concurrent_cell(
    name: str,
    spec: ServerSpec,
    concurrency: int,
    trial: int,
    order_idx: int,
    warmup_s: float,
    duration_s: float,
    work: Path,
) -> dict:
    db = work / f"conc_{trial}_{concurrency}_{name}.db"
    expected = LedgerModel()
    orders = [_order(i, 1) for i in range(1, OPENING_STOCK + 1)]
    expected_replies = [expected.post(body) for body in orders]

    with launch_server(spec, db) as server:
        # Commit all 10 opening-stock orders so concurrent steady-state tests durable 201 retries.
        for body, exp in zip(orders, expected_replies):
            res = send_request(server.port, body)
            if res != exp:
                raise AssertionError(f"{name} seed order mismatch: {res!r} != {exp!r}")

        def drive(seconds: float) -> tuple[int, int, list[int], float]:
            end_at = time.perf_counter() + seconds
            seq_lock = threading.Lock()
            seq = 0
            completed = 0
            errors = 0
            latencies: list[int] = []

            def worker() -> tuple[int, int, list[int], dict[str, int]]:
                nonlocal seq
                local_ok = 0
                local_err = 0
                local_lat: list[int] = []
                local_reasons: dict[str, int] = {}
                while time.perf_counter() < end_at:
                    with seq_lock:
                        idx = seq % OPENING_STOCK
                        seq += 1
                    body = orders[idx]
                    exp = expected_replies[idx]
                    t0 = time.perf_counter_ns()
                    try:
                        res = send_request(server.port, body)
                        if res != exp:
                            local_err += 1
                            reason = f"status_{res[0]}" if res[0] != exp[0] else "body_mismatch"
                            local_reasons[reason] = local_reasons.get(reason, 0) + 1
                        else:
                            local_ok += 1
                    except OSError as exc:
                        local_err += 1
                        reason = type(exc).__name__
                        local_reasons[reason] = local_reasons.get(reason, 0) + 1
                    local_lat.append(time.perf_counter_ns() - t0)
                return local_ok, local_err, local_lat, local_reasons

            t_start = time.perf_counter()
            reasons: dict[str, int] = {}
            with concurrent.futures.ThreadPoolExecutor(max_workers=concurrency) as pool:
                for ok, err, lats, local_reasons in pool.map(lambda _: worker(), range(concurrency)):
                    completed += ok
                    errors += err
                    latencies.extend(lats)
                    for k, v in local_reasons.items():
                        reasons[k] = reasons.get(k, 0) + v
            elapsed = time.perf_counter() - t_start
            return completed, errors, latencies, elapsed, reasons

        drive(warmup_s)

        stop_evt = threading.Event()
        peak_rss = _process_tree_rss_bytes(server.proc.pid)
        max_fds = _open_fd_count(server.proc.pid)

        def sampler() -> None:
            nonlocal peak_rss, max_fds
            while not stop_evt.is_set():
                r = _process_tree_rss_bytes(server.proc.pid)
                if r > peak_rss:
                    peak_rss = r
                f = _open_fd_count(server.proc.pid)
                if f > max_fds:
                    max_fds = f
                time.sleep(0.2)

        sampler_t = threading.Thread(target=sampler, daemon=True)
        sampler_t.start()
        try:
            completed, errors, latencies, elapsed, error_reasons = drive(duration_s)
        finally:
            stop_evt.set()
            sampler_t.join(timeout=2)

    inspect_db(db, expected.receipts)
    if errors != 0:
        raise AssertionError(
            f"{name} c={concurrency} trial={trial}: {errors} unexpected errors {error_reasons}"
        )
    stats = _summarize_ms(latencies)
    return {
        "impl": name,
        "concurrency": concurrency,
        "trial": trial,
        "order": order_idx,
        "elapsed_s": round(elapsed, 4),
        "completed": completed,
        "unexpected_errors": errors,
        "req_per_sec": round(completed / elapsed, 2),
        **stats,
        "peak_rss_bytes": peak_rss,
        "peak_rss_mib": round(peak_rss / (1024 * 1024), 3),
        "max_fds": max_fds,
    }


def _summarize_comparisons(
    impl_names: list[str],
    seq_data: dict[str, dict[str, list[int]]],
    conc_rows: list[dict],
) -> dict:
    comparisons: dict[str, dict] = {}
    if "slime_shop" not in impl_names:
        return comparisons
    for other in impl_names:
        if other == "slime_shop":
            continue
        key = f"slime_shop_minus_{other}"
        seq_cmp = {}
        for idx, phase in enumerate(("cold_launch", "warm_commit", "warm_retry")):
            a = [ns / 1_000_000.0 for ns in seq_data["slime_shop"][phase]]
            b = [ns / 1_000_000.0 for ns in seq_data[other][phase]]
            seq_cmp[phase] = _paired_stats(a, b, "ms", idx * 10)

        conc_cmp = {}
        levels = sorted({r["concurrency"] for r in conc_rows})
        for c in levels:
            a_rows = sorted((r for r in conc_rows if r["impl"] == "slime_shop" and r["concurrency"] == c), key=lambda r: r["trial"])
            b_rows = sorted((r for r in conc_rows if r["impl"] == other and r["concurrency"] == c), key=lambda r: r["trial"])
            conc_cmp[str(c)] = {
                "req_per_sec": _paired_stats([r["req_per_sec"] for r in a_rows], [r["req_per_sec"] for r in b_rows], "req/s", c + 100),
                "p50_ms": _paired_stats([r["p50_ms"] for r in a_rows], [r["p50_ms"] for r in b_rows], "ms", c + 200),
                "p95_ms": _paired_stats([r["p95_ms"] for r in a_rows], [r["p95_ms"] for r in b_rows], "ms", c + 300),
                "p99_ms": _paired_stats([r["p99_ms"] for r in a_rows], [r["p99_ms"] for r in b_rows], "ms", c + 400),
                "peak_rss_mib": _paired_stats([r["peak_rss_mib"] for r in a_rows], [r["peak_rss_mib"] for r in b_rows], "MiB", c + 500),
            }
        comparisons[key] = {"fresh_durable_commits": seq_cmp, "concurrent_receipt_retries": conc_cmp}
    return comparisons


def main() -> None:
    if not __debug__:
        raise RuntimeError("benchmark requires Python assertions enabled")
    parser = argparse.ArgumentParser(description="Interleaved paired Shop benchmark (Slime vs Rust vs Python ref)")
    parser.add_argument("--slime-bin", type=Path, required=True, help="Path to standalone slime_shop binary")
    parser.add_argument("--rust-bin", type=Path, required=True, help="Path to standalone rust_shop binary")
    parser.add_argument("--python-shop-so", type=Path, help="Optional path to shop.so for Python reference")
    parser.add_argument("--slime-compiler", type=Path, help="Path to slime compiler CLI for build timing")
    parser.add_argument("--launches", type=int, default=100)
    parser.add_argument("--warm-pairs", type=int, default=1000)
    parser.add_argument("--trials", type=int, default=5)
    parser.add_argument("--conc-warmup-s", type=float, default=5.0)
    parser.add_argument("--conc-duration-s", type=float, default=30.0)
    parser.add_argument("--ladder", default="1,4,16,32")
    parser.add_argument("--skip-builds", action="store_true")
    parser.add_argument("--quick", action="store_true", help="Fast smoke profile")
    parser.add_argument("--out", type=Path, default=Path("target/v007-paired/shop_paired.json"))
    args = parser.parse_args()

    if args.quick:
        args.launches = 5
        args.warm_pairs = 18
        args.trials = 1
        args.conc_warmup_s = 0.5
        args.conc_duration_s = 1.0
        args.ladder = "1,4"

    ladder = [int(x) for x in args.ladder.split(",") if x.strip()]
    slime_bin = args.slime_bin.resolve()
    rust_bin = args.rust_bin.resolve()
    if not slime_bin.is_file():
        parser.error(f"missing --slime-bin: {slime_bin}")
    if not rust_bin.is_file():
        parser.error(f"missing --rust-bin: {rust_bin}")

    impls: list[tuple[str, ServerSpec]] = [
        ("slime_shop", _make_slime_spec(slime_bin)),
        ("rust_shop", _make_rust_spec(rust_bin)),
    ]
    py_so = args.python_shop_so.resolve() if args.python_shop_so else None
    if py_so is not None:
        if not py_so.is_file():
            parser.error(f"missing --python-shop-so: {py_so}")
        impls.append(("python_ref", ServerSpec.python_reference(py_so)))

    work = Path(tempfile.mkdtemp(prefix="v007-shop-paired-"))
    out_path = args.out.resolve()
    if out_path.is_relative_to(work):
        parser.error("--out must point outside the auto-cleaned temp workdir")
    out_path.parent.mkdir(parents=True, exist_ok=True)
    slime_compiler = args.slime_compiler.resolve() if args.slime_compiler else None
    try:
        builds = "skipped" if args.skip_builds else _measure_builds(work, slime_compiler)
        footprint = {
            "slime_shop": _inventory_binary(slime_bin, work),
            "rust_shop": _inventory_binary(rust_bin, work),
            "python_ref": (
                _inventory_binary(
                    py_so,
                    work,
                    extra_note="shop.so only; Python interpreter binary/RSS excluded from artifact bytes.",
                )
                if py_so
                else "unmeasured (no --python-shop-so)"
            ),
        }
        artifacts_sha256 = {
            "slime_shop": footprint["slime_shop"]["sha256"],
            "rust_shop": footprint["rust_shop"]["sha256"],
            **({"python_shop_so": footprint["python_ref"]["sha256"]} if py_so else {}),
            **(
                {"slime_cli": hashlib.sha256(slime_compiler.read_bytes()).hexdigest()}
                if slime_compiler and slime_compiler.is_file()
                else {}
            ),
        }
        seq_data = _run_launch_and_warm_pairs(impls, args.launches, args.warm_pairs, work)
        seq_summary = {
            name: {phase: _summarize_ms(samples) for phase, samples in phases.items()}
            for name, phases in seq_data.items()
        }

        conc_rows: list[dict] = []
        for trial in range(args.trials):
            for c_idx, concurrency in enumerate(ladder):
                rot = (c_idx + trial) % len(impls)
                ordered = impls[rot:] + impls[:rot]
                for o_idx, (name, spec) in enumerate(ordered):
                    row = _run_concurrent_cell(
                        name, spec, concurrency, trial, o_idx, args.conc_warmup_s, args.conc_duration_s, work
                    )
                    conc_rows.append(row)
                    print(json.dumps(row), flush=True)

        impl_names = [name for name, _ in impls]
        comparisons = _summarize_comparisons(impl_names, seq_data, conc_rows)
        all_errors = sum(r["unexpected_errors"] for r in conc_rows)
        verdict = "pass" if all_errors == 0 and bool(conc_rows) else "fail"

        report = {
            "schema_version": 2,
            "workload": "Shop_paired",
            "host": _host_info(slime_compiler),
            "artifacts_sha256": artifacts_sha256,
            "config": {
                "storage": "sqlite_wal_synchronous_full",
                "launches": args.launches,
                "warm_pairs": args.warm_pairs,
                "trials": args.trials,
                "ladder": ladder,
                "conc_warmup_s": args.conc_warmup_s,
                "conc_duration_s": args.conc_duration_s,
                "architecture": {
                    "slime_shop": "serial accept loop, persistent WAL+synchronous=FULL SQLite handle",
                    "rust_shop": "thread per admitted connection (max 64), Arc<Mutex<Store>> persistent WAL+synchronous=FULL SQLite handle",
                },
                "concurrent_workload": "concurrent_receipt_retries",
                "concurrent_workload_note": "Distinct from fresh_durable_commits (cold_launch + warm_commit). Fixed OPENING_STOCK=10 fixture seeded with orders 1..10; concurrent steady-state measures durable idempotent 201 receipt retries with full receipt byte checks.",
                "bootstrap_iters": BOOTSTRAP_ITERS,
                "bootstrap_seed": BOOTSTRAP_SEED,
                "quick": args.quick,
                "out_path": str(out_path),
            },
            "builds": builds,
            "footprint": footprint,
            "fresh_durable_commits_summary": seq_summary,
            "concurrent_receipt_retries": conc_rows,
            "paired_comparisons": comparisons,
            "verdict": verdict,
            "passed": verdict == "pass",
            "samples_ns": seq_data,
        }
        out_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(json.dumps({"verdict": verdict, "fresh_durable_commits_summary": seq_summary, "paired_comparisons": comparisons}, indent=2))
        print(f"report: {out_path}")
        if verdict != "pass":
            sys.exit(1)
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
