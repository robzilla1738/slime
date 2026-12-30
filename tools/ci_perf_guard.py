#!/usr/bin/env python3
"""Track and guard Slime check/build latency, cache size, and binary sizes in CI.

Measures four targets (hello, Dispatch, Shop, order_service) for:
  - check_ms (min of 3 runs of `slime check`)
  - release_build_ms (cold `slime build --target native --release` into a fresh cache)
  - cache_bytes (total bytes stored in SLIME_CACHE_DIR after the release build)
  - compiler_bytes (size of the `slime` executable)
  - hello_binary_bytes (smallest native ELF/Mach-O executable size)

Fails with exit 1 if any tracked metric grows by more than `--max-growth-pct`
(default 15%) above `--baseline`, unless an explicit override note is present in
`SLIME_PERF_OVERRIDE` (e.g. from PR metadata) or the HEAD commit message
(`Perf-Override: <reason>` or `[perf-override: <reason>]`).
"""
from __future__ import annotations

import argparse
from decimal import Decimal
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import time
import zlib


OVERRIDE_RE = re.compile(
    r"(?:^|\n)\s*Perf-Override:\s*(.+)|\[perf-override:\s*([^\]]+)\]",
    re.IGNORECASE,
)


def dir_size_bytes(path: Path) -> int:
    if not path.exists():
        return 0
    return sum(p.stat().st_size for p in path.rglob("*") if p.is_file())


def find_override_note(repo_root: Path) -> str | None:
    env_note = os.environ.get("SLIME_PERF_OVERRIDE", "")
    if env_note.strip():
        match = OVERRIDE_RE.search(env_note)
        if match:
            reason = (match.group(1) or match.group(2) or "").strip()
            if reason:
                return f"PR/env override: {reason}"
    res = subprocess.run(
        ["git", "-C", str(repo_root), "log", "-1", "--pretty=%B"],
        capture_output=True,
        text=True,
        check=False,
    )
    if res.returncode == 0:
        match = OVERRIDE_RE.search(res.stdout)
        if match:
            reason = (match.group(1) or match.group(2) or "").strip()
            if reason:
                return f"commit override: {reason}"
    return None


def measure_check_ms(
    slime: Path, target: Path, runs: int = 3, *, cwd: Path | None = None
) -> float:
    slime = slime.resolve()
    best = float("inf")
    for _ in range(runs):
        start = time.perf_counter()
        proc = subprocess.run(
            [str(slime), "check", str(target)],
            cwd=cwd,
            capture_output=True,
            text=True,
            check=False,
        )
        elapsed_ms = (time.perf_counter() - start) * 1000.0
        if proc.returncode != 0:
            raise RuntimeError(
                f"slime check {target} failed ({proc.returncode}):\n{proc.stderr}{proc.stdout}"
            )
        best = min(best, elapsed_ms)
    return round(best, 2)


def cache_ledger(cache: Path) -> dict:
    """Count each physical slot once, naming all dependencies sharing it."""
    slots = []
    by_group = {}
    with tempfile.TemporaryDirectory(prefix="slime-cache-ledger-") as folder:
        for path in sorted(p for p in cache.rglob("*") if p.is_file()):
            stored = path.stat().st_size
            row = {"slot": path.name, "bytes": stored}
            group = "other"
            if path.name.startswith("unit") and "llvm-units-v2" in path.parts:
                raw = path.read_bytes()
                data = zlib.decompress(raw[36:]) if raw.startswith(b"SLZ1") else raw[32:]
                obj = Path(folder) / "unit.o"
                obj.write_bytes(data)
                symbols = subprocess.check_output(
                    ["llvm-nm", "--format=posix", "--defined-only", obj], text=True
                )
                owners = set()
                for line in symbols.splitlines():
                    fields = line.split()
                    if len(fields) < 2 or fields[1] not in {"t", "T"}:
                        continue
                    name = fields[0].lstrip("_")
                    if name.startswith("std__"):
                        owners.add("std." + name.split("__")[1])
                    elif name.startswith("pkg_"):
                        owners.add(name.split("__")[0])
                    elif name.startswith("slime_"):
                        owners.add("runtime")
                    elif not name.startswith(("ltmp", "$")):
                        owners.add("application")
                group = " + ".join(sorted(owners)) or "data"
                row["object_bytes"] = len(data)
            row["dependencies"] = group
            slots.append(row)
            by_group[group] = by_group.get(group, 0) + stored
    if not any(row.get("object_bytes", 0) for row in slots):
        raise ValueError("Shop cache is missing native units")
    if sum(by_group.values()) != dir_size_bytes(cache):
        raise ValueError("cache changed during accounting")
    return {"bytes_by_dependency_group": by_group, "slots": slots}


