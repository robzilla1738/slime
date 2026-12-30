"""X01 metrics for slimecsv: artifact bytes, cold launch, paired throughput, multi-GB streaming RSS."""
import argparse
import csv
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
        proc = subprocess.Popen([str(binary), "--version"], stdin=subprocess.DEVNULL,
                                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        _, status, ru = os.wait4(proc.pid, 0)
        elapsed = time.perf_counter_ns() - t0
        if os.WEXITSTATUS(status) != 0:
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
    hdr = b"id,service,level,status,ms,user_id,path,message\n"
    block = (
        b'1,api,INFO,200,12,u42,/api/v1/items,"ok,done"\n' * 15
        + b'2,pay,ERROR,503,912,u99,/api/v1/orders,"upstream ""timeout"""\n'
    ) * 32
    block_len = len(block)
    total_blocks = max(1, (stream_bytes + block_len - 1) // block_len)
    actual_bytes = len(hdr) + total_blocks * block_len
    proc = subprocess.Popen(
        [str(binary), *args],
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
        proc.stdin.write(hdr)
        sent[0] += len(hdr)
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


PY_GROUP_SUM = """
import csv, sys
from collections import defaultdict
counts = defaultdict(int)
totals = defaultdict(int)
with open(sys.argv[1], 'r', newline='', encoding='utf-8') as f:
    r = csv.reader(f)
    h = next(r)
    ki, vi = h.index('level'), h.index('ms')
    for row in r:
        k = row[ki]
        counts[k] += 1
        totals[k] += int(row[vi])
sys.stdout.write('key,count,total\\n')
for k in counts:
    sys.stdout.write(f'"{k}",{counts[k]},{totals[k]}\\n')
"""


def paired_file_bench(binary, corpus_path, runs=6):
    def run_once(cmd):
        t0 = time.perf_counter_ns()
        p = subprocess.Popen(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        out, err = p.communicate()
        elapsed = time.perf_counter_ns() - t0
        if p.returncode != 0:
            raise RuntimeError(f"{cmd} failed ({p.returncode}): {err!r}")
        return elapsed, out

    _, exp = run_once([sys.executable, "-c", PY_GROUP_SUM, str(corpus_path)])
    _, got = run_once([str(binary), "group-sum", "level", "ms", str(corpus_path)])
    if got != exp:
        raise AssertionError(f"parity mismatch: {got!r} vs {exp!r}")
    size_mib = corpus_path.stat().st_size / (1024 * 1024)
    slime_ns, py_ns = [], []
    for i in range(runs):
        pair = [("slimecsv", [str(binary), "group-sum", "level", "ms", str(corpus_path)]),
                ("python_csv", [sys.executable, "-c", PY_GROUP_SUM, str(corpus_path)])]
        if i % 2:
            pair.reverse()
        for name, cmd in pair:
            t, out = run_once(cmd)
            assert out == exp
            (slime_ns if name == "slimecsv" else py_ns).append(t)
    sm = median(slime_ns) / 1e6
    pm = median(py_ns) / 1e6
    return {
        "input_bytes": corpus_path.stat().st_size,
        "output_bytes": len(exp),
        "parity_sha256": sha256(exp).hexdigest(),
        "runs": runs,
        "slimecsv_median_ms": sm,
        "slimecsv_mib_s": size_mib / (sm / 1000.0),
        "python_csv_median_ms": pm,
        "python_csv_mib_s": size_mib / (pm / 1000.0),
        "speedup_vs_python_csv": pm / sm,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slimecsv", default="target/slimecsv/bin/slimecsv")
    parser.add_argument("--stream-gb", type=float, default=2.5)
    parser.add_argument("--cold-runs", type=int, default=100)
    args = parser.parse_args()

    binary = Path(args.slimecsv).resolve()
    report = {
        "tool": "slimecsv",
        "utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "platform": platform.platform(),
        "python_version": platform.python_version(),
        "binary": {
            "bytes": binary.stat().st_size,
            "sha256": sha256(binary.read_bytes()).hexdigest(),
            "ldd": ldd_info(binary),
        },
        "cold_launch": cold_launch(binary, args.cold_runs),
    }

    stream_bytes = int(args.stream_gb * 1024 * 1024 * 1024)
    report["stream_group_sum"] = stream_multigb(binary, ["group-sum", "level", "ms"], stream_bytes)
    report["stream_count"] = stream_multigb(binary, ["count"], stream_bytes)

    with tempfile.NamedTemporaryFile(suffix=".csv") as tmp:
        hdr = b"id,service,level,status,ms,user_id,path,message\n"
        chunk = (
            b'1,api,INFO,200,12,u42,/api/v1/items,"ok,done"\n' * 15
            + b'2,pay,ERROR,503,912,u99,/api/v1/orders,"upstream ""timeout"""\n'
        ) * 32
        tmp.write(hdr)
        for _ in range(1500):
            tmp.write(chunk)
        tmp.flush()
        report["paired_vs_python_csv"] = paired_file_bench(binary, Path(tmp.name))
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
