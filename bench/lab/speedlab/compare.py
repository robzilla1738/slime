"""Alternating old/new comparison, growth curves and guard evaluation."""
from __future__ import annotations

import gzip
import json
from pathlib import Path

from . import measure, oracle, stats
from .build import binary_path, load_build

SCHEMA = "slime-speed-lab.report.v1"
METRICS = ("wall_ns", "cpu_ns", "instructions", "cycles", "energy_nj", "peak_bytes")


class Alarms:
    def __init__(self):
        self.items = []
        self._seen = set()

    def add(self, guard: str, message: str, *, workload: str | None = None, details=None):
        key = (guard, workload, message)
        if key in self._seen:
            return
        self._seen.add(key)
        entry = {"guard": guard, "message": message}
        if workload is not None:
            entry["workload"] = workload
        if details is not None:
            entry["details"] = details
        self.items.append(entry)


def _permutation_order(labels: list[str], index: int) -> list[str]:
    """Counterbalance order across blocks/sizes without randomness."""
    n = len(labels)
    if n <= 1:
        return list(labels)
    if n == 2:
        return list(labels) if index % 2 == 0 else list(reversed(labels))
    if n == 3:
        permutations = [
            (0, 1, 2),
            (1, 2, 0),
            (2, 0, 1),
            (0, 2, 1),
            (2, 1, 0),
            (1, 0, 2),
        ]
        p = permutations[index % 6]
        return [labels[i] for i in p]
    # General balanced rotation with reflection.
    k = index % n
    rotated = labels[k:] + labels[:k]
    if (index // n) % 2:
        rotated.reverse()
    return rotated


def _valid_result(result: dict) -> bool:
    return bool(result) and not result.get("timed_out") and result.get("exit_code") == 0


def _check_run(
    alarms: Alarms,
    *,
    workload: str,
    label: str,
    arg: str,
    expected: str,
    result: dict,
    context: str,
):
    if result.get("timed_out"):
        alarms.add("correctness", f"{context} {label} timed out at n={arg}", workload=workload)
        return
    if result.get("exit_code") != 0:
        alarms.add(
            "correctness",
            f"{context} {label} exited {result.get('exit_code')} at n={arg}",
            workload=workload,
            details={"stderr": result.get("stderr", "")[:300]},
        )
        return
    got = (result.get("stdout") or "").strip()
    if got != expected.strip():
        alarms.add(
            "correctness",
            f"{context} {label} output mismatch at n={arg}",
            workload=workload,
            details={"expected": expected.strip(), "got": got[:120]},
        )


def _values_for(results_by_block, label, metric):
    vals = []
    for row in results_by_block:
        res = row.get(label)
        if res and _valid_result(res) and res.get(metric) is not None:
            vals.append(float(res[metric]))
    return vals


def _role_summary(results_by_block, label):
    out = {}
    for metric in METRICS:
        vals = _values_for(results_by_block, label, metric)
        out[metric] = stats.summarize(vals) if vals else {"n": 0}
    return out


def _paired_metric(results_by_block, old_label, new_label, metric, resamples=None):
    old_vals, new_vals = [], []
    for row in results_by_block:
        a = row.get(old_label)
        b = row.get(new_label)
        if (
            a
            and b
            and _valid_result(a)
            and _valid_result(b)
            and a.get(metric) is not None
            and b.get(metric) is not None
        ):
            old_vals.append(float(a[metric]))
            new_vals.append(float(b[metric]))
    if not old_vals:
        return {"n": 0}
    summary = stats.paired_summary(old_vals, new_vals, resamples=resamples)
    return summary


def _growth_series(samples_by_role, label, sizes, metric, aggregate):
    valid_by_size = {}
    for size in sizes:
        valid = [
            item
            for item in samples_by_role[label][size]
            if _valid_result(item) and item.get(metric) is not None
        ]
        valid_by_size[size] = valid
    available_sizes = [s for s in sizes if valid_by_size[s]]
    if len(available_sizes) < 2:
        return {"available": False, "points": {str(s): {"n": 0} for s in sizes}}
    fit = stats.growth_fit(sizes, valid_by_size, sample_key=metric, aggregate=aggregate)
    fit["available"] = True
    fit["aggregate"] = aggregate
    return fit


def _energy_summary(results_by_block, labels):
    for label in labels:
        for row in results_by_block:
            res = row.get(label)
            if res and res.get("energy_nj") is not None:
                return {"available": True, "source": res.get("energy_source"), "role": label}
    return {"available": False, "source": None, "role": None}


def _binary_metrics(path: Path) -> dict:
    raw = path.read_bytes()
    gz = gzip.compress(raw, compresslevel=9, mtime=0)
    return {"bytes": len(raw), "gzip_bytes": len(gz)}


def _compile_probe(
    lab_root: Path,
    manifest: dict,
    old_meta: dict,
    old_compiler: Path,
    new_meta: dict,
    new_compiler: Path,
    alarms: Alarms,
) -> dict:
    limits = manifest["limits"]
    timeout = float(limits["timeout_seconds"])
    lab_root = Path(lab_root).resolve()
    probe = (lab_root / manifest["compile"]["probe"]).resolve()
    if not probe.is_file():
        raise FileNotFoundError(f"compile probe missing: {probe}")
    old_id = old_meta["compilers"]["slime"]
    new_id = new_meta["compilers"]["slime"]
    if measure.cached_sha256_file(old_compiler) != old_id["sha256"]:
        raise ValueError("old compiler binary does not match old build metadata")
    if measure.cached_sha256_file(new_compiler) != new_id["sha256"]:
        raise ValueError("new compiler binary does not match new build metadata")
    blocks = int(manifest["compile"].get("blocks", 4))
    # Warm both compilers once (not recorded) so the first cold start does not
    # bias the alternating blocks.
    for compiler in (old_compiler, new_compiler):
        warm = measure.run_process(
            [str(compiler), "check", str(probe)], cwd=lab_root, timeout=timeout
        )
        combined = (warm.get("stdout") or "") + (warm.get("stderr") or "")
        if warm["exit_code"] != 0 or "0 errors" not in combined:
            alarms.add("compile_probe_failed", "compiler check warmup failed")
    results = []
    for b in range(blocks):
        row = {}
        order = _permutation_order(["old", "new"], b)
        for label in order:
            compiler = old_compiler if label == "old" else new_compiler
            res = measure.run_process(
                [str(compiler), "check", str(probe)], cwd=lab_root, timeout=timeout
            )
            combined = (res.get("stdout") or "") + (res.get("stderr") or "")
            res["check_ok"] = res["exit_code"] == 0 and "0 errors" in combined
            if not res["check_ok"]:
                alarms.add(
                    "compile_probe_failed",
                    f"{label} compiler check failed (exit {res['exit_code']})",
                    details={"output": combined.strip()[:300]},
                )
            row[label] = res
        results.append(row)
    roles = {label: _role_summary(results, label) for label in ("old", "new")}
    paired = {}
    for metric in METRICS:
        paired[metric] = _paired_metric(results, "old", "new", metric, None)
    guards = []
    old_instr = roles["old"]["instructions"].get("min")
    new_instr = roles["new"]["instructions"].get("min")
    if old_instr and new_instr:
        ratio = new_instr / old_instr
        limit = limits["compile_work_guard_pct"] / 100.0
        failed = ratio > 1.0 + limit
        guards.append(
            {
                "name": "compile_work_growth",
                "metric": "retired_instructions_min_ratio",
                "value": ratio,
                "limit": 1.0 + limit,
                "failed": failed,
            }
        )
        if failed:
            alarms.add(
                "compile_work_regression",
                f"compiler check retired instructions rose {((ratio - 1) * 100):.2f}% "
                f"(limit {limits['compile_work_guard_pct']:.1f}%)",
                details={"old_min": old_instr, "new_min": new_instr},
            )
    cpu_pair = paired.get("cpu_ns", {})
    cpu_ratio = cpu_pair.get("paired_ratio") if "paired_ratio" in cpu_pair else None
    if cpu_ratio and cpu_ratio.get("n", 0) >= 2:
        base = cpu_pair["old"]["median"]
        delta_ms = (cpu_pair["new"]["median"] - base) / 1e6
        failed = (
            cpu_ratio["median"] > 1.0 + limits["compile_growth_pct"] / 100.0
            and delta_ms > limits["compile_growth_min_ms"]
        )
        guards.append(
            {
                "name": "compile_time_growth",
                "metric": "cpu_median_ratio",
                "value": cpu_ratio["median"],
                "delta_ms": delta_ms,
                "limit": 1.0 + limits["compile_growth_pct"] / 100.0,
                "min_delta_ms": limits["compile_growth_min_ms"],
                "failed": failed,
            }
        )
        if failed:
            alarms.add(
                "compile_time_regression",
                f"compiler check CPU time rose {((cpu_ratio['median'] - 1) * 100):.2f}% "
                f"and {delta_ms:.2f}ms",
            )
    old_peak = roles["old"]["peak_bytes"].get("max")
    new_peak = roles["new"]["peak_bytes"].get("max")
    if old_peak and new_peak:
        cap_failed = new_peak > limits["compiler_resident_bytes"]
        mem_ratio = new_peak / old_peak
        growth_failed = mem_ratio > 1.0 + limits["runtime_memory_guard_pct"] / 100.0
        guards.append(
            {
                "name": "compiler_resident_cap",
                "metric": "peak_bytes",
                "value": new_peak,
                "limit": limits["compiler_resident_bytes"],
                "failed": cap_failed,
            }
        )
        guards.append(
            {
                "name": "compile_memory_growth",
                "metric": "peak_bytes_ratio",
                "value": mem_ratio,
                "limit": 1.0 + limits["runtime_memory_guard_pct"] / 100.0,
                "failed": growth_failed,
            }
        )
        if cap_failed:
            alarms.add(
                "compiler_resident_cap",
                f"compiler peak memory {new_peak} B exceeds {limits['compiler_resident_bytes']} B",
            )
        if growth_failed:
            alarms.add(
                "compile_memory_regression",
                f"compiler peak memory grew {(mem_ratio - 1) * 100:.2f}% "
                f"(limit {limits['runtime_memory_guard_pct']:.1f}%)",
            )
    return {
        "probe": manifest["compile"]["probe"],
        "blocks": blocks,
        "command_template": ["slime", "check", "<probe>"],
        "roles": roles,
        "paired": paired,
        "guards": guards,
    }


def _runtime_workload(
    manifest: dict,
    old_meta: dict,
    old_dir: Path,
    new_meta: dict,
    new_dir: Path,
    name: str,
    alarms: Alarms,
) -> dict:
    cfg = manifest["workloads"][name]
    limits = manifest["limits"]
    timeout = float(limits["timeout_seconds"])
    resamples = int(limits["bootstrap_resamples"])
    arg = str(cfg["runtime_args"])
    expected_old = old_meta["workloads"][name]["expected_outputs"][arg]
    expected_new = new_meta["workloads"][name]["expected_outputs"][arg]
    if expected_old != expected_new:
        raise ValueError(f"oracle expectations differ between builds for {name}@{arg}")
    rust_same = (
        old_meta["workloads"][name]["rust_binary"]["sha256"]
        == new_meta["workloads"][name]["rust_binary"]["sha256"]
    )
    binaries = {
        "old_slime": (binary_path(old_dir, old_meta, name, "slime"), expected_old),
        "new_slime": (binary_path(new_dir, new_meta, name, "slime"), expected_new),
    }
    if rust_same:
        binaries["rust"] = (binary_path(old_dir, old_meta, name, "rust"), expected_old)
    else:
        binaries["rust_old"] = (binary_path(old_dir, old_meta, name, "rust"), expected_old)
        binaries["rust_new"] = (binary_path(new_dir, new_meta, name, "rust"), expected_new)
    labels = list(binaries.keys())
    blocks = int(cfg.get("runtime_blocks", 1))
    rust_blocks = int(cfg.get("rust_blocks", blocks if rust_same else blocks))
    rust_blocks = max(0, min(rust_blocks, blocks))
    if rust_blocks and rust_same:
        rust_indices = sorted({(i * blocks) // rust_blocks for i in range(rust_blocks)})
    else:
        rust_indices = set(range(blocks)) if not rust_same else set()
    results = []
    rust_order_counter = 0
    for b in range(blocks):
        row = {}
        block_labels = ["old_slime", "new_slime"]
        if b in rust_indices:
            block_labels.extend([l for l in labels if l not in ("old_slime", "new_slime")])
        if any(l.startswith("rust") for l in block_labels):
            order = _permutation_order(block_labels, rust_order_counter)
            rust_order_counter += 1
        else:
            order = _permutation_order(block_labels, b)
        for label in order:
            path, expected = binaries[label]
            res = measure.run_process([str(path), arg], timeout=timeout)
            _check_run(
                alarms,
                workload=name,
                label=label,
                arg=arg,
                expected=expected,
                result=res,
                context="runtime",
            )
            row[label] = res
        results.append(row)
    runtime = {
        "args": arg,
        "blocks": blocks,
        "rust_blocks": rust_blocks,
        "roles": {label: _role_summary(results, label) for label in labels},
    }
    paired = {}
    for metric in METRICS:
        # Bootstrap CI is only needed for the time guards; observed ranges are
        # reported for every metric.
        paired[metric] = _paired_metric(
            results,
            "old_slime",
            "new_slime",
            metric,
            resamples if metric in ("cpu_ns", "wall_ns") else None,
        )
    runtime["old_vs_new"] = paired
    rust_old_label = "rust" if rust_same else "rust_old"
    rust_new_label = "rust" if rust_same else "rust_new"
    runtime["rust_old_vs_old_slime"] = {
        metric: _paired_metric(results, rust_old_label, "old_slime", metric, None)
        for metric in METRICS
    }
    runtime["rust_new_vs_new_slime"] = {
        metric: _paired_metric(results, rust_new_label, "new_slime", metric, None)
        for metric in METRICS
    }
    runtime["energy"] = _energy_summary(results, labels)
    guards = []

    def add_guard(name_, metric, value, limit, failed, alarm_guard=None, message=None, details=None):
        guards.append(
            {
                "name": name_,
                "metric": metric,
                "value": value,
                "limit": limit,
                "failed": bool(failed),
            }
        )
        if failed:
            alarms.add(
                alarm_guard or "runtime_regression",
                message or f"{name_} failed",
                workload=name,
                details=details,
            )

    if cfg.get("runtime_guard", False):
        old_roles = runtime["roles"]["old_slime"]
        new_roles = runtime["roles"]["new_slime"]
        if old_roles["instructions"].get("min") and new_roles["instructions"].get("min"):
            ratio = new_roles["instructions"]["min"] / old_roles["instructions"]["min"]
            limit = 1.0 + limits["runtime_work_guard_pct"] / 100.0
            add_guard(
                "runtime_instruction_work",
                "instructions_min_ratio",
                ratio,
                limit,
                ratio > limit,
                "runtime_regression",
                f"retired instructions rose {((ratio - 1) * 100):.2f}% "
                f"(limit {limits['runtime_work_guard_pct']:.1f}%)",
                {"old_min": old_roles["instructions"]["min"],
                 "new_min": new_roles["instructions"]["min"]},
            )
        if cfg.get("cycles_guard", True) and old_roles["cycles"].get("min") and new_roles["cycles"].get("min"):
            ratio = new_roles["cycles"]["min"] / old_roles["cycles"]["min"]
            limit = 1.0 + limits["runtime_cycles_guard_pct"] / 100.0
            add_guard(
                "runtime_cycle_work",
                "cycles_min_ratio",
                ratio,
                limit,
                ratio > limit,
                "runtime_regression",
                f"retired cycles rose {((ratio - 1) * 100):.2f}% "
                f"(limit {limits['runtime_cycles_guard_pct']:.1f}%)",
                {"old_min": old_roles["cycles"]["min"],
                 "new_min": new_roles["cycles"]["min"]},
            )
        has_work_counter = bool(
            old_roles["instructions"].get("min") and new_roles["instructions"].get("min")
        )
        # Time ratios are always reported with ranges, but on shared hosts the
        # 2% time guard is only used as a fallback when no work counter exists.
        # Otherwise retired instructions/cycles are the deterministic guard.
        if not has_work_counter:
            for metric, label, guard_name in (
                ("cpu_ns", "CPU time", "runtime_cpu_time"),
                ("wall_ns", "wall time", "runtime_wall_time"),
            ):
                pair = paired.get(metric) or {}
                ratio = pair.get("paired_ratio") if "paired_ratio" in pair else None
                if not ratio or ratio.get("n", 0) < 2:
                    continue
                sign_fraction = sum(1 for v in ratio["values"] if v > 1.0) / ratio["n"]
                ci = ratio.get("ci95") or [None, None]
                limit = 1.0 + limits["runtime_regression_pct"] / 100.0
                failed = (
                    ratio["median"] > limit
                    and ci[0] is not None
                    and ci[0] > 1.0
                    and sign_fraction >= 0.8
                )
                add_guard(
                    guard_name,
                    "median_paired_ratio",
                    ratio["median"],
                    limit,
                    failed,
                    "runtime_regression",
                    f"{label} rose {((ratio['median'] - 1) * 100):.2f}% "
                    f"(limit {limits['runtime_regression_pct']:.1f}%, ci_low={ci[0]})",
                    {"sign_fraction": sign_fraction, "ci95": ci, "ratios": ratio["values"]},
                )
        old_peak = old_roles["peak_bytes"].get("max")
        new_peak = new_roles["peak_bytes"].get("max")
        if old_peak and new_peak:
            ratio = new_peak / old_peak
            limit = 1.0 + limits["runtime_memory_guard_pct"] / 100.0
            add_guard(
                "runtime_memory_growth",
                "peak_bytes_ratio",
                ratio,
                limit,
                ratio > limit,
                "memory_regression",
                f"peak memory grew {(ratio - 1) * 100:.2f}% "
                f"(limit {limits['runtime_memory_guard_pct']:.1f}%)",
                {"old_peak": old_peak, "new_peak": new_peak},
            )
    runtime["guards"] = guards
    return runtime


def _growth_workload(
    manifest: dict,
    old_meta: dict,
    old_dir: Path,
    new_meta: dict,
    new_dir: Path,
    name: str,
    alarms: Alarms,
) -> dict:
    cfg = manifest["workloads"][name]
    limits = manifest["limits"]
    timeout = float(limits["timeout_seconds"])
    sizes = [int(s) for s in cfg["growth_sizes"]]
    reps = int(cfg["growth_reps"])
    binaries = {
        "old_slime": (binary_path(old_dir, old_meta, name, "slime"), old_meta),
        "new_slime": (binary_path(new_dir, new_meta, name, "slime"), new_meta),
    }
    labels = list(binaries.keys())
    samples = {label: {size: [] for size in sizes} for label in labels}
    index = 0
    for _rep in range(reps):
        for size in sizes:
            arg = str(size)
            for label in _permutation_order(labels, index):
                path, meta = binaries[label]
                expected = meta["workloads"][name]["expected_outputs"].get(arg)
                if expected is None:
                    expected = oracle.expected_line(name, size, None)
                res = measure.run_process([str(path), arg], timeout=timeout)
                _check_run(
                    alarms,
                    workload=name,
                    label=label,
                    arg=arg,
                    expected=expected,
                    result=res,
                    context="growth",
                )
                samples[label][size].append(res)
            index += 1
    growth = {
        "sizes": sizes,
        "reps": reps,
        "roles": {},
        "aggregates": {
            "wall_ns": "median",
            "cpu_ns": "min",
            "instructions": "median",
            "cycles": "median",
            "energy_nj": "median",
            "peak_bytes": "median",
        },
    }
    for label in labels:
        growth["roles"][label] = {
            metric: _growth_series(samples, label, sizes, metric, agg)
            for metric, agg in growth["aggregates"].items()
        }
    guards = []
    new_role = growth["roles"]["new_slime"]
    old_role = growth["roles"]["old_slime"]
    max_scale = float(cfg.get("growth_scaling_max", limits["scaling_4x_max"]))
    span_is_4x = len(sizes) >= 2 and abs((sizes[-1] / sizes[0]) - 4.0) < 1e-9

    def scaling(fit):
        if not fit or not fit.get("available"):
            return None, None
        endpoint = fit.get("endpoint_ratio")
        if span_is_4x and endpoint is not None:
            return endpoint, endpoint
        fitted = fit.get("scaling_4x")
        return fitted, endpoint

    if new_role["instructions"].get("available"):
        scale, endpoint = scaling(new_role["instructions"])
        failed = scale is not None and scale > max_scale
        guards.append(
            {
                "name": "growth_instruction_scaling",
                "metric": "retired_instructions_scaling_4x",
                "value": scale,
                "endpoint_ratio": endpoint,
                "slope": new_role["instructions"].get("slope"),
                "limit": max_scale,
                "failed": bool(failed),
            }
        )
        if failed:
            alarms.add(
                "growth_regression",
                f"retired instructions scaled {scale:.2f}x for 4x input "
                f"(limit {max_scale:.2f}x)",
                workload=name,
                details={
                    "slope": new_role["instructions"].get("slope"),
                    "points": new_role["instructions"].get("points"),
                },
            )
    time_scale, time_endpoint = scaling(new_role["cpu_ns"])
    old_time_scale, _ = scaling(old_role["cpu_ns"])
    if time_scale is not None and not new_role["instructions"].get("available"):
        # Fallback only when the host exposes no retired-instruction counter:
        # time under shared load is reported as a range, not used to alarm
        # when deterministic work counters exist.
        time_limit = max_scale
        failed = time_scale > time_limit and (
            old_time_scale is None or time_scale > old_time_scale * 1.15
        )
        guards.append(
            {
                "name": "growth_cpu_time_scaling",
                "metric": "cpu_time_scaling_4x",
                "value": time_scale,
                "endpoint_ratio": time_endpoint,
                "old_value": old_time_scale,
                "slope": new_role["cpu_ns"].get("slope"),
                "limit": time_limit,
                "failed": bool(failed),
            }
        )
        if failed:
            alarms.add(
                "growth_regression",
                f"CPU time scaled {time_scale:.2f}x for 4x input "
                f"(limit {time_limit:.2f}x)",
                workload=name,
                details={"old_scaling": old_time_scale, "slope": new_role["cpu_ns"].get("slope")},
            )
    mem_scale, mem_endpoint = scaling(new_role["peak_bytes"])
    if mem_scale is not None:
        mem_limit = float(cfg.get("memory_scaling_max", limits["memory_scaling_4x_max"]))
        failed = mem_scale > mem_limit
        guards.append(
            {
                "name": "growth_memory_scaling",
                "metric": "peak_memory_scaling_4x",
                "value": mem_scale,
                "endpoint_ratio": mem_endpoint,
                "slope": new_role["peak_bytes"].get("slope"),
                "limit": mem_limit,
                "failed": bool(failed),
            }
        )
        if failed:
            alarms.add(
                "growth_regression",
                f"peak memory scaled {mem_scale:.2f}x for 4x input "
                f"(limit {mem_limit:.2f}x)",
                workload=name,
                details={"slope": new_role["peak_bytes"].get("slope")},
            )
    growth["energy"] = _energy_summary_growth(samples, labels)
    growth["guards"] = guards
    return growth


def _energy_summary_growth(samples, labels):
    for label in labels:
        for size, rows in samples[label].items():
            for row in rows:
                if row.get("energy_nj") is not None:
                    return {"available": True, "source": row.get("energy_source"), "role": label}
    return {"available": False, "source": None, "role": None}


def compare_builds(
    lab_root: Path,
    manifest: dict,
    old_dir: Path,
    new_dir: Path,
    old_compiler: Path,
    new_compiler: Path,
    *,
    run_compile_probe: bool = True,
) -> dict:
    import os

    lab_root = Path(lab_root).resolve()
    old_meta, old_dir = load_build(old_dir, expected_role="old")
    new_meta, new_dir = load_build(new_dir, expected_role="new")
    if old_meta["manifest_sha256"] != manifest["_manifest_sha256"]:
        raise ValueError("old build was created with a different manifest")
    if new_meta["manifest_sha256"] != manifest["_manifest_sha256"]:
        raise ValueError("new build was created with a different manifest")
    if old_meta["oracle_sha256"] != oracle.source_sha256() or new_meta["oracle_sha256"] != oracle.source_sha256():
        raise ValueError("build metadata is stale: oracle source changed")
    expected_path = lab_root / "expected.json"
    current_expected_sha = (
        measure.sha256_file(expected_path) if expected_path.is_file() else None
    )
    if old_meta.get("expected_file_sha256") != current_expected_sha or new_meta.get("expected_file_sha256") != current_expected_sha:
        raise ValueError("build metadata is stale: pinned expected.json changed")
    alarms = Alarms()
    report = {
        "schema": SCHEMA,
        "manifest_sha256": manifest["_manifest_sha256"],
        "protocol_version": manifest["version"],
        "old_build": {
            "build_id": old_meta["build_id"],
            "role": old_meta["role"],
            "compiler": old_meta["compilers"]["slime"],
            "rustc": old_meta["compilers"]["rustc"],
            "source_control": old_meta.get("source_control", {}),
        },
        "new_build": {
            "build_id": new_meta["build_id"],
            "role": new_meta["role"],
            "compiler": new_meta["compilers"]["slime"],
            "rustc": new_meta["compilers"]["rustc"],
            "source_control": new_meta.get("source_control", {}),
        },
        "host": measure.host_info(),
        "workloads": {},
        "alarms": [],
        "guards": [],
    }
    if run_compile_probe:
        report["compile_probe"] = _compile_probe(
            lab_root, manifest, old_meta, Path(old_compiler).resolve(),
            new_meta, Path(new_compiler).resolve(), alarms
        )
    else:
        report["compile_probe"] = {"skipped": True}
    for name, cfg in manifest["workloads"].items():
        wl = {}
        old_bin = binary_path(old_dir, old_meta, name, "slime")
        new_bin = binary_path(new_dir, new_meta, name, "slime")
        old_rust = binary_path(old_dir, old_meta, name, "rust")
        new_rust = binary_path(new_dir, new_meta, name, "rust")
        sizes = {
            "slime": {"old": _binary_metrics(old_bin), "new": _binary_metrics(new_bin)},
            "rust": {"old": _binary_metrics(old_rust), "new": _binary_metrics(new_rust)},
        }
        for lang in ("slime", "rust"):
            ob = sizes[lang]["old"]["bytes"]
            nb = sizes[lang]["new"]["bytes"]
            ratio = nb / ob if ob else None
            limit = 1.0 + manifest["limits"]["binary_growth_pct"] / 100.0
            failed = ratio is not None and ratio > limit
            wl.setdefault("guards", []).append(
                {
                    "name": f"binary_size_{lang}",
                    "metric": "bytes",
                    "value": nb,
                    "old_value": ob,
                    "ratio": ratio,
                    "limit": limit,
                    "failed": failed,
                }
            )
            if failed:
                alarms.add(
                    "binary_size_regression",
                    f"{lang} binary grew {(ratio - 1) * 100:.2f}% "
                    f"({ob} -> {nb} bytes, limit {manifest['limits']['binary_growth_pct']:.1f}%)",
                    workload=name,
                )
        wl["binary_size"] = sizes
        wl["runtime"] = _runtime_workload(
            manifest, old_meta, old_dir, new_meta, new_dir, name, alarms
        )
        wl["growth"] = _growth_workload(
            manifest, old_meta, old_dir, new_meta, new_dir, name, alarms
        )
        wl["guards"].extend(wl["runtime"].get("guards", []))
        wl["guards"].extend(wl["growth"].get("guards", []))
        if cfg.get("rust_ratio_target") is not None:
            pair = wl["runtime"]["rust_new_vs_new_slime"].get("cpu_ns") or {}
            ratio_info = pair.get("paired_ratio") if "paired_ratio" in pair else None
            measured = ratio_info.get("median") if ratio_info else None
            target = float(cfg["rust_ratio_target"])
            wl["scorecard"] = {
                "row": cfg.get("scorecard_row", "A40"),
                "target_max_ratio": target,
                "measured_cpu_ratio_at_registered_size": measured,
                "meets_target_at_registered_size": (
                    measured is not None and measured <= target
                ),
                "scope": f"registered runtime size {cfg['runtime_args']}; "
                "run the 5M A40 acceptance size separately with the lab oracle",
            }
        report["workloads"][name] = wl
    report["alarms"] = alarms.items
    report["status"] = "PASS" if not alarms.items else "ALARM"
    report["guards_evaluated"] = sum(
        1
        for wl in report["workloads"].values()
        for _ in wl.get("guards", [])
    ) + len(report.get("compile_probe", {}).get("guards", []))
    return report


def render_summary(report: dict) -> str:
    lines = []
    lines.append(
        f"speed-lab {report['status']}: old={report['old_build']['build_id'][:12]} "
        f"new={report['new_build']['build_id'][:12]} "
        f"guards={report['guards_evaluated']} alarms={len(report['alarms'])}"
    )
    cp = report.get("compile_probe", {})
    if cp and not cp.get("skipped"):
        roles = cp["roles"]
        lines.append(
            f"  compile.check: old cpu={stats.fmt_ms(roles['old']['cpu_ns']['median'])} "
            f"instr={roles['old']['instructions'].get('min')} | "
            f"new cpu={stats.fmt_ms(roles['new']['cpu_ns']['median'])} "
            f"instr={roles['new']['instructions'].get('min')}"
        )
    for name, wl in report["workloads"].items():
        rt = wl["runtime"]
        old_cpu = rt["roles"]["old_slime"]["cpu_ns"]["median"]
        new_cpu = rt["roles"]["new_slime"]["cpu_ns"]["median"]
        old_instr = rt["roles"]["old_slime"]["instructions"].get("min")
        new_instr = rt["roles"]["new_slime"]["instructions"].get("min")
        ratio_pair = rt["old_vs_new"].get("cpu_ns", {})
        ratio_summary = ratio_pair.get("paired_ratio") if "paired_ratio" in ratio_pair else None
        ratio_text = stats.pct_range(ratio_summary, 4) if ratio_summary else "n/a"
        lines.append(
            f"  {name}: runtime cpu old={stats.fmt_ms(old_cpu)} new={stats.fmt_ms(new_cpu)} "
            f"ratio={ratio_text} instr_min old={old_instr} new={new_instr}"
        )
        g = wl["growth"]
        for metric in ("instructions", "cpu_ns", "peak_bytes"):
            fit = g["roles"]["new_slime"].get(metric, {})
            if fit.get("available"):
                pts = [
                    str(round(fit["points"][str(s)]["median"], 2))
                    for s in g["sizes"]
                    if fit["points"].get(str(s), {}).get("median") is not None
                ]
                lines.append(
                    f"    growth {metric}: slope={fit['slope']:.3f} "
                    f"4x={fit['endpoint_ratio']:.3f} pts={pts}"
                )
        if "scorecard" in wl:
            sc = wl["scorecard"]
            lines.append(
                f"    scorecard {sc['row']}: slime/rust cpu ratio="
                f"{sc['measured_cpu_ratio_at_registered_size']} target<={sc['target_max_ratio']}"
            )
    if report["alarms"]:
        lines.append("  alarms:")
        for alarm in report["alarms"]:
            wl = f"[{alarm['workload']}] " if alarm.get("workload") else ""
            lines.append(f"    - {alarm['guard']} {wl}{alarm['message']}")
    return "\n".join(lines)