def measure_release_build(
    slime: Path,
    target: Path,
    out_dir: Path,
    cache_dir: Path,
    opt: str | None = None,
    *,
    cwd: Path | None = None,
) -> tuple[float, int, int]:
    slime = slime.resolve()
    out_dir = out_dir.resolve()
    cache_dir = cache_dir.resolve()
    if out_dir.exists():
        shutil.rmtree(out_dir)
    if cache_dir.exists():
        shutil.rmtree(cache_dir)
    out_dir.mkdir(parents=True)
    cache_dir.mkdir(parents=True)
    env = os.environ.copy()
    env["SLIME_CACHE_DIR"] = str(cache_dir)
    cmd = [
        str(slime),
        "build",
        str(target),
        "--target",
        "native",
        "--release",
        "--out",
        str(out_dir),
    ]
    if opt is not None:
        cmd.extend(["--opt", opt])
    start = time.perf_counter()
    proc = subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, text=True, check=False)
    elapsed_ms = (time.perf_counter() - start) * 1000.0
    if proc.returncode != 0:
        raise RuntimeError(
            f"slime build {target} failed ({proc.returncode}):\n{proc.stderr}{proc.stdout}"
        )
    binaries = [p for p in out_dir.iterdir() if p.is_file() and os.access(p, os.X_OK)]
    bin_bytes = max((p.stat().st_size for p in binaries), default=0)
    return round(elapsed_ms, 2), dir_size_bytes(cache_dir), bin_bytes


def collect_metrics(slime: Path, repo_root: Path) -> dict:
    slime = slime.resolve()
    repo_root = repo_root.resolve()
    with tempfile.TemporaryDirectory(prefix="slime-ci-perf-") as tmp:
        tmp_path = Path(tmp)
        hello = tmp_path / "hello.slime"
        hello.write_text("pub fn main() -> i32 { 0 }\n", encoding="utf-8")

        # Pass paths relative to each target root so checkout/temp directory
        # length never leaks into embedded trap strings.
        targets = [
            ("hello", Path("hello.slime"), "size", tmp_path),
            ("dispatch", Path("apps/dispatch/server/dispatch.slime"), None, repo_root),
            ("shop", Path("apps/slime_shop/server/main.slime"), None, repo_root),
            ("order_service", Path("apps/order_service/slime_native/src/main.slime"), None, repo_root),
        ]

        results = {}
        for name, target, opt, cwd in targets:
            check_ms = measure_check_ms(slime, target, cwd=cwd)
            build_ms, cache_bytes, bin_bytes = measure_release_build(
                slime,
                target,
                tmp_path / f"out_{name}",
                tmp_path / f"cache_{name}",
                opt=opt,
                cwd=cwd,
            )
            results[name] = {
                "check_ms": check_ms,
                "release_build_ms": build_ms,
                "cache_bytes": cache_bytes,
                "binary_bytes": bin_bytes,
            }
            if name == "shop":
                results[name]["cache_ledger"] = cache_ledger(tmp_path / f"cache_{name}")

        return {
            "compiler_bytes": slime.stat().st_size,
            "targets": results,
        }


METRICS = ("check_ms", "release_build_ms", "cache_bytes", "binary_bytes")
TARGETS = ("hello", "dispatch", "shop", "order_service")


def invalid_metrics(report: dict, side: str) -> list[str]:
    errors = []

    def validate(label: str, value: object) -> None:
        if type(value) not in (int, float) or not math.isfinite(value) or value < 0:
            errors.append(f"{side} {label}: missing or invalid metric")
        elif label.endswith("_bytes") and type(value) is not int:
            errors.append(f"{side} {label}: expected whole bytes")
        elif value == 0 and label != "hello.cache_bytes":
            errors.append(f"{side} {label}: empty measurement")

    validate("compiler_bytes", report.get("compiler_bytes"))
    for name in TARGETS:
        target = report.get("targets", {}).get(name, {})
        for key in METRICS:
            validate(f"{name}.{key}", target.get(key))
    return errors


