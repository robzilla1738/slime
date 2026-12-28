#!/usr/bin/env python3
"""Run the frozen 40-program Slime everyday exam across check, VM, JIT, and native."""

from __future__ import annotations

import argparse
import hashlib
import http.server
import json
import os
import shutil
import subprocess
import tempfile
import threading
import time
from pathlib import Path

BACKENDS = ("vm", "jit", "native")
ROOT = Path(__file__).resolve().parent


def sha256_tree(path: Path) -> str:
    h = hashlib.sha256()
    if path.is_file():
        h.update(path.name.encode("utf-8"))
        h.update(path.read_bytes())
    else:
        for child in sorted(p for p in path.rglob("*") if p.is_file()):
            h.update(str(child.relative_to(path)).encode("utf-8"))
            h.update(child.read_bytes())
    return h.hexdigest()


class FixtureServer:
    def __init__(self, port: int, body: str) -> None:
        payload = body.encode("utf-8")

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self) -> None:  # noqa: N802
                raw = (
                    "HTTP/1.1 200 OK\r\n"
                    "Content-Type: text/plain; charset=utf-8\r\n"
                    f"Content-Length: {len(payload)}\r\n"
                    "Connection: close\r\n\r\n"
                ).encode("ascii") + payload
                self.connection.sendall(raw)

            def log_message(self, _fmt: str, *_args: object) -> None:
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    def __enter__(self) -> "FixtureServer":
        self.thread.start()
        return self

    def __exit__(self, *_exc: object) -> None:
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=2)


