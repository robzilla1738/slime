"""Exercise the frozen exam contract with synthetic outcome records."""
from copy import deepcopy
from pathlib import Path
import json
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path.cwd() / "tools"))
from ci_everyday import load_cases, score


def attempt(case, ok):
    success = dict(returncode=0, timed_out=False, stdout=case["expected_stdout"])
    runs = {backend: success.copy() for backend in ("vm", "jit", "native")}
    if not ok:
        runs["native"]["stdout"] += "!"
    return dict(check=success, runs=runs)


def frozen_copy():
    with tempfile.TemporaryDirectory(prefix="r18-everyday-") as directory:
        root = Path(directory)
        gate = Path("tools/ci_everyday.py")
        audit = Path("docs/v0.1.0/evidence/0.0.10/everyday.txt")
        corpus = Path("bench/v010/failure-corpus")
        exam = Path("bench/v009/everyday")
        shutil.copytree(exam, root / exam)
        for path in (gate, corpus / "inventory/everyday_sets.json", corpus / "check_everyday.py"):
            (root / path.parent).mkdir(parents=True, exist_ok=True)
            shutil.copy(path, root / path)

        def verify():
            return subprocess.run(
                [sys.executable, "-B", "-c", "import ci_everyday; ci_everyday.load_cases()"],
                cwd=root / "tools", capture_output=True, timeout=30, text=True,
            )

        missing = verify()
        assert missing.returncode and "everyday.txt" in missing.stderr, missing
        (root / audit.parent).mkdir(parents=True)
        shutil.copy(audit, root / audit)
        assert verify().returncode == 0
        cases = json.loads((root / exam / "manifest.json").read_bytes())
        path = next(root / exam / case["path"] for case in cases
                    if (root / exam / case["path"]).is_file())
        path.write_bytes(path.read_bytes() + b" ")
        drift = verify()
        assert drift.returncode and "frozen program hash changed" in drift.stderr, drift


def main():
    frozen_copy()
    cases = load_cases()
    rows = [
        dict(id=key, source=case["source"], sha256=case["sha256"],
             first_try=attempt(case, case["status"] == "PASS"),
             one_fix=attempt(case, case["status"] == "FIX_PASS"))
        for key, case in reversed(cases.items())
    ]
    assert len(cases) == 40
    base = score(cases, rows, repairs=True)
    skipped = score(cases, rows, repairs=False)
    assert base["first_try_all3"] == skipped["first_try_all3"] == 30
    assert skipped["one_fix_all3"] is None and skipped["repaired_ids"] is None
    assert base["one_fix_all3"] == 30 + sum(c["status"] == "FIX_PASS" for c in cases.values())

    def index(status):
        return next(i for i, r in enumerate(rows) if cases[r["id"]]["status"] == status)

    passed, failed = index("PASS"), index("FAIL")

    def reject(modified, name):
        try:
            score(cases, modified, repairs=False)
        except ValueError:
            return
        raise AssertionError(name)

    reject(rows[:-1], "omitted outcome")
    reject([*rows[:-1], rows[0]], "duplicate")
    changed = deepcopy(rows)
    changed[passed]["first_try"]["runs"]["vm"]["stdout"] += "!"
    changed[failed]["first_try"] = attempt(cases[rows[failed]["id"]], True)
    reject(changed, "same score, different passes")
    for key in (passed, failed):
        changed = deepcopy(rows)
        changed[key]["sha256"] = "0" * 64
        reject(changed, "digest mismatch")
    for backend in ("vm", "jit", "native"):
        for field, value in [("timed_out", True), ("returncode", 1), ("stdout", "disagreement")]:
            changed = deepcopy(rows)
            run = changed[passed]["first_try"]["runs"][backend]
            run["exact_match"] = True
            run[field] = value
            reject(changed, f"{backend} {field}")

    changed = deepcopy(rows)
    changed[failed]["one_fix"] = attempt(cases[rows[failed]["id"]], True)
    improved = score(cases, changed, repairs=True)
    assert improved["one_fix_all3"] == base["one_fix_all3"] + 1
    assert score(cases, changed, repairs=False) == skipped
    print("PASS frozen IDs, digests, per-engine outcomes and repair measurement")


if __name__ == "__main__":
    main()