def compare_against_baseline(
    current: dict,
    baseline: dict,
    max_growth_pct: float,
    min_timing_delta_ms: float,
    *,
    binary_pct: float | None = None,
    timing_pct: float | None = None,
) -> list[str]:
    regressions = invalid_metrics(current, 'current') + invalid_metrics(baseline, 'baseline')
    if regressions:
        return regressions

    def check_metric(label: str, cur: float, base: float, is_timing: bool) -> None:
        if base <= 0:
            if cur > 0 and not is_timing:
                regressions.append(f"{label}: {base} -> {cur} (grew from zero)")
            return
        threshold = max_growth_pct
        if is_timing and timing_pct is not None:
            threshold = min(threshold, timing_pct)
        elif label.endswith(("compiler_bytes", "binary_bytes")) and binary_pct is not None:
            threshold = min(threshold, binary_pct)
        limit = 1 + Decimal(str(threshold)) / 100
        if Decimal(str(cur)) > Decimal(str(base)) * limit:
            if is_timing and (cur - base) < min_timing_delta_ms:
                return
            pct = ((cur - base) / base) * 100.0
            regressions.append(f"{label}: {base} -> {cur} (+{pct:.1f}% > {threshold:.1f}%)")

    check_metric("compiler_bytes", current["compiler_bytes"], baseline["compiler_bytes"], False)
    for name, base_metrics in baseline.get("targets", {}).items():
        cur_metrics = current.get("targets", {}).get(name)
        if cur_metrics is None:
            regressions.append(f"{name}: missing from current run")
            continue
        for key in METRICS:
            if key in base_metrics and key in cur_metrics:
                check_metric(
                    f"{name}.{key}",
                    cur_metrics[key],
                    base_metrics[key],
                    is_timing=key.endswith("_ms"),
                )
    return regressions


def compare_release(current: dict, baseline: dict) -> list[str]:
    """Apply the release limits without the single-run CI timing noise floor."""
    return compare_against_baseline(current, baseline, 15, 0, binary_pct=1, timing_pct=2)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", required=True, help="Path to release slime binary")
    parser.add_argument("--baseline", help="Optional baseline JSON to guard against >15%% growth")
    parser.add_argument("--out", help="Write measured metrics JSON to this path")
    parser.add_argument("--max-growth-pct", type=float, default=15.0)
    parser.add_argument("--min-timing-delta-ms", type=float, default=25.0)
    parser.add_argument(
        "--max-hello-bytes",
        type=int,
        default=0,
        help="Optional strict cap on hello binary size (e.g. 14520 on Linux clang-18)",
    )
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    slime = Path(args.slime).resolve()
    if not slime.is_file():
        raise SystemExit(f"slime binary not found: {slime}")

    if not math.isfinite(args.max_growth_pct) or not math.isfinite(args.min_timing_delta_ms):
        parser.error("limits must be finite")
    if not args.baseline and (os.environ.get("CI") or not args.out):
        parser.error("a baseline is required except for local measurement with --out")
    baseline = None
    if args.baseline:
        baseline = json.loads(Path(args.baseline).read_text(encoding="utf-8"))
        errors = invalid_metrics(baseline, "baseline")
        if errors:
            parser.error("\n".join(errors))
    current = collect_metrics(slime, repo_root)
    errors = invalid_metrics(current, "current")
    if errors:
        parser.error("\n".join(errors))
    rendered = json.dumps(current, indent=2, sort_keys=True) + "\n"
    if args.out:
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(rendered, encoding="utf-8")
    print(rendered, end="")

    failures = []
    if args.max_hello_bytes > 0:
        hello_bytes = current["targets"]["hello"]["binary_bytes"]
        if hello_bytes > args.max_hello_bytes:
            failures.append(
                f"hello.binary_bytes: {hello_bytes} > strict cap {args.max_hello_bytes}"
            )
    if baseline is not None:
        failures.extend(
            compare_against_baseline(
                current, baseline, args.max_growth_pct, args.min_timing_delta_ms
            )
        )

    if not failures:
        print("ci_perf_guard: OK" if baseline else "ci_perf_guard: measurement only")
        return 0

    override = find_override_note(repo_root)
    print("ci_perf_guard: regressions detected:")
    for item in failures:
        print(f"  - {item}")
    if override:
        print(f"ci_perf_guard: overridden by {override}")
        return 0
    print("ci_perf_guard: FAIL (add `Perf-Override: <reason>` to commit/PR metadata to override)")
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
