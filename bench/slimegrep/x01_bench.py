"""X01 metrics for slimegrep: artifact bytes, cold launch, paired throughput, multi-GB streaming RSS."""
import argparse
import datetime
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
from shutil import which
from statistics import median
import subprocess
import sys
import tempfile
import threading
import time


def read_proc_rss_kib(pid):
    status = Path(f"/proc/{pid}/status")
    if not status.exists():
        return None, None
    rss = hwm = None
    for line in status.read_text().splitlines():
        if line.startswith("VmRSS:"):
            rss = int(line.split()[1])
        elif line.startswith("VmHWM:"):
            hwm = int(line.split()[1])
    return rss, hwm


def ldd_info(binary):
    ldd = which("ldd")
    if not ldd:
        return []
    out = subprocess.check_output([ldd, str(binary)], text=True, stderr=subprocess.STDOUT)
    return [line.strip() for line in out.splitlines() if line.strip()]


def cold_launch(binary, runs=100):
    times_ns = []
    maxrss_kib = 0
    for _ in range(runs):
        t0 = time.perf_counter_ns()
        proc = subprocess.Popen([str(binary), "-q", "never", "-"], stdin=subprocess.DEVNULL,
                                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        _, status, ru = os.wait4(proc.pid, 0)
        elapsed = time.perf_counter_ns() - t0
        if os.WEXITSTATUS(status) != 1:
            raise RuntimeError(f"unexpected cold launch exit {status}")
        times_ns.append(elapsed)
        maxrss_kib = max(maxrss_kib, ru.ru_maxrss)
    ordered = sorted(times_ns)
    p95 = ordered[min(len(ordered) - 1, int(0.95 * len(ordered)))]
    return {
        "runs": runs,
        "median_ms": median(times_ns) / 1e6,
        "p95_ms": p95 / 1e6,
        "min_ms": ordered[0] / 1e6,
        "max_ms": ordered[-1] / 1e6,
        "maxrss_kib": maxrss_kib,
    }


def stream_multigb(binary, args, stream_bytes):
    block = (
        b"2026-12-30T10:00:00Z INFO svc-03 req=1001 ms=120 path=/api/v1/items\n" * 63
        + b"2026-12-30T10:00:01Z WARN svc-12 req=1002 ms=945 path=/api/v1/orders\n"
    ) * 16
    block_len = len(block)
    total_blocks = max(1, (stream_bytes + block_len - 1) // block_len)
    actual_bytes = total_blocks * block_len
    proc = subprocess.Popen(
        [str(binary), *args, "-"],
        stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
    )
    checkpoints = []
    sent = [0]
    err_holder = [None]
    stop_sample = threading.Event()

    def sampler():
        next_mark = 256 * 1024 * 1024
        while not stop_sample.is_set():
            cur = sent[0]
            if cur >= next_mark:
                rss, hwm = read_proc_rss_kib(proc.pid)
                checkpoints.append({"bytes": cur, "vm_rss_kib": rss, "vm_hwm_kib": hwm})
                next_mark += 256 * 1024 * 1024
            time.sleep(0.01)

    t = threading.Thread(target=sampler, daemon=True)
    t0 = time.perf_counter_ns()
    t.start()
    try:
        for _ in range(total_blocks):
            proc.stdin.write(block)
            sent[0] += block_len
        proc.stdin.close()
    except Exception as exc:
        err_holder[0] = exc
    rss_end, hwm_end = read_proc_rss_kib(proc.pid)
    stop_sample.set()
    t.join(timeout=5)
    stderr = proc.stderr.read()
    _, status, ru = os.wait4(proc.pid, 0)
    elapsed_s = (time.perf_counter_ns() - t0) / 1e9
    if err_holder[0] is not None or os.WEXITSTATUS(status) != 0:
        raise RuntimeError(f"stream failed: status={status} err={err_holder[0]} stderr={stderr!r}")
    rss_vals = [c["vm_rss_kib"] for c in checkpoints if c["vm_rss_kib"] is not None]
    delta_kib = (max(rss_vals) - min(rss_vals)) if len(rss_vals) >= 2 else 0
    return {
        "args": args,
        "input_bytes": actual_bytes,
        "elapsed_s": elapsed_s,
        "throughput_mib_s": (actual_bytes / (1024 * 1024)) / elapsed_s,
        "maxrss_kib": ru.ru_maxrss,
        "end_vm_rss_kib": rss_end,
        "end_vm_hwm_kib": hwm_end,
        "rss_growth_after_256mib_kib": delta_kib,
        "hwm_to_input_ratio": ((hwm_end * 1024) / actual_bytes) if hwm_end else None,
        "checkpoints": checkpoints,
    }


def paired_file_bench(binary, ref_bin, ref_name, ref_args, args, corpus_path, runs=10):
    def run_once(cmd):
        t0 = time.perf_counter_ns()
        p = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        out, err = p.communicate()
        elapsed = time.perf_counter_ns() - t0
        if p.returncode != 0:
            raise RuntimeError(f"{cmd} failed ({p.returncode}): {err!r}")
        return elapsed, out

    _, exp = run_once([str(ref_bin), *ref_args, str(corpus_path)])
    _, got = run_once([str(binary), *args, str(corpus_path)])
    if got != exp:
        raise AssertionError(f"parity mismatch: got {len(got)} B vs {ref_name} {len(exp)} B")
    size_mib = corpus_path.stat().st_size / (1024 * 1024)
    slime_ns, ref_ns = [], []
    for i in range(runs):
        pair = [("slimegrep", [str(binary), *args, str(corpus_path)]),
                (ref_name, [str(ref_bin), *ref_args, str(corpus_path)])]
        if i % 2:
            pair.reverse()
        for name, cmd in pair:
            t, out = run_once(cmd)
            assert out == exp
            (slime_ns if name == "slimegrep" else ref_ns).append(t)
    sm = median(slime_ns) / 1e6
    rm = median(ref_ns) / 1e6
    return {
        "input_bytes": corpus_path.stat().st_size,
        "output_bytes": len(exp),
        "parity_sha256": sha256(exp).hexdigest(),
        "runs": runs,
        "slimegrep_median_ms": sm,
        "slimegrep_mib_s": size_mib / (sm / 1000.0),
        f"{ref_name}_median_ms": rm,
        f"{ref_name}_mib_s": size_mib / (rm / 1000.0),
        "speedup_vs_ref": rm / sm,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slimegrep", default="target/slimegrep/bin/slimegrep")
    parser.add_argument("--stream-gb", type=float, default=2.5)
    parser.add_argument("--cold-runs", type=int, default=100)
    args = parser.parse_args()

    binary = Path(args.slimegrep).resolve()
    rg_path = which("rg")
    grep_path = which("grep")
    report = {
        "tool": "slimegrep",
        "utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "platform": platform.platform(),
        "binary": {
            "bytes": binary.stat().st_size,
            "sha256": sha256(binary.read_bytes()).hexdigest(),
            "ldd": ldd_info(binary),
        },
        "cold_launch": cold_launch(binary, args.cold_runs),
    }
    if rg_path:
        report["rg_version"] = subprocess.check_output([rg_path, "--version"], text=True).splitlines()[0]
    if grep_path:
        report["grep_version"] = subprocess.check_output([grep_path, "--version"], text=True).splitlines()[0]

    stream_bytes = int(args.stream_gb * 1024 * 1024 * 1024)
    report["stream_regex"] = stream_multigb(binary, ["-c", "svc-(0[0-9]|1[0-5]).*ms=[89][0-9]{2}"], stream_bytes)
    report["stream_literal"] = stream_multigb(binary, ["-F", "-c", "ms=945"], stream_bytes)

    with tempfile.NamedTemporaryFile(suffix=".log") as tmp:
        line_a = b"2026-12-30T10:00:00Z INFO svc-03 req=1001 ms=120 path=/api/v1/items\n" * 19
        line_b = b"2026-12-30T10:00:01Z WARN svc-12 req=1002 ms=945 path=/api/v1/orders\n"
        chunk = (line_a + line_b) * 16
        for _ in range(3000):
            tmp.write(chunk)
        tmp.flush()
        p = Path(tmp.name)
        pat = "svc-(0[0-9]|1[0-5]).*ms=[89][0-9]{2}"
        if rg_path:
            report["paired_vs_rg"] = paired_file_bench(
                binary, rg_path, "rg", ["--no-config", "--color=never", "-n", pat], ["-n", pat], p
            )
        if grep_path:
            report["paired_vs_grep"] = paired_file_bench(
                binary, grep_path, "grep", ["-E", "-n", pat], ["-n", pat], p
            )
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
