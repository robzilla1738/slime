"""End-to-end proof controls for the speed lab.

Runs the pre-registered controls in `manifest.toml`:
  1. plant a ~2% slowdown in checksum_loop and catch it in 20/20 independent
     comparison runs via the runtime regression guard;
  2. plant a quadratic loop in unique_filter and catch it in 20/20 runs via
     the growth-curve guard;
  3. compare two unchanged builds in 100 runs with zero false alarms.
"""
from __future__ import annotations

import json
import os
import shutil
import time
from pathlib import Path

from . import measure, oracle, stats
from .build import binary_path, build
from .compare import compare_builds
from .manifest import load_manifest
from .plant import copy_workloads_tree, plant_quadratic, plant_slowdown


def _guard_map(guards):
    return {g["name"]: g for g in guards}


def _alarm_summary(report):
    return [
        {
            "guard": a["guard"],
            "workload": a.get("workload"),
            "message": a["message"],
        }
        for a in report["alarms"]
    ]


def _one_off_slime_build(slime_path: Path, source: Path, out_dir: Path, timeout: float) -> Path:
    if out_dir.exists():
        shutil.rmtree(out_dir)
    out_dir.mkdir(parents=True)
    cache = out_dir / "cache"
    cache.mkdir()
    env = dict(os.environ)
    env["LC_ALL"] = "C"
    env["SLIME_CACHE_DIR"] = str(cache)
    res = measure.run_process(
        [str(slime_path), "build", str(source), "--target", "native", "--release", "--out", str(out_dir)],
        env=env,
        timeout=timeout,
    )
    if res["timed_out"] or res["exit_code"] != 0:
        raise RuntimeError(f"calibration build failed: {res['stderr'][-800:]}")
    candidates = [p for p in out_dir.iterdir() if p.is_file() and p.stat().st_mode & 0o111]
    named = [p for p in candidates if p.name == source.stem]
    if named:
        return named[0]
    if len(candidates) == 1:
        return candidates[0]
    raise RuntimeError("calibration build produced no executable")


def _paired_instruction_ratio(
    old_bin: Path, new_bin: Path, arg: str, timeout: float, runs: int = 8
) -> tuple[float, int, int]:
    """Alternate old/new runs and compare minimum retired instructions."""
    old_min = None
    new_min = None
    for i in range(runs):
        first, second = (old_bin, new_bin) if i % 2 == 0 else (new_bin, old_bin)
        for binary in (first, second):
            res = measure.run_process([str(binary), arg], timeout=timeout)
            if res["timed_out"] or res["exit_code"] != 0:
                raise RuntimeError("calibration run failed")
            if res.get("instructions") is None:
                raise RuntimeError(
                    "retired-instruction counter unavailable; cannot calibrate work control"
                )
            count = int(res["instructions"])
            if binary == old_bin:
                old_min = count if old_min is None else min(old_min, count)
            else:
                new_min = count if new_min is None else min(new_min, count)
    if old_min is None or new_min is None or old_min <= 0:
        raise RuntimeError("calibration did not collect both instruction minima")
    return new_min / old_min, old_min, new_min


def _calibrate_slowdown(
    lab_root: Path,
    manifest: dict,
    slime_path: Path,
    baseline_old_dir: Path,
    baseline_old_meta: dict,
    out_dir: Path,
) -> dict:
    target_pct = float(manifest["proof"]["slowdown_target_pct"])
    timeout = float(manifest["limits"]["timeout_seconds"])
    arg = str(manifest["workloads"]["checksum_loop"]["runtime_args"])
    old_bin = binary_path(baseline_old_dir, baseline_old_meta, "checksum_loop", "slime")
    percent = target_pct
    history = []
    observed_pct = None
    best = None
    cal_root = out_dir / "calibration"
    cal_root.mkdir(parents=True, exist_ok=True)
    for attempt in range(5):
        tree = cal_root / f"attempt_{attempt}"
        copy_workloads_tree(lab_root / "workloads", tree)
        plant_slowdown(tree, percent)
        src = tree / "checksum_loop.slime"
        bin_dir = cal_root / f"attempt_{attempt}_out"
        new_bin = _one_off_slime_build(slime_path, src, bin_dir, timeout)
        ratio, old_min, new_min = _paired_instruction_ratio(
            old_bin, new_bin, arg, timeout, runs=12
        )
        observed_pct = (ratio - 1.0) * 100.0
        history.append(
            {
                "attempt": attempt + 1,
                "planted_percent": percent,
                "old_min_instructions": old_min,
                "new_min_instructions": new_min,
                "observed_instruction_pct": observed_pct,
            }
        )
        if best is None or abs(observed_pct - target_pct) < abs(best[1] - target_pct):
            best = (percent, observed_pct)
        if abs(observed_pct - target_pct) <= 0.10:
            break
        if observed_pct <= 0.05:
            raise RuntimeError(
                f"slowdown plant produced no measurable instruction growth ({observed_pct:.3f}%)"
            )
        percent = percent * target_pct / observed_pct
    best_percent, _best_observed = best
    final_tree = out_dir / "workloads" / "slowdown"
    copy_workloads_tree(lab_root / "workloads", final_tree)
    plant_slowdown(final_tree, best_percent)
    for child in cal_root.iterdir():
        if child.is_dir() and child.name.startswith("attempt_"):
            shutil.rmtree(child, ignore_errors=True)
    return {
        "tree": final_tree,
        "percent": best_percent,
        "history": history,
        "observed_instruction_pct": best[1],
    }