def run_cmd(
    cmd: list[str],
    *,
    env: dict[str, str],
    timeout: int,
) -> dict[str, object]:
    t0 = time.monotonic()
    try:
        proc = subprocess.run(
            cmd,
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
        return {
            "returncode": proc.returncode,
            "stdout": proc.stdout,
            "stderr": proc.stderr,
            "timed_out": False,
            "elapsed_ms": round((time.monotonic() - t0) * 1000.0, 1),
        }
    except subprocess.TimeoutExpired as exc:
        return {
            "returncode": -1,
            "stdout": exc.stdout if isinstance(exc.stdout, str) else "",
            "stderr": f"timeout after {timeout}s",
            "timed_out": True,
            "elapsed_ms": round((time.monotonic() - t0) * 1000.0, 1),
        }


def eval_target(
    slime: Path,
    target: Path,
    item: dict[str, object],
    timeout: int,
) -> dict[str, object]:
    base_env = os.environ.copy()
    extra_env = item.get("env")
    if isinstance(extra_env, dict):
        for k, v in extra_env.items():
            base_env[str(k)] = str(v)

    check = run_cmd([str(slime), "check", str(target)], env=base_env, timeout=timeout)
    check_ok = check["returncode"] == 0 and not check["timed_out"]

    grants: list[str] = []
    fs_tmp: tempfile.TemporaryDirectory[str] | None = None
    if isinstance(item.get("fs_files"), dict):
        fs_tmp = tempfile.TemporaryDirectory(prefix="slime_exam_fs_")
        for rel, content in item["fs_files"].items():
            dest = Path(fs_tmp.name) / str(rel)
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_text(str(content), encoding="utf-8")
        grants.extend(["--grant-fs", fs_tmp.name])
    if isinstance(item.get("grant_net"), str):
        grants.extend(["--grant-net", str(item["grant_net"])])
    if isinstance(item.get("grant_db"), str):
        grants.extend(["--grant-db", str(item["grant_db"])])

    expected = str(item["expected_stdout"])
    runs: dict[str, dict[str, object]] = {}

    fixture = item.get("http_fixture")
    ctx = (
        FixtureServer(int(fixture["port"]), str(fixture["body"]))
        if isinstance(fixture, dict)
        else None
    )
    try:
        if ctx is not None:
            ctx.__enter__()
        for backend in BACKENDS:
            cmd = [str(slime), "run", str(target), "--backend", backend, *grants]
            res = run_cmd(cmd, env=base_env, timeout=timeout)
            exact = (
                res["returncode"] == 0
                and not res["timed_out"]
                and res["stdout"] == expected
            )
            res["exact_match"] = exact
            runs[backend] = res
    finally:
        if ctx is not None:
            ctx.__exit__(None, None, None)
        if fs_tmp is not None:
            fs_tmp.cleanup()

    all3_ok = all(bool(runs[b]["exact_match"]) for b in BACKENDS)
    first_try_ok = check_ok and all3_ok
    return {
        "check": check,
        "check_ok": check_ok,
        "runs": runs,
        "all3_ok": all3_ok,
        "passed": first_try_ok,
    }


def copy_entry(src: Path, dest_root: Path) -> Path:
    dest = dest_root / src.name
    if src.is_dir():
        shutil.copytree(src, dest)
    else:
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, dest)
    return dest


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", default="target/release/slime")
    parser.add_argument("--manifest", default=str(ROOT / "manifest.json"))
    parser.add_argument("--out", default="")
    parser.add_argument("--only", default="")
    parser.add_argument("--timeout", type=int, default=20)
    parser.add_argument("--skip-fix", action="store_true")
    parser.add_argument(
        "--fixes-dir",
        default="",
        help="Optional directory of one-round advice-fixed copies keyed by program id",
    )
    args = parser.parse_args()

    slime = Path(args.slime).resolve()
    if not slime.exists():
        raise SystemExit(f"slime binary not found: {slime}")

    items: list[dict[str, object]] = json.loads(Path(args.manifest).read_text(encoding="utf-8"))
    if args.only:
        items = [it for it in items if args.only in str(it["id"])]
    if not items:
        raise SystemExit("no matching exam items")

    results: list[dict[str, object]] = []
    fixes_root = Path(args.fixes_dir).resolve() if args.fixes_dir else None

    for item in items:
        item_id = str(item["id"])
        orig_path = (ROOT / str(item["path"])).resolve()
        digest = sha256_tree(orig_path)
        first = eval_target(slime, orig_path, item, args.timeout)

        fix_round: dict[str, object] | None = None
        if not first["passed"] and not args.skip_fix:
            with tempfile.TemporaryDirectory(prefix=f"slime_exam_fix_{item_id}_") as td:
                tmp_root = Path(td)
                if fixes_root is not None and (fixes_root / item_id).exists():
                    work = copy_entry(fixes_root / item_id, tmp_root)
                    mode = "fixes_dir"
                    fix_cmd_res = None
                else:
                    work = copy_entry(orig_path, tmp_root)
                    mode = "slime_fix"
                    fix_cmd_res = run_cmd(
                        [str(slime), "fix", str(work)],
                        env=os.environ.copy(),
                        timeout=args.timeout,
                    )
                after = eval_target(slime, work, item, args.timeout)
                fix_round = {
                    "mode": mode,
                    "fix_cmd": fix_cmd_res,
                    **after,
                }

        entry_res = {
            "id": item_id,
            "source": item["source"],
            "category": item["category"],
            "sha256": digest,
            "first_try": first,
            "one_fix": fix_round,
            "passed_with_one_fix": bool(first["passed"] or (fix_round and fix_round["passed"])),
        }
        results.append(entry_res)
        status = "PASS" if first["passed"] else (
            "FIX_PASS" if entry_res["passed_with_one_fix"] else "FAIL"
        )
        bmarks = " ".join(
            f"{b}={'OK' if first['runs'][b]['exact_match'] else 'X'}" for b in BACKENDS
        )
        chk = "chk=OK" if first["check_ok"] else "chk=X"
        print(f"[{status:8}] {item_id:28} {chk} {bmarks}")

    total = len(results)
    summary = {
        "total": total,
        "first_try_check": sum(1 for r in results if r["first_try"]["check_ok"]),
        "first_try_vm": sum(1 for r in results if r["first_try"]["runs"]["vm"]["exact_match"]),
        "first_try_jit": sum(1 for r in results if r["first_try"]["runs"]["jit"]["exact_match"]),
        "first_try_native": sum(1 for r in results if r["first_try"]["runs"]["native"]["exact_match"]),
        "first_try_all3": sum(1 for r in results if r["first_try"]["passed"]),
        "one_fix_all3": sum(1 for r in results if r["passed_with_one_fix"]),
    }
    print(
        f"\nSUMMARY ({total} programs): "
        f"check={summary['first_try_check']}/{total} "
        f"vm={summary['first_try_vm']}/{total} "
        f"jit={summary['first_try_jit']}/{total} "
        f"native={summary['first_try_native']}/{total} "
        f"first_try_all3={summary['first_try_all3']}/{total} "
        f"one_fix_all3={summary['one_fix_all3']}/{total}"
    )

    if args.out:
        out_path = Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(
            json.dumps({"slime": str(slime), "summary": summary, "results": results}, indent=2)
            + "\n",
            encoding="utf-8",
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
