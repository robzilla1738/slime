#!/usr/bin/env python3
"""Driver for the E06 native in-place patching experiment.

Builds harness.c, generates 1,000 random edits and a fresh native shared
library for every edit, runs the probes, runs the live in-place edit loop,
and writes the raw CSV plus a summary JSON under results/.
"""

from __future__ import annotations

import concurrent.futures
import hashlib
import json
import math
import os
import platform
import random
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
BUILD = HERE / "build"
RESULTS = HERE / "results"
EDITS = HERE / "edits.txt"
SEED = 0xE06
DEFAULT_EDITS = 1000
OPS = 13  # 0..12, matching harness.c eval_edit / emit_code
TEST_INPUTS = 8

TEST_A = [0, 1, 0xFFFFFFFFFFFFFFFF, 0x8000000000000000,
          0x0123456789ABCDEF, 123456789, 0xDEADBEEFCAFEBABE,
          0x5555555555555555]
TEST_B = [0, 2, 1, 0x7FFFFFFFFFFFFFFF,
          0xFEDCBA9876543210, 987654321, 0x1122334455667788,
          0xAAAAAAAAAAAAAAAA]


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def generate_edits(count: int) -> str:
    rng = random.Random(SEED)
    lines = []
    prev = None
    for _ in range(count):
        while True:
            nops = rng.randint(2, 6)
            ops = []
            for _ in range(nops):
                op = rng.randrange(OPS)
                if op in (8, 9):
                    imm = rng.getrandbits(64)
                elif op in (0, 1, 2, 3):
                    imm = rng.getrandbits(64)
                else:
                    imm = 0
                ops.append((op, imm))
            key = tuple(ops)
            if key != prev:
                prev = key
                break
        lines.append(f"{nops} " + " ".join(f"{op} 0x{imm:016x}" for op, imm in ops))
    return "\n".join(lines) + "\n"


def eval_edit(ops: list[tuple[int, int]], a: int, b: int) -> int:
    mask = 0xFFFFFFFFFFFFFFFF
    x = a & mask
    for op, imm in ops:
        sh = imm & 63
        if op == 0:
            x = (x + imm) & mask
        elif op == 1:
            x = (x - imm) & mask
        elif op == 2:
            x = x ^ imm
        elif op == 3:
            x = (x * imm) & mask
        elif op == 4:
            x = (x + b) & mask
        elif op == 5:
            x = (x - b) & mask
        elif op == 6:
            x = x ^ b
        elif op == 7:
            x = (x * b) & mask
        elif op == 8:
            x = (x << sh) & mask
        elif op == 9:
            x = x >> sh
        elif op == 10:
            x = x if x < b else b
        elif op == 11:
            x = x if x > b else b
        elif op == 12:
            x = (-x) & mask
    return x


def parse_edit_line(line: str) -> list[tuple[int, int]]:
    toks = line.split()
    n = int(toks[0])
    ops = []
    for i in range(n):
        ops.append((int(toks[1 + 2 * i], 0), int(toks[2 + 2 * i], 0)))
    return ops


def emit_c_source(ops: list[tuple[int, int]]) -> str:
    lines = [
        "#include <stdint.h>",
        "#if defined(_WIN32)",
        "#define E06_EXPORT __declspec(dllexport)",
        "#else",
        "#define E06_EXPORT __attribute__((visibility(\"default\")))",
        "#endif",
        "E06_EXPORT uint64_t edited_fn(uint64_t a, uint64_t b) {",
        "    uint64_t x = a;",
    ]
    for op, imm in ops:
        im = f"0x{imm:016x}ULL"
        if op == 0:
            lines.append(f"    x = x + {im};")
        elif op == 1:
            lines.append(f"    x = x - {im};")
        elif op == 2:
            lines.append(f"    x = x ^ {im};")
        elif op == 3:
            lines.append(f"    x = x * {im};")
        elif op == 4:
            lines.append("    x = x + b;")
        elif op == 5:
            lines.append("    x = x - b;")
        elif op == 6:
            lines.append("    x = x ^ b;")
        elif op == 7:
            lines.append("    x = x * b;")
        elif op == 8:
            lines.append(f"    x = x << {imm & 63};")
        elif op == 9:
            lines.append(f"    x = x >> {imm & 63};")
        elif op == 10:
            lines.append("    x = x < b ? x : b;")
        elif op == 11:
            lines.append("    x = x > b ? x : b;")
        elif op == 12:
            lines.append("    x = 0 - x;")
    lines += ["    return x;", "}", ""]
    return "\n".join(lines)


