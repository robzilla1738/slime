"""Plant one compiler fault in a private copy, build it, detect and shrink it.

The private copy is a git repository anchored at the base commit with no
remote, and the planted fault is a real commit on a local branch. A clean
baseline binary is the passing control; the generator check is the detector.
The first minimized failure is filed as a Slime test in the private copy with
an owner, and the result records how many shared changes landed between the
plant and detection.
"""

from __future__ import annotations

import argparse
import shutil
import time
from pathlib import Path

from common import git, run, sha256_file, write_json

FAULTS = {
    "lower_add_to_sub": {
        "file": "crates/slime-lower/src/mir_lower.rs",
        "old": "        BinaryOp::Add => BinOp::CheckedAdd,\n",
        "new": "        BinaryOp::Add => BinOp::CheckedSub,\n",
        "description": "Binary + lowers to checked subtraction",
        "owner": "H09",
        "test": "test \"H15 planted add lowering\" {\n    assert 1 + 2 == 3, \"1 + 2 must be 3\"\n}\n",
    },
}


def shared_changes(repo: Path, base: str) -> int:
    fetched = git(repo, "fetch", "-q", "origin", "v0.1.0/integration", timeout=120)
    if fetched.exit_code:
        return -1
    head = git(repo, "rev-parse", "FETCH_HEAD").stdout.strip()
    count = git(repo, "rev-list", "--count", f"{base}..{head}").stdout.strip()
    return int(count) if count.isdigit() else -1