def _compact_runtime(report: dict, workload: str):
    wl = report["workloads"][workload]
    rt = wl["runtime"]
    guards = _guard_map(rt.get("guards", []))
    pair = rt.get("old_vs_new", {}).get("cpu_ns", {})
    ratio = pair.get("paired_ratio") if "paired_ratio" in pair else None
    return {
        "guards": {k: {"value": g.get("value"), "limit": g.get("limit"), "failed": g.get("failed")} for k, g in guards.items()},
        "cpu_ratio": ratio.get("median") if ratio else None,
        "cpu_ratio_range": [ratio.get("min"), ratio.get("max")] if ratio else None,
        "instruction_ratio": guards.get("runtime_instruction_work", {}).get("value"),
    }


def _compact_growth(report: dict, workload: str):
    wl = report["workloads"][workload]
    gr = wl["growth"]
    guards = _guard_map(gr.get("guards", []))
    return {
        "guards": {k: {"value": g.get("value"), "limit": g.get("limit"), "failed": g.get("failed")} for k, g in guards.items()},
        "instruction_scaling": guards.get("growth_instruction_scaling", {}).get("value"),
        "cpu_scaling": guards.get("growth_cpu_time_scaling", {}).get("value"),
        "memory_scaling": guards.get("growth_memory_scaling", {}).get("value"),
        "instruction_slope": gr["roles"]["new_slime"]["instructions"].get("slope")
        if gr["roles"]["new_slime"]["instructions"].get("available")
        else None,
    }


def _unchanged_key_values(report: dict):
    out = {}
    cp = report.get("compile_probe", {})
    if cp and not cp.get("skipped"):
        for g in cp.get("guards", []):
            if g["name"] == "compile_work_growth":
                out["compile_check_instr_ratio"] = g["value"]
                break
    checksum = _compact_runtime(report, "checksum_loop")
    out["checksum_instr_ratio"] = checksum["instruction_ratio"]
    out["checksum_cpu_ratio"] = checksum["cpu_ratio"]
    sort = _compact_runtime(report, "sort_values")
    out["sort_instr_ratio"] = sort["instruction_ratio"]
    out["sort_cpu_ratio"] = sort["cpu_ratio"]
    out["checksum_growth_instr_scaling"] = _compact_growth(report, "checksum_loop")["instruction_scaling"]
    out["unique_growth_instr_scaling"] = _compact_growth(report, "unique_filter")["instruction_scaling"]
    out["sort_growth_instr_scaling"] = _compact_growth(report, "sort_values")["instruction_scaling"]
    out["checksum_growth_cpu_scaling"] = _compact_growth(report, "checksum_loop")["cpu_scaling"]
    out["unique_growth_cpu_scaling"] = _compact_growth(report, "unique_filter")["cpu_scaling"]
    out["sort_growth_cpu_scaling"] = _compact_growth(report, "sort_values")["cpu_scaling"]
    return out


def _range_summary(values_by_key: dict) -> dict:
    return {k: stats.summarize(v) for k, v in values_by_key.items()}


