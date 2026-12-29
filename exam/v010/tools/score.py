#!/usr/bin/env python3
"""Score answers against the frozen 200-program Slime v0.1.0 final exam.

The scorer refuses to run unless FREEZE.json matches every file on disk.  It
runs each task's public and hidden cases on VM, JIT and native, checks exact
stdout and exit code, enforces per-task time, memory, output and native binary
size limits, and records raw timings plus the exact compiler build identity.

Usage:
  python3 -B exam/v010/tools/score.py --slime target/release/slime \
      --answer-dir exam/v010/reference --out target/exam-score.json
"""
from __future__ import annotations

import argparse
import datetime as _dt
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import freeze_lib
import challenge_data

EXAM_ROOT = freeze_lib.ROOT
TASKS_DIR = EXAM_ROOT / "tasks"
HIDDEN_DIR = EXAM_ROOT / "hidden"
BACKENDS = ("vm", "jit", "native")


def utc_now() -> str:
    return _dt.datetime.now(_dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def run_cmd(cmd, *, cwd=None, stdin_bytes=b"", env=None, timeout=10.0, time_file=None):
    """Run a command, measuring wall time and optionally peak RSS with time(1)."""
    argv = list(cmd)
    if env is None:
        env = make_case_env({})
    if time_file is not None and shutil.which("/usr/bin/time"):
        if sys.platform == "darwin":
            argv = ["/usr/bin/time", "-l", "-o", str(time_file), "--"] + argv
        else:
            argv = ["/usr/bin/time", "-v", "-o", str(time_file), "--"] + argv
    t0 = time.monotonic()
    try:
        proc = subprocess.run(
            argv,
            cwd=str(cwd) if cwd else None,
            input=stdin_bytes,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=timeout,
            check=False,
        )
        timed_out = False
        rc = proc.returncode
        out = proc.stdout
        err = proc.stderr
    except subprocess.TimeoutExpired as exc:
        timed_out = True
        rc = -999
        out = exc.stdout if isinstance(exc.stdout, bytes) else b""
        err = exc.stderr if isinstance(exc.stderr, bytes) else b""
    elapsed_ms = round((time.monotonic() - t0) * 1000.0, 2)
    peak_kib = None
    if time_file is not None and Path(time_file).is_file():
        text = Path(time_file).read_text(encoding="utf-8", errors="replace")
        if sys.platform == "darwin":
            m = re.search(r"(\d+)\s+maximum resident set size", text)
            if m:
                peak_kib = int(m.group(1)) // 1024
        else:
            m = re.search(r"Maximum resident set size \(kbytes\):\s*(\d+)", text)
            if m:
                peak_kib = int(m.group(1))
    return {
        "returncode": rc,
        "stdout": out.decode("utf-8", errors="surrogateescape"),
        "stdout_bytes": len(out),
        "stderr": err.decode("utf-8", errors="replace"),
        "timed_out": timed_out,
        "elapsed_ms": elapsed_ms,
        "peak_rss_kib": peak_kib,
    }


def run_interpreted(cmd: list[str], **options) -> dict:
    """Separate a text program's stdout from its printed return value."""
    result = run_cmd([*cmd, "--json"], **options)
    if result["returncode"] != 0:
        # commands.rs refuses JSON before execution when the MIR owns stdout.
        # Only this exact preflight response authorizes the raw stream.
        exclusive = "error: Stdio.write_bytes needs exclusive access to stdout. Remove --json"
        if result["returncode"] == 1 and result["stdout"] == "" and result["stderr"].strip() == exclusive:
            raw = run_cmd(cmd, **options)
            raw["elapsed_ms"] = raw.get("elapsed_ms", 0) + result.get("elapsed_ms", 0)
            return raw
        return result
    try:
        output = json.loads(result["stdout"])["stdout"]
        if not isinstance(output, str):
            raise TypeError("expected string stdout")
        result["stdout_bytes"] = len(output.encode("utf-8"))
        result["stdout"] = output
    except (ValueError, KeyError, TypeError) as exc:
        result["returncode"] = -1
        result["stderr"] = f"invalid slime run response: {exc}"
    return result


def make_case_env(case: dict) -> dict:
    env = os.environ.copy()
    extra = case.get("env")
    if isinstance(extra, dict):
        for k, v in extra.items():
            env[str(k)] = str(v)
    env.pop("SLIME_EXAM_PRIVATE", None)
    return env


def prepare_workdir(case: dict, caps: list[str], root: Path) -> tuple[Path, Path, dict, Path | None]:
    """Create an isolated cwd/FS fixture directory and native grant env."""
    cwd = root / "cwd"
    cwd.mkdir(parents=True, exist_ok=True)
    fs_root = None
    if "Fs" in caps or case.get("files"):
        fs_root = root / "fsroot"
        fs_root.mkdir(parents=True, exist_ok=True)
        files = case.get("files") or {}
        for rel, content in files.items():
            dest = fs_root / str(rel)
            dest.parent.mkdir(parents=True, exist_ok=True)
            if isinstance(content, bytes):
                dest.write_bytes(content)
            else:
                dest.write_text(str(content), encoding="utf-8")
    flags = []
    native_env = {}
    if fs_root is not None:
        flags += ["--grant-fs", str(fs_root)]
        native_env["SLIME_GRANT_FS_ROOT"] = str(fs_root)
    if "Net" in caps:
        flags += ["--grant-net", "loopback"]
        native_env["SLIME_GRANT_NET"] = "loopback"
    if "Db" in caps:
        flags += ["--grant-db", ":memory:"]
        native_env["SLIME_GRANT_DB"] = ":memory:"
    return cwd, fs_root, {"flags": flags, "native_env": native_env}, fs_root


def check_expected_files(case: dict, fs_root: Path | None) -> list[str]:
    errors = []
    want = case.get("expected_files") or {}
    if not isinstance(want, dict) or not want:
        return errors
    if fs_root is None:
        return ["expected_files without Fs fixture root"]
    for rel, expected in want.items():
        p = fs_root / str(rel)
        if not p.is_file():
            errors.append(f"expected file missing: {rel}")
            continue
        got = p.read_text(encoding="utf-8")
        if got != str(expected):
            errors.append(f"expected file mismatch: {rel}")
    return errors


def load_case_list(task_id: str, task: dict) -> list[dict]:
    public = []
    for idx, c in enumerate(task.get("public_cases") or []):
        cc = dict(c)
        cc["name"] = cc.get("name") or f"public-{idx + 1}"
        cc["visibility"] = "public"
        public.append(cc)
    hidden_path = HIDDEN_DIR / f"{task_id}.json"
    if not hidden_path.is_file():
        raise RuntimeError(f"missing hidden cases for {task_id}")
    hidden_doc = json.loads(hidden_path.read_text(encoding="utf-8"))
    hidden = []
    cases = hidden_doc["cases"] + challenge_data.frozen()[task_id]
    for idx, c in enumerate(cases):
        cc = dict(c)
        cc["name"] = cc.get("name") or f"hidden-{idx + 1}"
        cc["visibility"] = "hidden"
        hidden.append(cc)
    return public + hidden


def valid_rss(peak_kib: int | None, limit_mib: int) -> bool:
    return peak_kib is not None and 0 < peak_kib <= limit_mib * 1024


def select_tasks(tasks: list[dict], request: str | None) -> list[dict]:
    if request is None:
        return tasks
    ids = [item.strip() for item in request.split(",")]
    if not all(ids) or len(ids) != len(set(ids)):
        raise ValueError("select one or more distinct task IDs")
    selected = [task for task in tasks if task["id"] in ids]
    if len(selected) != len(ids):
        raise ValueError("unknown task ID")
    return selected


def score_task(task: dict, answer_dir: Path, slime: Path, backends: list[str], host_meta: dict) -> dict:
    tid = str(task["id"])
    caps = list(task.get("capabilities") or [])
    limits = task["limits"]
    source_answer = answer_dir / tid
    answer = source_answer
    result = {
        "id": tid,
        "slug": task.get("slug"),
        "category": task.get("category"),
        "rust_shape": bool(task.get("rust_shape")),
        "answer": str(answer),
        "limits": limits,
        "check_ok": False,
        "check": None,
        "cases": [],
        "backends": {},
        "passed": False,
    }
    if not (answer / "slime.toml").is_file():
        result["error"] = "missing slime.toml"
        return result
    entry = task.get("entry") or "src/main.slime"
    if not (answer / entry).is_file():
        result["error"] = f"missing {entry}"
        return result
    # Work on a copy so grading never writes slime.lock or build artifacts into
    # a frozen answer directory (and freeze verification stays meaningful).
    work_root = Path(tempfile.mkdtemp(prefix=f"slime_exam_answer_{tid}_"))
    answer = work_root / tid
    shutil.copytree(source_answer, answer)
    result["answer"] = tid
    source_bytes = sum(
        p.stat().st_size for p in source_answer.rglob("*") if p.is_file()
    )
    result["source_bytes"] = source_bytes
    source_limit = limits.get("source_bytes")
    source_ok = source_limit is None or source_bytes <= int(source_limit)
    result["source_size_ok"] = source_ok

    check = run_cmd([str(slime), "check", str(answer)], timeout=30.0)
    result["check"] = check
    result["check_ok"] = check["returncode"] == 0 and not check["timed_out"]
    if not result["check_ok"]:
        result["passed"] = False
        return result

    try:
        cases = load_case_list(tid, task)
    except Exception as exc:  # noqa: BLE001
        result["error"] = str(exc)
        return result
    result["cases_total"] = len(cases)
    if not source_ok:
        result["error"] = f"source bytes {source_bytes} > {source_limit}"
        return result

    # Native release build once per task.
    native_bin = None
    native_bin_bytes = None
    native_build_error = None
    if "native" in backends:
        with tempfile.TemporaryDirectory(prefix=f"slime_exam_build_{tid}_") as td:
            out_dir = Path(td) / "out"
            build = run_cmd(
                [str(slime), "build", str(answer), "--release", "--target", "native", "--out", str(out_dir)],
                timeout=120.0,
            )
            if build["returncode"] == 0 and not build["timed_out"]:
                candidates = sorted(
                    p for p in out_dir.rglob("*")
                    if p.is_file() and os.access(p, os.X_OK)
                )
                if not candidates:
                    candidates = sorted(p for p in out_dir.rglob("*") if p.is_file())
                if candidates:
                    # Prefer the largest executable artifact (the linked program).
                    chosen = max(candidates, key=lambda p: p.stat().st_size)
                    native_bin_bytes = chosen.stat().st_size
                    # Keep a copy outside the temp dir while cases run.
                    keep_dir = Path(tempfile.mkdtemp(prefix=f"slime_exam_bin_{tid}_"))
                    dest = keep_dir / chosen.name
                    shutil.copy2(chosen, dest)
                    native_bin = dest
                else:
                    native_build_error = "native build produced no artifact"
            else:
                native_build_error = (build.get("stderr") or build.get("stdout") or "build failed")[:2000]
            result["native_build"] = {
                "ok": native_build_error is None,
                "error": native_build_error,
                "stdout": build.get("stdout", "")[:2000],
                "stderr": build.get("stderr", "")[:2000],
                "elapsed_ms": build.get("elapsed_ms"),
            }
    result["native_binary_bytes"] = native_bin_bytes
    binary_limit = limits.get("binary_bytes")
    result["binary_size_ok"] = (
        native_bin_bytes is not None and (binary_limit is None or native_bin_bytes <= int(binary_limit))
    )

    case_rows = []
    backend_ok = {b: True for b in backends}
    for case in cases:
        row = {
            "name": str(case["name"]),
            "visibility": case.get("visibility", "public"),
            "runs": {},
        }
        stdin_text = case.get("stdin", "")
        stdin_bytes = stdin_text.encode("utf-8") if isinstance(stdin_text, str) else bytes(stdin_text)
        expected_stdout = str(case.get("expected_stdout", ""))
        expected_exit = int(case.get("expected_exit", 0))
        output_limit = limits.get("stdout_bytes")
        time_limit = float(limits.get("time_ms", 2000))
        for backend in backends:
            with tempfile.TemporaryDirectory(prefix=f"slime_exam_run_{tid}_") as td:
                root = Path(td)
                cwd, fs_root, grants, _ = prepare_workdir(case, caps, root)
                env = make_case_env(case)
                if backend == "native":
                    if native_bin is None:
                        row["runs"][backend] = {
                            "ok": False,
                            "error": native_build_error or "no native binary",
                        }
                        backend_ok[backend] = False
                        continue
                    env.update(grants["native_env"])
                    cmd = [str(native_bin)]
                    time_file = root / "time.txt"
                    res = run_cmd(
                        cmd,
                        cwd=cwd,
                        stdin_bytes=stdin_bytes,
                        env=env,
                        timeout=max(time_limit / 1000.0 + 3.0, 5.0),
                        time_file=time_file,
                    )
                else:
                    cmd = [
                        str(slime),
                        "run",
                        str(answer),
                        "--backend",
                        backend,
                        "--no-record",
                        *grants["flags"],
                    ]
                    res = run_interpreted(
                        cmd,
                        cwd=cwd,
                        stdin_bytes=stdin_bytes,
                        env=env,
                        timeout=max(time_limit / 1000.0 + 3.0, 5.0),
                    )
                file_errors = check_expected_files(case, fs_root)
                ok = (
                    not res["timed_out"]
                    and res["returncode"] == expected_exit
                    and res["stdout"] == expected_stdout
                    and res["elapsed_ms"] <= time_limit
                    and (output_limit is None or res["stdout_bytes"] <= int(output_limit))
                    and not file_errors
                )
                mem_ok = backend != "native" or valid_rss(res["peak_rss_kib"], limits["memory_mib"])
                ok = ok and mem_ok
                entry_res = {
                    "ok": ok,
                    "returncode": res["returncode"],
                    "timed_out": res["timed_out"],
                    "elapsed_ms": res["elapsed_ms"],
                    "peak_rss_kib": res["peak_rss_kib"],
                    "mem_ok": mem_ok,
                    "stdout_bytes": res["stdout_bytes"],
                    "stdout_match": res["stdout"] == expected_stdout,
                    "expected_exit": expected_exit,
                    "file_errors": file_errors,
                }
                if not ok:
                    entry_res["stdout"] = res["stdout"][:4000]
                    entry_res["stderr"] = res["stderr"][:4000]
                    entry_res["expected_stdout"] = expected_stdout[:4000]
                row["runs"][backend] = entry_res
                if not ok:
                    backend_ok[backend] = False
        row["ok"] = all(bool(r.get("ok")) for r in row["runs"].values())
        case_rows.append(row)
    result["cases"] = case_rows
    result["cases_passed"] = sum(1 for r in case_rows if r["ok"])
    for backend in backends:
        result["backends"][backend] = backend_ok[backend]
    if native_bin is not None:
        try:
            native_bin.parent.parent  # noqa: B018 - keep path alive until cleanup below
        finally:
            pass
    # Clean copied native binary and temporary answer copy.
    if native_bin is not None:
        shutil.rmtree(native_bin.parent, ignore_errors=True)
    shutil.rmtree(work_root, ignore_errors=True)
    result["size_ok"] = bool(result.get("binary_size_ok")) if "native" in backends else True
    result["passed"] = (
        result["check_ok"]
        and all(backend_ok[b] for b in backends)
        and (result["size_ok"] if "native" in backends else True)
    )
    return result


def compiler_identity(slime: Path) -> dict:
    meta = {
        "path": slime.name,
        "sha256": sha256_file(slime) if slime.is_file() else None,
        "version_output": None,
        "git_commit": None,
        "host": {
            "platform": platform.platform(),
            "machine": platform.machine(),
            "python": platform.python_version(),
        },
    }
    if slime.is_file():
        ver = run_cmd([str(slime), "--version"], timeout=10.0)
        meta["version_output"] = (ver["stdout"] + ver["stderr"]).strip()
    try:
        commit = subprocess.run(
            ["git", "-C", str(freeze_lib.ROOT), "rev-parse", "HEAD"],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
        if commit.returncode == 0:
            meta["git_commit"] = commit.stdout.strip()
    except Exception:  # noqa: BLE001
        pass
    return meta


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", default="target/release/slime")
    parser.add_argument("--compiler-commit", help="revision used to build the selected compiler")
    parser.add_argument("--answer-dir", default=str(EXAM_ROOT / "reference"))
    parser.add_argument("--only", help="comma-separated task IDs")
    parser.add_argument("--backends", default="vm,jit,native")
    parser.add_argument("--out", default="")
    args = parser.parse_args()

    try:
        initial_root = freeze_lib.verified_root()
    except (OSError, ValueError) as exc:
        parser.error(str(exc))
    slime = Path(args.slime).resolve()
    if not slime.is_file():
        print(f"slime binary not found: {slime}", file=sys.stderr)
        return 2
    answer_dir = Path(args.answer_dir).resolve()
    backends = [b.strip() for b in args.backends.split(",") if b.strip()]
    if not backends or len(backends) != len(set(backends)):
        parser.error("select one or more distinct backends")
    for b in backends:
        if b not in BACKENDS:
            print(f"unknown backend {b}", file=sys.stderr)
            return 2
    task_files = sorted(TASKS_DIR.glob("*.json"))
    tasks = [json.loads(p.read_text(encoding="utf-8")) for p in task_files]
    try:
        tasks = select_tasks(tasks, args.only)
    except ValueError as exc:
        parser.error(str(exc))
    host_meta = compiler_identity(slime)
    if args.compiler_commit:
        host_meta["exam_commit"] = host_meta["git_commit"]
        host_meta["git_commit"] = subprocess.check_output(
            ["git", "-C", str(EXAM_ROOT), "rev-parse", "--verify", f"{args.compiler_commit}^{{commit}}"],
            text=True,
        ).strip()
    results = []
    t0 = time.monotonic()
    for task in tasks:
        tid = str(task["id"])
        res = score_task(task, answer_dir, slime, backends, host_meta)
        results.append(res)
        status = "PASS" if res["passed"] else "FAIL"
        detail = res.get("error") or ""
        if not res["check_ok"]:
            detail = "check failed"
        elif not res.get("size_ok", True):
            detail = f"binary bytes {res.get('native_binary_bytes')} > {res['limits'].get('binary_bytes')}"
        elif not res["passed"] and res.get("cases"):
            detail = f"{sum(not c['ok'] for c in res['cases'])} failing cases"
        print(f"[{status}] {tid} {task.get('slug', '')} {detail}")
        sys.stdout.flush()
    elapsed = round(time.monotonic() - t0, 2)
    summary = {
        "tasks_total": len(results),
        "tasks_passed": sum(1 for r in results if r["passed"]),
        "tasks_check_failed": sum(1 for r in results if not r["check_ok"]),
        "cases_total": sum(int(r.get("cases_total", 0)) for r in results),
        "cases_passed": sum(int(r.get("cases_passed", 0)) for r in results),
        "by_backend": {
            b: sum(1 for r in results if r.get("backends", {}).get(b)) for b in backends
        },
        "by_category": {},
        "rust_shape_passed": sum(1 for r in results if r["rust_shape"] and r["passed"]),
        "rust_shape_total": sum(1 for r in results if r["rust_shape"]),
    }
    for r in results:
        cat = r.get("category") or "unknown"
        slot = summary["by_category"].setdefault(cat, {"total": 0, "passed": 0})
        slot["total"] += 1
        slot["passed"] += 1 if r["passed"] else 0
    summary["all_passed"] = summary["tasks_passed"] == summary["tasks_total"] and summary["tasks_total"] > 0
    try:
        if freeze_lib.verified_root() != initial_root:
            parser.error("exam changed during grading")
    except (OSError, ValueError) as exc:
        parser.error(str(exc))
    doc = {
        "schema": "slime-final-exam-score-v1",
        "generated_utc": utc_now(),
        "freeze": {
            "verified": True,
            "root_sha256": initial_root,
        },
        "build": host_meta,
        "answer_dir": (
            os.path.relpath(answer_dir, freeze_lib.ROOT)
            if str(answer_dir).startswith(str(freeze_lib.ROOT))
            else "external:" + answer_dir.name
        ),
        "backends": backends,
        "elapsed_s": elapsed,
        "summary": summary,
        "results": results,
    }
    out_path = Path(args.out) if args.out else None
    if out_path is not None:
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(json.dumps(doc, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(json.dumps(summary, indent=2, sort_keys=True))
    print(f"elapsed_s={elapsed}")
    return 0 if summary["all_passed"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
