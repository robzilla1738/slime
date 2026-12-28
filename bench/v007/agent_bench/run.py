"""Automated runner for the frozen 30-task Slime v0.0.7 agent repair benchmark."""

import argparse
import hashlib
import json
import subprocess
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
TASKS_DIR = HERE / "tasks"
MANIFEST_PATH = HERE / "manifest.json"


def _sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _extract_diagnostic(stdout: str, stderr: str) -> dict[str, object] | None:
    text = stdout.strip()
    if text.startswith("["):
        try:
            items = json.loads(text)
            if isinstance(items, list) and items:
                first = items[0]
                span = first.get("primary_span") or {}
                return {
                    "code": first.get("code"),
                    "message": first.get("message"),
                    "line": span.get("start_line"),
                    "col": span.get("start_col"),
                }
        except ValueError:
            pass
    if text.startswith("{"):
        try:
            report = json.loads(text)
            for test in report.get("tests", []):
                if not test.get("passed"):
                    return {
                        "code": "TEST_FAILED",
                        "message": test.get("error") or f"test {test.get('name')} failed",
                        "line": None,
                        "col": None,
                    }
        except ValueError:
            pass
    raw = (stderr or stdout).strip()
    if not raw:
        return None
    return {"code": "UNKNOWN", "message": raw.splitlines()[0], "line": None, "col": None}


def evaluate_candidate(cli: Path, task_dir: Path, meta: dict, candidate_path: Path, work: Path) -> dict:
    """Run held-back verify.slime against candidate source in an isolated temp dir."""
    start = time.perf_counter_ns()
    verify_src = (task_dir / "verify.slime").read_text()
    cand_src = candidate_path.read_text()
    combined = work / f"{meta['id']}_{candidate_path.stem}.slime"
    combined.write_text(cand_src.rstrip() + "\n\n" + verify_src)

    # Run `slime check --json` first to capture structured first actionable diagnostic on compile/type/linearity errors.
    check = subprocess.run(
        [str(cli), "check", str(combined), "--json"],
        cwd=work,
        capture_output=True,
        text=True,
        timeout=30,
    )
    if check.returncode != 0:
        elapsed_ms = round((time.perf_counter_ns() - start) / 1_000_000, 3)
        return {
            "task_id": meta["id"],
            "category": meta["category"],
            "passed": False,
            "stage": "check",
            "elapsed_ms": elapsed_ms,
            "first_diagnostic": _extract_diagnostic(check.stdout, check.stderr),
        }

    test = subprocess.run(
        [str(cli), "test", str(combined), "--offline", "--no-record", "--json"],
        cwd=work,
        capture_output=True,
        text=True,
        timeout=30,
    )
    elapsed_ms = round((time.perf_counter_ns() - start) / 1_000_000, 3)
    passed = False
    if test.returncode == 0:
        try:
            report = json.loads(test.stdout)
            passed = report.get("executed", 0) >= 1 and report.get("failed", 1) == 0
        except ValueError:
            passed = False
    return {
        "task_id": meta["id"],
        "category": meta["category"],
        "passed": passed,
        "stage": "test",
        "elapsed_ms": elapsed_ms,
        "first_diagnostic": None if passed else _extract_diagnostic(test.stdout, test.stderr),
    }


def load_tasks() -> list[tuple[Path, dict]]:
    tasks: list[tuple[Path, dict]] = []
    for task_dir in sorted(p for p in TASKS_DIR.iterdir() if p.is_dir()):
        meta = json.loads((task_dir / "task.json").read_text())
        tasks.append((task_dir, meta))
    return tasks


def verify_manifest(tasks: list[tuple[Path, dict]]) -> None:
    if not MANIFEST_PATH.exists():
        raise FileNotFoundError(f"missing {MANIFEST_PATH}; run --write-manifest first")
    manifest = json.loads(MANIFEST_PATH.read_text())
    expected = manifest["files"]
    for task_dir, meta in tasks:
        for name in ("task.json", "broken.slime", "fixed.slime", "wrong.slime", "verify.slime"):
            rel = f"tasks/{task_dir.name}/{name}"
            actual = _sha256(task_dir / name)
            if expected.get(rel) != actual:
                raise AssertionError(f"manifest digest mismatch for {rel}: {actual} != {expected.get(rel)}")
    if len(tasks) != manifest["task_count"]:
        raise AssertionError(f"task count mismatch: {len(tasks)} != {manifest['task_count']}")


