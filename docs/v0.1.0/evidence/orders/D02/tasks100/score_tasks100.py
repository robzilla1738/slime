#!/usr/bin/env python3
"""Score the 100 unedited fresh-agent first-try Slime programs against a slime binary."""

from __future__ import annotations

import argparse
import hashlib
import json
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def run_cmd(cmd: list[str], timeout: int, cwd: Path | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, timeout=timeout, check=False)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", required=True)
    parser.add_argument("--manifest", required=True)
    parser.add_argument("--solutions", required=True, help="Directory with part_*.json files")
    parser.add_argument("--out", required=True)
    parser.add_argument("--timeout", type=int, default=30)
    parser.add_argument("--check-native", action="store_true")
    args = parser.parse_args()

    slime = Path(args.slime).resolve()
    manifest = json.loads(Path(args.manifest).read_text(encoding="utf-8"))["tasks"]
    programs: dict[str, str] = {}
    for p in sorted(Path(args.solutions).glob("part_*.json")):
        data = json.loads(p.read_text(encoding="utf-8"))
        for k, v in data.items():
            if k in programs:
                raise SystemExit(f"duplicate task id {k} in {p}")
            programs[k] = v

    missing = [t["id"] for t in manifest if t["id"] not in programs]
    if missing:
        raise SystemExit(f"missing {len(missing)} solutions: {missing[:10]}")

    results = []
    passed = 0
    check_passed = 0
    fmt_idempotent = 0
    by_group: dict[str, dict[str, int]] = {}
    t0 = time.monotonic()

    with tempfile.TemporaryDirectory(prefix="slime_d02_100_") as td:
        td_path = Path(td)
        for task in manifest:
            tid = task["id"]
            grp = task["group"]
            src = programs[tid]
            expected = task["expected_stdout"]
            proj = td_path / f"t{tid}"
            proj.mkdir()
            (proj / "slime.toml").write_text(
                f'[package]\nname = "t{tid}"\nversion = "0.1.0"\nedition = "0.5"\n',
                encoding="utf-8",
            )
            entry = proj / "src" / "main.slime"
            entry.parent.mkdir()
            entry.write_text(src, encoding="utf-8")

            g = by_group.setdefault(grp, {"total": 0, "check": 0, "pass": 0})
            g["total"] += 1

            chk = run_cmd([str(slime), "check", str(entry)], args.timeout, cwd=proj)
            chk_ok = chk.returncode == 0
            if chk_ok:
                check_passed += 1
                g["check"] += 1

            vm_ok = False
            jit_ok = False
            native_ok = not args.check_native
            err = ""
            fmt_ok = False
            if chk_ok:
                vm = run_cmd([str(slime), "run", str(entry), "--backend", "vm"], args.timeout, cwd=proj)
                vm_ok = vm.returncode == 0 and vm.stdout == expected
                if not vm_ok:
                    err = f"vm rc={vm.returncode} out={vm.stdout!r} err={vm.stderr[:200]!r}"
                jit = run_cmd([str(slime), "run", str(entry), "--backend", "jit"], args.timeout, cwd=proj)
                jit_ok = jit.returncode == 0 and jit.stdout == expected
                if vm_ok and not jit_ok:
                    err = f"jit rc={jit.returncode} out={jit.stdout!r} err={jit.stderr[:200]!r}"
                if args.check_native:
                    nat = run_cmd([str(slime), "run", str(entry), "--backend", "native"], args.timeout, cwd=proj)
                    native_ok = nat.returncode == 0 and nat.stdout == expected
                    if vm_ok and jit_ok and not native_ok:
                        err = f"native rc={nat.returncode} out={nat.stdout!r} err={nat.stderr[:200]!r}"
                fmt_copy = proj / "src" / "fmt_copy.slime"
                fmt_copy.write_text(src, encoding="utf-8")
                f1 = run_cmd([str(slime), "fmt", str(fmt_copy)], args.timeout, cwd=proj)
                if f1.returncode == 0:
                    once = fmt_copy.read_text(encoding="utf-8")
                    f2 = run_cmd([str(slime), "fmt", str(fmt_copy), "--check"], args.timeout, cwd=proj)
                    fmt_ok = f2.returncode == 0 and fmt_copy.read_text(encoding="utf-8") == once
            else:
                err = (chk.stderr or chk.stdout)[:240]

            if fmt_ok:
                fmt_idempotent += 1
            ok = chk_ok and vm_ok and jit_ok and native_ok
            if ok:
                passed += 1
                g["pass"] += 1
            results.append(
                {
                    "id": tid,
                    "group": grp,
                    "check_ok": chk_ok,
                    "vm_ok": vm_ok,
                    "jit_ok": jit_ok,
                    "native_ok": native_ok if args.check_native else None,
                    "fmt_idempotent": fmt_ok,
                    "passed": ok,
                    "error": err,
                }
            )

    out = {
        "slime_sha256": sha256_file(slime),
        "total": len(manifest),
        "check_passed": check_passed,
        "passed": passed,
        "fmt_idempotent": fmt_idempotent,
        "elapsed_s": round(time.monotonic() - t0, 2),
        "by_group": by_group,
        "failed": [r for r in results if not r["passed"]],
        "results": results,
    }
    Path(args.out).write_text(json.dumps(out, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(json.dumps({k: out[k] for k in ("total", "check_passed", "passed", "fmt_idempotent", "elapsed_s", "by_group")}, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
