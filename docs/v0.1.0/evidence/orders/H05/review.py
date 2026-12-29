"""Public-only negative scoring controls. Run from the source root."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def run_checks(compiler: str, revision: str) -> None:
    tools = Path("exam/v010/tools")
    grader = [sys.executable, "-B", tools / "score.py", "--slime", compiler,
              "--compiler-commit", revision, "--backends", "vm"]
    with tempfile.TemporaryDirectory(prefix="h05-review-") as work:
        task = Path(work) / "T001"
        subprocess.run([sys.executable, "-B", tools / "stage.py", "--task", "T001",
                        "--out", task], check=True, capture_output=True)
        public = json.loads(next(tools.parent.glob("tasks/T001_*.json")).read_text())
        unit = task / "src/main.slime"
        unit.write_text('fn main() { println("constant") }\n')
        repeated = subprocess.run([sys.executable, "-B", tools / "stage.py", "--task", "T001",
                                   "--out", task], capture_output=True, text=True)
        assert repeated.returncode == 2 and "new directory" in repeated.stderr
        assert 'println("constant")' in unit.read_text()
        grader.extend(["--answer-dir", work])

        def score(ids, status, env=None):
            run = subprocess.run([*grader, "--only", ids], env=env,
                                 capture_output=True, text=True, timeout=60)
            assert run.returncode == status, (ids, run.returncode)
            return run

        env = os.environ.copy()
        env.pop("SLIME_EXAM_PRIVATE", None)
        assert "SLIME_EXAM_PRIVATE" in score("T001", 2, env).stderr
        assert "unknown task ID" in score("T001,T999", 2).stderr

        # A duplicate ID must not earn or consume a second task.
        assert "distinct task IDs" in score("T001,T001", 2).stderr
        result = score("T001", 1)
        assert result.stdout.count("[FAIL] T001 ") == 1
        assert '"tasks_total": 1' in result.stdout
        assert '"tasks_check_failed": 0' in result.stdout
        assert '"tasks_passed": 0' in result.stdout
        assert "failing cases" in result.stdout

        # A single byte beyond the published answer limit must block grading.
        limit = public["limits"]["source_bytes"]
        size = sum(p.stat().st_size for p in task.rglob("*") if p.is_file())
        assert size < limit
        unit.write_bytes(unit.read_bytes() + b" " * (limit + 1 - size))
        result = score("T001", 1)
        assert f"source bytes {limit + 1} > {limit}" in result.stdout
        assert '"tasks_check_failed": 0' in result.stdout
        print("PASS stale stage, missing bundle, mixed unknown ID, duplicate ID, wrong stdout and one-byte oversize")


if __name__ == "__main__":
    run_checks(*sys.argv[1:])