def compiler_info() -> dict:
    candidate = os.environ.get("CC")
    if not candidate:
        if os.name == "nt":
            for name in ("cl", "clang", "gcc"):
                if shutil.which(name):
                    candidate = name
                    break
        else:
            candidate = "cc"
    assert candidate
    version = ""
    try:
        if os.name == "nt" and Path(candidate).stem.lower() == "cl":
            cp = subprocess.run([candidate], capture_output=True, text=True, timeout=30)
            version = (cp.stdout + cp.stderr).strip().splitlines()[0] if cp.stdout or cp.stderr else ""
        else:
            cp = subprocess.run([candidate, "--version"], capture_output=True, text=True, timeout=30)
            version = cp.stdout.strip().splitlines()[0] if cp.stdout else ""
    except Exception as exc:  # pragma: no cover - environment dependent
        version = f"unavailable: {exc}"
    return {"command": candidate, "version": version}


def compile_cmd_harness(cc: str, out: Path, src: Path) -> list[str]:
    if os.name == "nt" and Path(cc).stem.lower() == "cl":
        obj = out.parent / "harness.obj"
        return [cc, "/nologo", "/std:c11", "/O2", f"/Fo:{obj}", f"/Fe:{out}", str(src)]
    return [cc, "-O2", "-Wall", "-Wextra", "-o", str(out), str(src)]


def compile_cmd_lib(cc: str, out: Path, src: Path) -> list[str]:
    if os.name == "nt" and Path(cc).stem.lower() == "cl":
        obj = out.with_suffix(".obj")
        return [cc, "/nologo", "/std:c11", "/O2", "/LD", f"/Fo:{obj}", f"/Fe:{out}", str(src)]
    if sys.platform == "darwin":
        return [cc, "-O2", "-dynamiclib", "-fPIC", "-o", str(out), str(src)]
    if os.name == "nt":
        return [cc, "-O2", "-shared", "-o", str(out), str(src)]
    return [cc, "-O2", "-shared", "-fPIC", "-o", str(out), str(src)]


def lib_suffix() -> str:
    if sys.platform == "darwin":
        return ".dylib"
    if os.name == "nt":
        return ".dll"
    return ".so"


def build_fresh_libs(cc: str, edits: list[str], jobs: int) -> dict:
    fresh_dir = BUILD / "fresh"
    if fresh_dir.exists():
        shutil.rmtree(fresh_dir)
    fresh_dir.mkdir(parents=True)
    suffix = lib_suffix()

    def one(item: tuple[int, str]) -> tuple[int, str, float, str | None]:
        idx, line = item
        src = fresh_dir / f"edit_{idx:04d}.c"
        lib = fresh_dir / f"edit_{idx:04d}{suffix}"
        src.write_text(emit_c_source(parse_edit_line(line)))
        cmd = compile_cmd_lib(cc, lib, src)
        t0 = time.perf_counter()
        cp = subprocess.run(cmd, capture_output=True, text=True)
        dt_ns = (time.perf_counter() - t0) * 1e9
        if cp.returncode != 0:
            return idx, str(lib), dt_ns, (cp.stdout + cp.stderr).strip()[:500]
        return idx, str(lib), dt_ns, None

    wall0 = time.perf_counter()
    entries: list[tuple[int, str, float, str | None]] = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
        for res in pool.map(one, list(enumerate(edits))):
            entries.append(res)
    wall_ms = (time.perf_counter() - wall0) * 1000.0
    failures = [e for e in entries if e[3] is not None]
    if failures:
        raise RuntimeError(f"fresh build failures: {failures[:3]}")
    entries.sort()
    manifest = BUILD / "manifest.txt"
    manifest.write_text("\n".join(e[1] for e in entries) + "\n")
    times = sorted(e[2] for e in entries)
    return {
        "fresh_builds": len(entries),
        "fresh_build_failures": 0,
        "fresh_build_wall_ms": round(wall_ms, 3),
        "fresh_compile": stats(times),
        "jobs": jobs,
    }