def write_manifest(tasks: list[tuple[Path, dict]]) -> None:
    files: dict[str, str] = {}
    by_category: dict[str, int] = {}
    for task_dir, meta in tasks:
        cat = meta["category"]
        by_category[cat] = by_category.get(cat, 0) + 1
        for name in ("task.json", "broken.slime", "fixed.slime", "wrong.slime", "verify.slime"):
            rel = f"tasks/{task_dir.name}/{name}"
            files[rel] = _sha256(task_dir / name)
    manifest = {
        "schema_version": 1,
        "benchmark": "slime-v0.0.7-agent-bench",
        "task_count": len(tasks),
        "categories": dict(sorted(by_category.items())),
        "files": dict(sorted(files.items())),
    }
    MANIFEST_PATH.write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"wrote {MANIFEST_PATH} ({len(tasks)} tasks, {len(files)} pinned files)")


def main() -> None:
    parser = argparse.ArgumentParser(description="Slime v0.0.7 30-task agent repair benchmark")
    parser.add_argument("--cli", type=Path, default=Path("target/release/slime"))
    parser.add_argument("--mode", choices=("self-test", "eval", "write-manifest"), default="self-test")
    parser.add_argument("--candidate-dir", type=Path, help="Directory with <task_id>.slime files for --mode eval")
    parser.add_argument("--out", type=Path, help="Optional JSON report path")
    args = parser.parse_args()

    tasks = load_tasks()
    if args.mode == "write-manifest":
        write_manifest(tasks)
        return

    verify_manifest(tasks)
    cli = args.cli.resolve(strict=True)
    work = Path(tempfile.mkdtemp(prefix="v007-agent-bench-"))

    if args.mode == "eval":
        if args.candidate_dir is None:
            parser.error("--mode eval requires --candidate-dir")
        results = []
        for task_dir, meta in tasks:
            cand = args.candidate_dir / f"{meta['id']}.slime"
            if not cand.exists():
                results.append({
                    "task_id": meta["id"],
                    "category": meta["category"],
                    "passed": False,
                    "stage": "missing",
                    "elapsed_ms": 0.0,
                    "first_diagnostic": {"code": "MISSING_CANDIDATE", "message": str(cand), "line": None, "col": None},
                })
                continue
            results.append(evaluate_candidate(cli, task_dir, meta, cand, work))
        passed = sum(1 for r in results if r["passed"])
        report = {
            "mode": "eval",
            "task_count": len(tasks),
            "passed": passed,
            "failed": len(tasks) - passed,
            "pass_rate": round(passed / len(tasks), 4),
            "results": results,
        }
        if args.out:
            args.out.write_text(json.dumps(report, indent=2) + "\n")
        print(json.dumps({k: v for k, v in report.items() if k != "results"}, indent=2))
        return

    # Self-test: every broken MUST FAIL, every wrong MUST FAIL (0 false accepts), every fixed MUST PASS.
    records = []
    errors = []
    for task_dir, meta in tasks:
        broken_res = evaluate_candidate(cli, task_dir, meta, task_dir / "broken.slime", work)
        wrong_res = evaluate_candidate(cli, task_dir, meta, task_dir / "wrong.slime", work)
        fixed_res = evaluate_candidate(cli, task_dir, meta, task_dir / "fixed.slime", work)
        if broken_res["passed"]:
            errors.append(f"{meta['id']}: broken.slime unexpectedly PASSED")
        if wrong_res["passed"]:
            errors.append(f"{meta['id']}: wrong.slime FALSELY ACCEPTED")
        if not fixed_res["passed"]:
            errors.append(f"{meta['id']}: fixed.slime FAILED -> {fixed_res['first_diagnostic']}")
        if meta.get("expected_broken_code"):
            got_code = (broken_res["first_diagnostic"] or {}).get("code")
            if got_code != meta["expected_broken_code"]:
                errors.append(
                    f"{meta['id']}: expected broken diagnostic {meta['expected_broken_code']!r}, got {got_code!r}"
                )
        records.append({
            "task_id": meta["id"],
            "category": meta["category"],
            "broken": broken_res,
            "wrong": wrong_res,
            "fixed": fixed_res,
        })

    broken_failed = sum(1 for r in records if not r["broken"]["passed"])
    wrong_rejected = sum(1 for r in records if not r["wrong"]["passed"])
    fixed_passed = sum(1 for r in records if r["fixed"]["passed"])
    false_accepts = len(records) - wrong_rejected
    summary = {
        "mode": "self-test",
        "task_count": len(tasks),
        "broken_failed": broken_failed,
        "wrong_rejected": wrong_rejected,
        "false_accepts": false_accepts,
        "fixed_passed": fixed_passed,
        "errors": errors,
    }
    report = {**summary, "records": records}
    if args.out:
        args.out.write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(summary, indent=2))
    if errors:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
