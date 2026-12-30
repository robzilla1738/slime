"""Run the independent Core Slime interpreter comparison and four-engine sample.

Uses the H03/H07 harness from a pinned checkout of v0.1.0/next while measuring
the CLI built from the integration commit under test.
"""

from __future__ import annotations

import argparse
import time
from pathlib import Path

from common import read_json, run, sha256_file, write_json


def run_step(argv: list[str], cwd: Path, timeout: float, env: dict[str, str] | None = None) -> tuple[dict, dict | None]:
    started = time.perf_counter()
    result = run(argv, cwd=cwd, timeout=timeout, env=env)
    elapsed = round(time.perf_counter() - started, 3)
    row = {
        "argv": argv,
        "exit_code": result.exit_code,
        "elapsed_s": elapsed,
        "timed_out": result.timed_out,
        "stdout_tail": result.stdout[-500:],
        "stderr_tail": result.stderr[-500:],
    }
    return row, None


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--semantics-repo", required=True)
    parser.add_argument("--slime", required=True)
    parser.add_argument("--out", required=True)
    parser.add_argument("--count", type=int, default=120_000)
    parser.add_argument("--reject-count", type=int, default=10_000)
    parser.add_argument("--backend-cases", type=int, default=1000)
    parser.add_argument("--reject-samples", type=int, default=1000)
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--timeout", type=float, default=900.0)
    args = parser.parse_args(argv)

    semantics = Path(args.semantics_repo).resolve()
    slime = str(Path(args.slime).resolve())
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    runner = "formal/semantics/runner.py"
    base_env = {"SLIME": slime}

    steps = []
    status = {"ok": True, "steps": {}, "failures": []}

    def record(name: str, argv_step: list[str], json_name: str | None, extra_ok=None):
        row, _ = run_step(argv_step, semantics, args.timeout, base_env)
        row["name"] = name
        if json_name:
            path = out / json_name
            row["json"] = path.name if path.exists() else None
            if path.exists():
                data = read_json(path)
                row["result_ok"] = data.get("ok")
        steps.append(row)
        status["steps"][name] = row
        ok = row["exit_code"] == 0 and not row["timed_out"]
        if extra_ok is not None:
            ok = ok and extra_ok(row)
        if not ok and name not in ("uniqueness",):
            status["ok"] = False
            status["failures"].append(name)
        return row

    record("controls", ["python3", "-B", runner, "controls", "--json-out", str(out / "controls.json")],
           "controls.json")
    record("hand", ["python3", "-B", runner, "hand", "--slime", slime, "--out", str(out / "hand"),
                    "--json-out", str(out / "hand.json")], "hand.json")
    interp_row = record("interpreter", ["python3", "-B", runner, "generated", "--out", str(out / "interp"),
                                        "--count", str(args.count), "--workers", str(args.workers),
                                        "--json-out", str(out / "interp.json")], "interp.json")
    interp_data = read_json(out / "interp.json")
    interp_nested = interp_data.get("interpreter") or {}
    if (interp_nested.get("checked_ok") != args.count
            or interp_nested.get("ok") is not True
            or interp_nested.get("mismatches")):
        status["ok"] = False
        status["failures"].append("interpreter-count")
    record("reject_core", ["python3", "-B", runner, "generated", "--mode", "reject", "--out", str(out / "reject"),
                           "--count", str(args.reject_count), "--workers", str(args.workers),
                           "--json-out", str(out / "reject.json")], "reject.json")
    reject_data = read_json(out / "reject.json")
    if reject_data.get("reject_core", {}).get("ok") is not True:
        status["ok"] = False
        status["failures"].append("reject-core")
    record("backends", ["python3", "-B", runner, "generated", "--slime", slime, "--out", str(out / "backends"),
                        "--count", "0", "--backend-cases", str(args.backend_cases),
                        "--batch-size", str(min(1000, args.backend_cases)), "--trap-per-kind", "2",
                        "--reject-slime-samples", str(args.reject_samples),
                        "--backends", "vm,jit,native,wasm", "--json-out", str(out / "backends.json")],
           "backends.json")
    backend_data = read_json(out / "backends.json")
    totals = backend_data.get("backend_batches", {}).get("totals", {})
    for engine in ("vm", "jit", "native", "wasm"):
        if totals.get(engine, {}).get("fail", 0) != 0 or totals.get(engine, {}).get("cases", 0) != args.backend_cases:
            status["ok"] = False
            status["failures"].append(f"backend-{engine}")
    reject_slime = backend_data.get("reject_slime_samples") or {}
    if reject_slime.get("passed") != args.reject_samples or reject_slime.get("checked") != args.reject_samples:
        status["ok"] = False
        status["failures"].append("reject-slime-samples")
    if backend_data.get("trap_samples", {}).get("cases", 0) < 5:
        status["ok"] = False
        status["failures"].append("trap-samples")
    # The H03 uniqueness harness hardcodes its ok flag to the one-million seed target.
    # For this cycle we require at least 100,000 unique nontrapping programs and no collisions.
    unique_row, _ = run_step(["python3", "-B", runner, "uniqueness", "--count", str(args.count),
                              "--workers", str(args.workers), "--json-out", str(out / "uniqueness.json")],
                             semantics, args.timeout, base_env)
    unique_row["name"] = "uniqueness"
    steps.append(unique_row)
    status["steps"]["uniqueness"] = unique_row
    unique_data = read_json(out / "uniqueness.json")
    status["unique_values"] = unique_data.get("unique_values")
    status["value_programs"] = unique_data.get("value_programs")
    status["trap_programs"] = unique_data.get("trap_programs")
    status["value_duplicates"] = unique_data.get("value_duplicates")
    if (unique_data.get("seed_start") != 0
            or unique_data.get("rendered") != args.count
            or unique_data.get("unique_values", 0) < 100_000
            or unique_data.get("cross_status_collisions") != 0):
        status["ok"] = False
        status["failures"].append("uniqueness-cycle-floor")

    report = {
        "command": "interpreter_compare",
        "semantics_repo": str(semantics),
        "semantics_head": run(["git", "-C", str(semantics), "rev-parse", "HEAD"]).stdout.strip(),
        "slime_sha256": sha256_file(slime),
        "count": args.count,
        "reject_count": args.reject_count,
        "backend_cases": args.backend_cases,
        "reject_samples": args.reject_samples,
        "workers": args.workers,
        "ok": status["ok"],
        "failures": status["failures"],
        "interpreter": interp_nested,
        "reject_core": reject_data.get("reject_core"),
        "backend_totals": totals,
        "trap_rows": backend_data.get("trap_samples", {}).get("cases"),
        "reject_slime": {"checked": reject_slime.get("checked"), "passed": reject_slime.get("passed")},
        "uniqueness": {key: unique_data.get(key) for key in
                       ("count", "rendered", "unique", "duplicates", "value_programs", "unique_values",
                        "value_duplicates", "trap_programs", "unique_traps", "trap_duplicates",
                        "cross_status_collisions", "elapsed_s")},
        "steps": steps,
    }
    write_json(out / "report.json", report)
    print(f"interpreter compare: ok={status['ok']} interpreter={interp_nested.get('checked_ok')}/{args.count} "
          f"reject_core={reject_data.get('reject_core', {}).get('checked_ok')}/{args.reject_count} "
          f"unique_values={status['unique_values']} backend_cases={totals} "
          f"reject_slime={reject_slime.get('passed')}/{args.reject_samples} "
          f"failures={status['failures']}")
    return 0 if status["ok"] else 2


if __name__ == "__main__":
    raise SystemExit(main())