def prove(
    lab_root: Path,
    *,
    slime_path: Path,
    out_dir: Path,
    oracle_cache: Path | None = None,
) -> dict:
    lab_root = Path(lab_root).resolve()
    manifest = load_manifest(lab_root)
    slime_path = Path(slime_path).resolve()
    if not slime_path.is_file():
        raise FileNotFoundError(f"slime compiler not found: {slime_path}")
    out_dir = Path(out_dir).resolve()
    if out_dir.exists() and any(out_dir.iterdir()):
        raise FileExistsError(f"proof output directory is not empty: {out_dir}")
    out_dir.mkdir(parents=True, exist_ok=True)
    builds_dir = out_dir / "builds"
    workloads_dir = out_dir / "workloads"
    builds_dir.mkdir()
    workloads_dir.mkdir()
    if oracle_cache is None:
        oracle_cache = out_dir / "oracle-cache"
    oracle_cache = Path(oracle_cache)
    timeout = float(manifest["limits"]["timeout_seconds"])
    proof_cfg = manifest["proof"]
    n_slow = int(proof_cfg["slowdown_trials"])
    n_quad = int(proof_cfg["quadratic_trials"])
    n_unchanged = int(proof_cfg["unchanged_trials"])
    started = time.monotonic()

    print("building baseline old/new and controls ...", flush=True)
    base_old_meta = build(
        lab_root,
        role="old",
        slime_path=slime_path,
        workloads_dir=lab_root / "workloads",
        out_dir=builds_dir / "baseline_old",
        oracle_cache=oracle_cache,
    )
    base_new_meta = build(
        lab_root,
        role="new",
        slime_path=slime_path,
        workloads_dir=lab_root / "workloads",
        out_dir=builds_dir / "baseline_new",
        oracle_cache=oracle_cache,
    )

    cal = _calibrate_slowdown(
        lab_root, manifest, slime_path, builds_dir / "baseline_old", base_old_meta, out_dir
    )
    slowdown_meta = build(
        lab_root,
        role="new",
        slime_path=slime_path,
        workloads_dir=cal["tree"],
        out_dir=builds_dir / "slowdown",
        oracle_cache=oracle_cache,
    )
    old_bin = binary_path(builds_dir / "baseline_old", base_old_meta, "checksum_loop", "slime")
    slow_bin = binary_path(builds_dir / "slowdown", slowdown_meta, "checksum_loop", "slime")
    arg = str(manifest["workloads"]["checksum_loop"]["runtime_args"])
    final_ratio, old_min, slow_min = _paired_instruction_ratio(
        old_bin, slow_bin, arg, timeout, runs=12
    )
    observed_slow_pct = (final_ratio - 1.0) * 100.0
    if not (
        float(proof_cfg["slowdown_min_pct"])
        <= observed_slow_pct
        <= float(proof_cfg["slowdown_max_pct"])
    ):
        raise RuntimeError(
            f"planted slowdown observed {observed_slow_pct:.3f}% outside registered range "
            f"{proof_cfg['slowdown_min_pct']}..{proof_cfg['slowdown_max_pct']}%"
        )

    quad_tree = workloads_dir / "quadratic"
    copy_workloads_tree(lab_root / "workloads", quad_tree)
    plant_quadratic(quad_tree)
    quadratic_meta = build(
        lab_root,
        role="new",
        slime_path=slime_path,
        workloads_dir=quad_tree,
        out_dir=builds_dir / "quadratic",
        oracle_cache=oracle_cache,
    )

    trials_log = out_dir / "trials.jsonl"
    log_fh = trials_log.open("w", encoding="utf-8")

    def run_trial(group: str, index: int, old_build: Path, new_build: Path):
        report = compare_builds(
            lab_root,
            manifest,
            old_build,
            new_build,
            slime_path,
            slime_path,
        )
        log_fh.write(
            json.dumps(
                {
                    "group": group,
                    "trial": index,
                    "status": report["status"],
                    "alarms": _alarm_summary(report),
                },
                sort_keys=True,
            )
            + "\n"
        )
        log_fh.flush()
        return report

    slowdown_trials = []
    print(f"slowdown proof: {n_slow} trials ...", flush=True)
    for i in range(1, n_slow + 1):
        report = run_trial("slowdown", i, builds_dir / "baseline_old", builds_dir / "slowdown")
        alarms = _alarm_summary(report)
        caught_runtime = any(
            a["guard"] == "runtime_regression" and a.get("workload") == "checksum_loop"
            for a in alarms
        )
        correctness_clean = not any(a["guard"] == "correctness" for a in alarms)
        compact = _compact_runtime(report, "checksum_loop")
        slowdown_trials.append(
            {
                "trial": i,
                "caught_runtime": caught_runtime,
                "correctness_clean": correctness_clean,
                "alarms": alarms,
                **compact,
            }
        )
        print(
            f"  slowdown {i}/{n_slow}: caught={caught_runtime} "
            f"instr_ratio={compact['instruction_ratio']} cpu_ratio={compact['cpu_ratio']}",
            flush=True,
        )

    quadratic_trials = []
    print(f"quadratic proof: {n_quad} trials ...", flush=True)
    for i in range(1, n_quad + 1):
        report = run_trial("quadratic", i, builds_dir / "baseline_old", builds_dir / "quadratic")
        alarms = _alarm_summary(report)
        caught_growth = any(
            a["guard"] == "growth_regression" and a.get("workload") == "unique_filter"
            for a in alarms
        )
        correctness_clean = not any(a["guard"] == "correctness" for a in alarms)
        compact = _compact_growth(report, "unique_filter")
        quadratic_trials.append(
            {
                "trial": i,
                "caught_growth": caught_growth,
                "correctness_clean": correctness_clean,
                "alarms": alarms,
                **compact,
            }
        )
        print(
            f"  quadratic {i}/{n_quad}: caught={caught_growth} "
            f"instr_scaling={compact['instruction_scaling']} cpu_scaling={compact['cpu_scaling']}",
            flush=True,
        )

    unchanged_trials = []
    key_values = {}
    print(f"unchanged proof: {n_unchanged} trials ...", flush=True)
    for i in range(1, n_unchanged + 1):
        report = run_trial("unchanged", i, builds_dir / "baseline_old", builds_dir / "baseline_new")
        alarms = _alarm_summary(report)
        keys = _unchanged_key_values(report)
        for k, v in keys.items():
            if v is not None:
                key_values.setdefault(k, []).append(v)
        unchanged_trials.append(
            {
                "trial": i,
                "false_alarm": bool(alarms),
                "alarms": alarms,
                "keys": keys,
            }
        )
        if i % 10 == 0 or i == 1 or alarms:
            print(
                f"  unchanged {i}/{n_unchanged}: alarms={len(alarms)} "
                f"instr_ratio={keys.get('checksum_instr_ratio')}",
                flush=True,
            )
    log_fh.close()

    slow_caught = sum(1 for t in slowdown_trials if t["caught_runtime"])
    slow_clean = sum(1 for t in slowdown_trials if t["correctness_clean"])
    quad_caught = sum(1 for t in quadratic_trials if t["caught_growth"])
    quad_clean = sum(1 for t in quadratic_trials if t["correctness_clean"])
    false_alarms = sum(1 for t in unchanged_trials if t["false_alarm"])
    passed = (
        slow_caught == n_slow
        and quad_caught == n_quad
        and false_alarms == 0
        and slow_clean == n_slow
        and quad_clean == n_quad
    )
    elapsed = time.monotonic() - started

    def guard_range(records, key):
        vals = [r.get(key) for r in records if r.get(key) is not None]
        return stats.summarize(vals) if vals else None

    summary = {
        "schema": "slime-speed-lab.proof.v1",
        "manifest_sha256": manifest["_manifest_sha256"],
        "oracle_sha256": oracle.source_sha256(),
        "compiler": measure.tool_identity(slime_path),
        "host": measure.host_info(),
        "build_ids": {
            "baseline_old": base_old_meta["build_id"],
            "baseline_new": base_new_meta["build_id"],
            "slowdown": slowdown_meta["build_id"],
            "quadratic": quadratic_meta["build_id"],
        },
        "baseline_compiler_sha256": base_old_meta["compilers"]["slime"]["sha256"],
        "baseline_new_compiler_sha256": base_new_meta["compilers"]["slime"]["sha256"],
        "source_control": base_old_meta.get("source_control"),
        "calibration": {
            "target_percent": float(proof_cfg["slowdown_target_pct"]),
            "planted_percent": cal["percent"],
            "history": cal["history"],
            "final_observed_instruction_pct": observed_slow_pct,
            "final_old_min_instructions": old_min,
            "final_new_min_instructions": slow_min,
        },
        "results": {
            "slowdown": {
                "trials": n_slow,
                "caught_by_runtime_guard": slow_caught,
                "correctness_clean": slow_clean,
                "instruction_ratio": guard_range(slowdown_trials, "instruction_ratio"),
                "cpu_ratio": guard_range(slowdown_trials, "cpu_ratio"),
                "trials_detail": slowdown_trials,
            },
            "quadratic": {
                "trials": n_quad,
                "caught_by_growth_guard": quad_caught,
                "correctness_clean": quad_clean,
                "instruction_scaling": guard_range(quadratic_trials, "instruction_scaling"),
                "cpu_scaling": guard_range(quadratic_trials, "cpu_scaling"),
                "memory_scaling": guard_range(quadratic_trials, "memory_scaling"),
                "instruction_slope": guard_range(quadratic_trials, "instruction_slope"),
                "trials_detail": quadratic_trials,
            },
            "unchanged": {
                "trials": n_unchanged,
                "false_alarms": false_alarms,
                "key_ranges": _range_summary(key_values),
                "trials_detail": unchanged_trials,
            },
        },
        "pass": passed,
        "elapsed_seconds": elapsed,
    }
    (out_dir / "proof-summary.json").write_text(
        json.dumps(summary, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    print(
        f"proof {'PASS' if passed else 'FAIL'}: "
        f"slowdown {slow_caught}/{n_slow}, quadratic {quad_caught}/{n_quad}, "
        f"unchanged false alarms {false_alarms}/{n_unchanged}, {elapsed:.1f}s",
        flush=True,
    )
    return summary