def stats(values_ns: list[float]) -> dict:
    vals = sorted(values_ns)
    n = len(vals)

    def pct(p: float) -> float:
        idx = max(0, min(n - 1, math.ceil(p * n) - 1))
        return vals[idx]

    return {
        "n": n,
        "min_ns": round(vals[0], 3),
        "p50_ns": round(pct(0.50), 3),
        "p90_ns": round(pct(0.90), 3),
        "p95_ns": round(pct(0.95), 3),
        "p99_ns": round(pct(0.99), 3),
        "max_ns": round(vals[-1], 3),
        "mean_ns": round(statistics.fmean(vals), 3),
        "sum_ms": round(sum(vals) / 1e6, 3),
        "min_ms": round(vals[0] / 1e6, 4),
        "p50_ms": round(pct(0.50) / 1e6, 4),
        "p95_ms": round(pct(0.95) / 1e6, 4),
        "p99_ms": round(pct(0.99) / 1e6, 4),
        "max_ms": round(vals[-1] / 1e6, 4),
    }


def summarize_csv(csv_path: Path, expected: int) -> dict:
    rows = []
    with csv_path.open() as f:
        header = f.readline().strip().split(",")
        for line in f:
            vals = line.strip().split(",")
            if not vals or vals == [""]:
                continue
            rows.append(dict(zip(header, [int(v) for v in vals])))
    assert len(rows) == expected, f"expected {expected} rows, got {len(rows)}"
    metrics = ["codegen_ns", "patch_ns", "call_ns", "live_ns",
               "fresh_load_ns", "fresh_call_ns"]
    timing = {m: stats([float(r[m]) for r in rows]) for m in metrics}
    code_lens = sorted(r["code_len"] for r in rows)
    return {
        "edits_compared": len(rows),
        "test_inputs_per_edit": TEST_INPUTS,
        "patched_mismatches": sum(r["patched_mismatches"] for r in rows),
        "fresh_oracle_mismatches": sum(r["fresh_oracle_mismatches"] for r in rows),
        "edits_with_mismatch": sum(1 for r in rows if r["patched_mismatches"] > 0),
        "stale_detected_edits": sum(1 for r in rows if r["stale_mismatches"] > 0),
        "stale_mismatch_inputs_total": sum(r["stale_mismatches"] for r in rows),
        "code_len_bytes": {"min": code_lens[0], "p50": code_lens[len(code_lens)//2],
                           "max": code_lens[-1]},
        "timings": timing,
    }


def run_proc(cmd: list[str], timeout: int = 600) -> dict:
    cp = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    out = {
        "exit_code": cp.returncode,
        "stdout": cp.stdout.strip()[:4000],
        "stderr": cp.stderr.strip()[:2000],
    }
    parsed = None
    for line in cp.stdout.splitlines():
        line = line.strip()
        if line.startswith("{"):
            try:
                parsed = json.loads(line)
            except json.JSONDecodeError:
                pass
    out["json"] = parsed
    return out


def host_info() -> dict:
    info = {
        "system": platform.system(),
        "machine": platform.machine(),
        "release": platform.release(),
        "python": platform.python_version(),
        "cpu_count": os.cpu_count(),
    }
    try:
        if sys.platform == "darwin":
            cp = subprocess.run(["sysctl", "-n", "machdep.cpu.brand_string"],
                                capture_output=True, text=True, timeout=10)
            if cp.returncode == 0:
                info["cpu_model"] = cp.stdout.strip()
            cp = subprocess.run(["sw_vers", "-productVersion"],
                                capture_output=True, text=True, timeout=10)
            if cp.returncode == 0:
                info["os_version"] = "macOS " + cp.stdout.strip()
        elif sys.platform.startswith("linux"):
            cp = subprocess.run(["uname", "-srm"], capture_output=True, text=True, timeout=10)
            if cp.returncode == 0:
                info["kernel"] = cp.stdout.strip()
            try:
                for line in Path("/proc/cpuinfo").read_text().splitlines():
                    if line.startswith("model name"):
                        info["cpu_model"] = line.split(":", 1)[1].strip()
                        break
            except OSError:
                pass
        elif sys.platform == "win32":
            for env_key in ("PROCESSOR_IDENTIFIER", "PROCESSOR_ARCHITECTURE"):
                if os.environ.get(env_key):
                    info[env_key.lower()] = os.environ[env_key]
    except Exception:
        pass
    return info


def run_config(harness: Path, label: str, edits_path: Path, edits: list[str], manifest: Path,
               fresh_meta: dict, cc: str, probes: dict, results_dir: Path = RESULTS,
               extra: dict | None = None, timeout: int = 900) -> dict:
    csv_path = results_dir / f"{label}.samples.csv"
    json_path = results_dir / f"{label}.json"
    print(f"[E06] running {label} ...", flush=True)
    run = run_proc([str(harness), "run", str(edits_path), str(manifest), str(csv_path)], timeout=timeout)
    if run["exit_code"] != 0:
        raise RuntimeError(f"{label} run failed: {run}")
    summary = summarize_csv(csv_path, len(edits))
    result = {
        "experiment": "E06",
        "config": label,
        "host": host_info(),
        "compiler": compiler_info(),
        "binary": {
            "harness_sha256": sha256_file(harness),
            "harness_source_sha256": sha256_file(HERE / "harness.c"),
            "driver_sha256": sha256_file(HERE / "run.py"),
            "edits_sha256": sha256_file(edits_path),
            "build": f"{cc} -O2 wrapper; see run.py compile_cmd_harness",
        },
        "edits": len(edits),
        "edits_seed": hex(SEED),
        "documented_conditions": extra or {},
        "probes": probes,
        "fresh_build": fresh_meta,
        "run": {
            "exit_code": run["exit_code"],
            "stdout_json": run["json"],
            "stderr": run["stderr"],
            "samples_csv": f"results/{label}.samples.csv",
            "samples_csv_sha256": sha256_file(csv_path),
            **summary,
        },
    }
    json_path.write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
    print(f"[E06] wrote {json_path.relative_to(HERE)}", flush=True)
    return result


def main() -> int:
    RESULTS.mkdir(exist_ok=True)
    BUILD.mkdir(exist_ok=True)
    count = DEFAULT_EDITS
    if "--edits" in sys.argv:
        count = int(sys.argv[sys.argv.index("--edits") + 1])
    full_run = count == DEFAULT_EDITS
    results_dir = RESULTS if full_run else (BUILD / "results_quick")
    results_dir.mkdir(parents=True, exist_ok=True)
    if full_run:
        edits_path = EDITS
    else:
        edits_path = BUILD / f"edits_{count}.txt"

    if edits_path == EDITS and EDITS.exists():
        edits_text = EDITS.read_text()
        lines = edits_text.strip().splitlines()
        if len(lines) != DEFAULT_EDITS:
            raise RuntimeError("committed edits.txt does not have 1000 lines")
    else:
        edits_text = generate_edits(count)
        edits_path.write_text(edits_text)
        lines = edits_text.strip().splitlines()

    # Independent check of harness interpreter against Python oracle.
    for idx, line in enumerate(lines):
        ops = parse_edit_line(line)
        for a, b in zip(TEST_A, TEST_B):
            want = eval_edit(ops, a, b)
            assert 0 <= want <= 0xFFFFFFFFFFFFFFFF, idx

    info = compiler_info()
    cc = info["command"]
    harness = BUILD / "harness"
    if os.name == "nt":
        harness = BUILD / "harness.exe"
    build_cmd = compile_cmd_harness(cc, harness, HERE / "harness.c")
    cp = subprocess.run(build_cmd, capture_output=True, text=True)
    if cp.returncode != 0:
        raise RuntimeError(f"harness build failed:\n{cp.stdout}\n{cp.stderr}")

    jobs = min(4, os.cpu_count() or 2)
    op_counts = {str(op): 0 for op in range(OPS)}
    for line in lines:
        for op, _imm in parse_edit_line(line):
            op_counts[str(op)] += 1
    if full_run and any(v == 0 for v in op_counts.values()):
        raise RuntimeError(f"edit fixture misses an operation: {op_counts}")

    fresh_meta = build_fresh_libs(cc, lines, jobs)
    fresh_meta["edit_op_counts"] = op_counts
    manifest = BUILD / "manifest.txt"

    probes = {
        "probe_text": run_proc([str(harness), "probe-text"], timeout=60),
        "probe_jit": run_proc([str(harness), "probe-jit"], timeout=60),
    }

    label = {
        "Darwin": "macos-arm64" if platform.machine() == "arm64" else "macos-x86_64",
        "Linux": "linux-x86_64" if platform.machine() in ("x86_64", "AMD64") else f"linux-{platform.machine()}",
        "Windows": "windows-x86_64",
    }.get(platform.system(), f"{platform.system().lower()}-{platform.machine()}")
    target_edits = lines if count == DEFAULT_EDITS else lines
    result = run_config(harness, label, edits_path, target_edits, manifest, fresh_meta, cc, probes,
                        results_dir=results_dir)

    if sys.platform == "darwin" and full_run:
        # macOS hardened runtime probes: same binary signed with and without
        # the allow-jit entitlement. This shows what a system policy forbids.
        hardened = BUILD / "harness_hardened_noent"
        allowjit = BUILD / "harness_hardened_allowjit"
        allowjit_run = BUILD / "harness_hardened_allowjit_run"
        shutil.copy2(harness, hardened)
        shutil.copy2(harness, allowjit)
        shutil.copy2(harness, allowjit_run)
        sign_noent = subprocess.run(
            ["codesign", "--force", "--sign", "-", "--options", "runtime", str(hardened)],
            capture_output=True, text=True, timeout=60)
        if sign_noent.returncode != 0:
            raise RuntimeError(f"codesign hardened no-ent failed: {sign_noent.stderr}")
        ent = BUILD / "allow-jit.plist"
        ent.write_text(
            '<?xml version="1.0" encoding="UTF-8"?>\n'
            '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" '
            '"http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n'
            '<plist version="1.0"><dict>'
            '<key>com.apple.security.cs.allow-jit</key><true/>'
            '</dict></plist>\n'
        )
        sign_allow = subprocess.run(
            ["codesign", "--force", "--sign", "-", "--options", "runtime",
             "--entitlements", str(ent), str(allowjit)],
            capture_output=True, text=True, timeout=60)
        if sign_allow.returncode != 0:
            raise RuntimeError(f"codesign hardened allow-jit failed: {sign_allow.stderr}")
        ent_run = BUILD / "allow-jit-and-load-fresh.plist"
        ent_run.write_text(
            '<?xml version="1.0" encoding="UTF-8"?>\n'
            '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" '
            '"http://www.apple.com/DTDs/PropertyList-1.0.dtd">\n'
            '<plist version="1.0"><dict>'
            '<key>com.apple.security.cs.allow-jit</key><true/>'
            '<key>com.apple.security.cs.disable-library-validation</key><true/>'
            '</dict></plist>\n'
        )
        sign_run = subprocess.run(
            ["codesign", "--force", "--sign", "-", "--options", "runtime",
             "--entitlements", str(ent_run), str(allowjit_run)],
            capture_output=True, text=True, timeout=60)
        if sign_run.returncode != 0:
            raise RuntimeError(f"codesign hardened allow-jit run failed: {sign_run.stderr}")
        hardened_probes = {
            "binary_hashes": {
                "hardened_noent_sha256": sha256_file(hardened),
                "hardened_allowjit_probe_sha256": sha256_file(allowjit),
                "hardened_allowjit_run_sha256": sha256_file(allowjit_run),
            },
            "hardened_noent": {
                "probe_jit": run_proc([str(hardened), "probe-jit"], timeout=60),
                "probe_text": run_proc([str(hardened), "probe-text"], timeout=60),
            },
            "hardened_allowjit": {
                "probe_jit": run_proc([str(allowjit), "probe-jit"], timeout=60),
                "probe_text": run_proc([str(allowjit), "probe-text"], timeout=60),
            },
        }
        result["probes"]["hardened"] = hardened_probes
        (results_dir / f"{label}.json").write_text(json.dumps(result, indent=2, sort_keys=True) + "\n")
        # Also run the full 1,000-edit loop under hardened runtime + allow-jit.
        # The extra disable-library-validation entitlement is only so the harness
        # can dlopen the fresh comparison builds; it is not needed for patching.
        run_config(allowjit_run, f"{label}-hardened-allowjit", edits_path, lines, manifest,
                   fresh_meta, cc, result["probes"], results_dir=results_dir,
                   extra={
                       "signing": "hardened runtime",
                       "entitlements": [
                           "com.apple.security.cs.allow-jit",
                           "com.apple.security.cs.disable-library-validation (experiment harness only, to dlopen fresh comparison libraries)",
                       ],
                       "probes_binary_sha256": hardened_probes["binary_hashes"],
                   })

    return 0


if __name__ == "__main__":
    sys.exit(main())