def plant(args) -> int:
    repo = Path(args.repo).resolve()
    base = args.base
    private = Path(args.private_dir).resolve()
    out = Path(args.out).resolve()
    if private.exists():
        raise RuntimeError(f"{private} already exists; use a fresh private directory")
    private.mkdir(parents=True)
    out.mkdir(parents=True, exist_ok=True)
    fault = FAULTS[args.fault]
    for argv in (["git", "init", "-q", str(private)],
                 ["git", "-C", str(private), "fetch", "-q", "--no-tags", str(repo), base],
                 ["git", "-C", str(private), "checkout", "-q", "-b", f"hunt-planted/{args.fault}", "FETCH_HEAD"],
                 ["git", "-C", str(private), "config", "user.name", "hunt-planted"],
                 ["git", "-C", str(private), "config", "user.email", "hunt-planted@example.invalid"]):
        result = run(argv, timeout=120)
        if result.exit_code:
            raise RuntimeError(f"{argv[0]} failed: {result.stderr.strip()}")
    target = private / fault["file"]
    text = target.read_text(encoding="utf-8")
    if text.count(fault["old"]) != 1:
        raise RuntimeError(f"{fault['file']} does not contain the unique planted anchor")
    target.write_text(text.replace(fault["old"], fault["new"], 1), encoding="utf-8")
    added = run(["git", "-C", str(private), "add", fault["file"]], timeout=180)
    if added.exit_code:
        raise RuntimeError(f"git add failed: {added.stderr.strip()}")
    commit = run(["git", "-C", str(private), "commit", "-q", "-m",
                  f"plant fault {args.fault}: {fault['description']}"], timeout=180)
    if commit.exit_code:
        raise RuntimeError(commit.stderr.strip())
    planted_commit = git(private, "rev-parse", "HEAD").stdout.strip()
    planted_at_changes = shared_changes(repo, base)

    env = {
        "CARGO_PROFILE_DEV_DEBUG": "0",
        "CARGO_INCREMENTAL": "0",
        "CARGO_BUILD_JOBS": str(args.jobs),
    }
    build_started = time.perf_counter()
    build = run(["cargo", "build", "--locked", "--release", "-p", "slime-cli"], cwd=private,
                env=env, timeout=args.build_timeout)
    build_elapsed = round(time.perf_counter() - build_started, 3)
    build_log = out / "build.log"
    build_log.write_text(build.stdout + build.stderr, encoding="utf-8")
    if build.exit_code != 0:
        write_json(out / "report.json", {"ok": False, "stage": "build", "build_exit": build.exit_code,
                                         "build_log_sha256": sha256_file(build_log)})
        raise RuntimeError(f"planted build failed with exit {build.exit_code}")
    mutated_slime = private / "target" / "release" / "slime"
    base_slime = str(Path(args.base_slime).resolve())
    fuzz = str(Path(args.slime_fuzz).resolve())

    def generator_check(slime: str, work: Path) -> dict:
        if work.exists():
            shutil.rmtree(work)
        argv = [fuzz, "check", "--slime", slime, "--dir", str(work), "--seed", str(args.seed),
                "--count", str(args.count), "--engines", "vm,jit,native", "--timeout", "30"]
        started = time.perf_counter()
        result = run(argv, timeout=args.check_timeout)
        return {
            "argv": argv,
            "exit_code": result.exit_code,
            "elapsed_s": round(time.perf_counter() - started, 3),
            "stdout": result.stdout[-2000:],
            "stderr": result.stderr[-2000:],
        }

    base_check = generator_check(base_slime, out / "base-check")
    mutated_check = generator_check(str(mutated_slime), out / "mutated-check")
    detected = mutated_check["exit_code"] != 0 and base_check["exit_code"] == 0
    planted_at_detect_changes = shared_changes(repo, base)

    shrunk_files = sorted((out / "mutated-check").glob("*.shrunk.slime"))
    expected_files = sorted((out / "mutated-check").glob("*.shrunk.expected"))
    test_path = private / "tests" / "h15" / f"planted_{args.fault}.slime"
    test_path.parent.mkdir(parents=True, exist_ok=True)
    test_path.write_text(fault["test"], encoding="utf-8")
    filed_test = run([str(mutated_slime), "test", str(test_path)], cwd=private, timeout=120)
    filed_control = run([base_slime, "test", str(test_path)], cwd=private, timeout=120)
    run(["git", "-C", str(private), "add", str(test_path.relative_to(private))], timeout=30)
    run(["git", "-C", str(private), "commit", "-q", "-m",
         f"test: H15 failing regression for {args.fault} owner={fault['owner']}"], timeout=30)
    test_commit = git(private, "rev-parse", "HEAD").stdout.strip()

    report = {
        "command": "plant_fault",
        "ok": detected and filed_test.exit_code != 0 and filed_control.exit_code == 0,
        "fault": args.fault,
        "description": fault["description"],
        "file": fault["file"],
        "base": base,
        "private_repo": str(private),
        "planted_commit": planted_commit,
        "test_commit": test_commit,
        "owner": fault["owner"],
        "test_file": test_path.relative_to(private).as_posix(),
        "test_sha256": sha256_file(test_path),
        "base_slime_sha256": sha256_file(base_slime),
        "mutated_slime_sha256": sha256_file(mutated_slime),
        "build_elapsed_s": build_elapsed,
        "build_log_sha256": sha256_file(build_log),
        "base_check": base_check,
        "mutated_check": mutated_check,
        "detected": detected,
        "shrunk_program": shrunk_files[0].name if shrunk_files else None,
        "shrunk_program_sha256": sha256_file(shrunk_files[0]) if shrunk_files else None,
        "shrunk_expected": expected_files[0].name if expected_files else None,
        "shrunk_bytes": shrunk_files[0].stat().st_size if shrunk_files else None,
        "filed_test_mutated_exit": filed_test.exit_code,
        "filed_test_mutated_stdout": filed_test.stdout[-500:],
        "filed_test_base_exit": filed_control.exit_code,
        "shared_changes_at_plant": planted_at_changes,
        "shared_changes_at_detection": planted_at_detect_changes,
        "changes_landed_before_detection": (
            planted_at_detect_changes - planted_at_changes
            if planted_at_detect_changes >= 0 and planted_at_changes >= 0 else None),
    }
    write_json(out / "report.json", report)
    print(f"planted {args.fault} commit={planted_commit[:12]} detected={detected} "
          f"shrunk={report['shrunk_program']} bytes={report['shrunk_bytes']} "
          f"filed_test_mutated_exit={filed_test.exit_code} base_exit={filed_control.exit_code} "
          f"changes_before_detection={report['changes_landed_before_detection']}")
    return 0 if report["ok"] else 2


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("plant")
    p.add_argument("--repo", required=True)
    p.add_argument("--base", required=True)
    p.add_argument("--private-dir", required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--slime-fuzz", required=True)
    p.add_argument("--base-slime", required=True)
    p.add_argument("--fault", default="lower_add_to_sub", choices=sorted(FAULTS))
    p.add_argument("--seed", type=int, default=20261229)
    p.add_argument("--count", type=int, default=2)
    p.add_argument("--jobs", type=int, default=4)
    p.add_argument("--build-timeout", type=float, default=1800.0)
    p.add_argument("--check-timeout", type=float, default=300.0)
    p.set_defaults(func=plant)
    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
