#!/usr/bin/env python3
"""Run the E05 experiment: real Slime checker vs independent Core Slime model.

Writes reproducible raw results under the evidence directory.  The real Slime
CLI is only ever invoked with `check` on the 43 unsafe and 43 valid fixture
files; rejected programs are never executed.  The independent model parses
the actual Slime source text with translate.py and checks the Core AST with
core_model.py.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import platform
import re
import shutil
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
MODEL_DIR = HERE
E05 = MODEL_DIR.parent
ROOT = E05.parents[2]

sys.path.insert(0, str(MODEL_DIR))

from core_model import MUTANT_RULES, bounded_exhaustion, check_program, run_concrete  # noqa: E402
from translate import TranslationError, translate_source  # noqa: E402
from test_e05_regressions import (  # noqa: E402
    HELPER_RETURN,
    HELPER_RETURN_INTERP,
    HELPER_RETURN_VALID,
    N13,
)

FORBIDDEN_LEAN = re.compile(
    r"\b(sorry|admit|axiom|unsafe|partial|native_decide|implemented_by|extern)\b"
)


def sha256(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    h.update(path.read_bytes())
    return h.hexdigest()


def cmd_first(cmd: list[str]) -> str:
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=20)
        text = (r.stdout or r.stderr).strip().splitlines()
        return text[0] if text else f"exit={r.returncode}"
    except Exception as exc:  # probe only
        return f"unavailable ({exc})"


def run_checked(cmd: list[str], cwd: pathlib.Path, timeout: int = 60) -> dict:
    try:
        r = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, timeout=timeout)
        return {
            "cmd": cmd,
            "exit": r.returncode,
            "stdout": r.stdout,
            "stderr": r.stderr,
        }
    except subprocess.TimeoutExpired as exc:
        return {
            "cmd": cmd,
            "exit": "timeout",
            "stdout": exc.stdout.decode() if isinstance(exc.stdout, bytes) else (exc.stdout or ""),
            "stderr": exc.stderr.decode() if isinstance(exc.stderr, bytes) else (exc.stderr or ""),
        }


def find_lean() -> pathlib.Path | None:
    """Find an already-installed Lean toolchain, without installing anything."""
    found = shutil.which("lean")
    if found:
        return pathlib.Path(found)
    toolchain = (MODEL_DIR.parent / "lean-toolchain").read_text().strip()
    version = toolchain.split(":")[-1] if ":" in toolchain else toolchain
    toolchains = pathlib.Path.home() / ".elan" / "toolchains"
    candidates = [toolchains / f"leanprover--lean4---{version}" / "bin" / "lean"]
    if toolchains.exists():
        candidates += sorted(toolchains.glob("leanprover--lean4---*/bin/lean"))
    for c in candidates:
        if c.exists() and (c.parent / "lake").exists():
            return c
    return None


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--slime", required=False, default=os.environ.get("SLIME"))
    ap.add_argument(
        "--out",
        default=str(ROOT / "docs/v0.1.0/evidence/orders/E05/results"),
    )
    ap.add_argument("--max-len", type=int, default=8)
    args = ap.parse_args()

    out = pathlib.Path(args.out)
    if not out.is_absolute():
        out = (pathlib.Path.cwd() / out).resolve()
    out.mkdir(parents=True, exist_ok=True)

    slime = pathlib.Path(args.slime).expanduser().resolve() if args.slime else None
    if slime is None or not slime.exists():
        print("need --slime <built slime CLI> or SLIME env", file=sys.stderr)
        return 2

    manifest = json.loads((E05 / "programs/manifest.json").read_text())
    cases = manifest["cases"]
    if len(cases) != 43:
        raise SystemExit(f"expected 43 cases, found {len(cases)}")

    slime_sha = sha256(slime)
    head = subprocess.run(
        ["git", "rev-parse", "HEAD"], cwd=ROOT, capture_output=True, text=True
    ).stdout.strip()

    # ------------------------------------------------------------------
    # Tooling and Lean proof build
    # ------------------------------------------------------------------
    lean_path = find_lean()
    lean_version = cmd_first([str(lean_path), "--version"]) if lean_path else "unavailable"
    lake_path = lean_path.parent / "lake" if lean_path else None
    lake_version = cmd_first([str(lake_path), "--version"]) if lake_path and lake_path.exists() else "unavailable"
    tools = {
        "git_head": head,
        "platform": platform.platform(),
        "machine": platform.machine(),
        "python": sys.version.split()[0],
        "rustc": cmd_first(["rustc", "--version"]),
        "cargo": cmd_first(["cargo", "--version"]),
        "clang": cmd_first(["clang", "--version"]),
        "node": cmd_first(["node", "--version"]),
        "sw_vers": cmd_first(["sw_vers"]),
        "uname": " ".join(
            [platform.system(), platform.release(), platform.version(), platform.machine()]
        ),
        "slime_binary_sha256": slime_sha,
        "slime_binary_bytes": slime.stat().st_size,
        "lean_which": shutil.which("lean"),
        "lean_discovered": lean_path is not None,
        "lean_version": lean_version,
        "lake_version": lake_version,
        "elan_dir_exists": (pathlib.Path.home() / ".elan").exists(),
        "homebrew_lean": cmd_first(["brew", "list", "--versions", "lean"]),
    }
    lean_verify = run_checked(["sh", "verify_lean.sh"], cwd=E05, timeout=180)
    lean_src = (E05 / "OwnershipCore.lean").read_text()
    forbidden_matches = [
        f"{lineno}:{line}"
        for lineno, line in enumerate(lean_src.splitlines(), start=1)
        if FORBIDDEN_LEAN.search(line)
    ]
    verified = (
        lean_verify["exit"] == 0
        and "PASS: axiom audit" in lean_verify["stdout"]
    )
    lean_stats = {
        "lines": len(lean_src.splitlines()),
        "theorems": len(re.findall(r"^theorem\s+", lean_src, flags=re.M)),
        "definitions": len(re.findall(r"^(def|inductive|structure|abbrev)\s+", lean_src, flags=re.M)),
        "forbidden_escape_hatches": forbidden_matches,
        "verify_lean_exit": lean_verify["exit"],
        "verify_lean_stdout": lean_verify["stdout"],
        "verify_lean_stderr": lean_verify["stderr"],
        "machine_checked": verified,
    }
    (out / "lean_verify.txt").write_text(
        f"lean={lean_version}\nlake={lake_version}\n"
        f"exit={lean_verify['exit']}\n"
        f"--- stdout ---\n{lean_verify['stdout']}"
        f"--- stderr ---\n{lean_verify['stderr']}"
    )

    (out / "tooling.txt").write_text(
        "\n".join(
            [
                "E05 tooling probe",
                f"git_head={tools['git_head']}",
                f"platform={tools['platform']}",
                f"machine={tools['machine']}",
                f"uname={tools['uname']}",
                f"sw_vers={tools['sw_vers']}",
                f"python={tools['python']}",
                f"rustc={tools['rustc']}",
                f"cargo={tools['cargo']}",
                f"clang={tools['clang']}",
                f"node={tools['node']}",
                f"slime_sha256={tools['slime_binary_sha256']}",
                f"slime_bytes={tools['slime_binary_bytes']}",
                f"lean_on_path={tools['lean_which'] is not None}",
                f"lean_discovered={tools['lean_discovered']}",
                f"lean_version={tools['lean_version']}",
                f"lake_version={tools['lake_version']}",
                f"elan_dir_exists={tools['elan_dir_exists']}",
                f"brew_lean={tools['homebrew_lean']}",
                f"verify_lean_exit={lean_verify['exit']}",
                f"verify_lean_stdout={lean_verify['stdout'].strip()}",
                f"verify_lean_stderr={lean_verify['stderr'].strip()}",
                f"lean_source_lines={lean_stats['lines']}",
                f"lean_theorems={lean_stats['theorems']}",
                f"lean_definitions={lean_stats['definitions']}",
                f"lean_forbidden_matches={len(forbidden_matches)}",
            ]
        )
        + "\n"
    )

    # ------------------------------------------------------------------
    # Real Slime checker on all 86 fixture files (check only, never run)
    # ------------------------------------------------------------------
    compiler_rows = []
    compiler_summary = {
        "unsafe_total": 0,
        "unsafe_accepted": 0,
        "unsafe_rejected": 0,
        "valid_total": 0,
        "valid_accepted": 0,
        "valid_rejected": 0,
    }
    for c in cases:
        for side in ("unsafe", "valid"):
            rel = c[side]
            path = ROOT / rel
            r = subprocess.run(
                [str(slime), "check", rel],
                cwd=ROOT,
                capture_output=True,
                text=True,
                timeout=30,
            )
            accepted = r.returncode == 0
            compiler_summary[f"{side}_total"] += 1
            compiler_summary[f"{side}_accepted" if accepted else f"{side}_rejected"] += 1
            first = ((r.stdout or "") + (r.stderr or "")).strip().splitlines()
            compiler_rows.append(
                {
                    "id": c["id"],
                    "side": side,
                    "path": rel,
                    "exit": r.returncode,
                    "accepted": accepted,
                    "mechanism": c["mechanism"],
                    "first_line": first[0] if first else "",
                }
            )
    with (out / "compiler.tsv").open("w") as f:
        f.write("id\tside\tpath\texit\taccepted\tmechanism\tfirst_line\n")
        for row in compiler_rows:
            f.write(
                f"{row['id']}\t{row['side']}\t{row['path']}\t{row['exit']}\t"
                f"{int(row['accepted'])}\t{row['mechanism']}\t{row['first_line']}\n"
            )

    # ------------------------------------------------------------------
    # Independent Core Slime model and concrete executor
    # ------------------------------------------------------------------
    translated: dict[str, list[dict]] = {}
    model_rows = []
    model_summary = {
        "unsafe_total": 0,
        "unsafe_rejected": 0,
        "unsafe_accepted_by_mistake": 0,
        "unsafe_concrete_faults": 0,
        "valid_total": 0,
        "valid_accepted": 0,
        "valid_rejected_by_mistake": 0,
        "valid_concrete_ok": 0,
    }
    for c in cases:
        for side in ("unsafe", "valid"):
            rel = c[side]
            src = (ROOT / rel).read_text()
            core = translate_source(src)
            translated[rel] = core
            chk = check_program(core)
            conc = run_concrete(core)
            model_summary[f"{side}_total"] += 1
            if side == "unsafe":
                if not chk["accepted"]:
                    model_summary["unsafe_rejected"] += 1
                else:
                    model_summary["unsafe_accepted_by_mistake"] += 1
                if not conc["ok"]:
                    model_summary["unsafe_concrete_faults"] += 1
            else:
                if chk["accepted"]:
                    model_summary["valid_accepted"] += 1
                else:
                    model_summary["valid_rejected_by_mistake"] += 1
                if conc["ok"]:
                    model_summary["valid_concrete_ok"] += 1
            code = "" if chk["accepted"] else chk["errors"][0]["code"]
            fault = "" if conc["ok"] else conc["faults"][0]["code"]
            model_rows.append(
                {
                    "id": c["id"],
                    "side": side,
                    "path": rel,
                    "core_stmts": len(core),
                    "check_accepted": chk["accepted"],
                    "check_code": code,
                    "concrete_ok": conc["ok"],
                    "concrete_code": fault,
                }
            )
    with (out / "model.tsv").open("w") as f:
        f.write(
            "id\tside\tpath\tcore_stmts\tcheck_accepted\tcheck_code\tconcrete_ok\tconcrete_code\n"
        )
        for row in model_rows:
            f.write(
                f"{row['id']}\t{row['side']}\t{row['path']}\t{row['core_stmts']}\t"
                f"{int(row['check_accepted'])}\t{row['check_code']}\t"
                f"{int(row['concrete_ok'])}\t{row['concrete_code']}\n"
            )

    # ------------------------------------------------------------------
    # Translator fail-closed regression cases (n13 and helper returns)
    # ------------------------------------------------------------------
    reg_proc = subprocess.run(
        [sys.executable, str(MODEL_DIR / "test_e05_regressions.py")],
        cwd=ROOT,
        capture_output=True,
        text=True,
        timeout=60,
    )
    (out / "regressions.txt").write_text(
        f"exit={reg_proc.returncode}\n--- stdout ---\n{reg_proc.stdout}"
        f"--- stderr ---\n{reg_proc.stderr}"
    )
    reg_cases = [
        ("n13_interpolated_view", N13, True, "E05_STALE_VIEW", False),
        ("helper_return_view", HELPER_RETURN, False, "E05_STALE_VIEW", False),
        ("helper_return_interp", HELPER_RETURN_INTERP, False, "E05_STALE_VIEW", False),
        ("helper_return_valid", HELPER_RETURN_VALID, True, "", True),
    ]
    reg_rows = []
    reg_ok = True
    with tempfile.TemporaryDirectory(prefix="slime-e05-reg-") as td:
        for rid, source, exp_real_accept, exp_code, exp_conc_ok in reg_cases:
            fpath = pathlib.Path(td) / f"{rid}.slime"
            fpath.write_text(source)
            r = subprocess.run(
                [str(slime), "check", str(fpath)],
                cwd=ROOT,
                capture_output=True,
                text=True,
                timeout=30,
            )
            real_accepted = r.returncode == 0
            try:
                core = translate_source(source)
                chk = check_program(core)
                conc = run_concrete(core)
                model_accepted = chk["accepted"]
                code = "" if model_accepted else chk["errors"][0]["code"]
                concrete_ok = conc["ok"]
                translation_error = ""
            except TranslationError as err:
                model_accepted = False
                code = "TRANSLATION_ERROR"
                concrete_ok = False
                translation_error = str(err)
            exp_model_accepted = exp_code == ""
            row_ok = (
                real_accepted == exp_real_accept
                and model_accepted == exp_model_accepted
                and (exp_model_accepted or code == exp_code)
                and concrete_ok == exp_conc_ok
            )
            if not row_ok:
                reg_ok = False
            reg_rows.append(
                {
                    "id": rid,
                    "real_exit": r.returncode,
                    "real_accepted": real_accepted,
                    "model_accepted": model_accepted,
                    "model_code": code,
                    "concrete_ok": concrete_ok,
                    "translation_error": translation_error,
                    "expected_real_accepted": exp_real_accept,
                    "expected_model_code": exp_code,
                    "ok": row_ok,
                }
            )
    with (out / "regressions.tsv").open("w") as f:
        f.write(
            "id\treal_exit\treal_accepted\tmodel_accepted\tmodel_code\t"
            "concrete_ok\ttranslation_error\tok\n"
        )
        for row in reg_rows:
            f.write(
                f"{row['id']}\t{row['real_exit']}\t{int(row['real_accepted'])}\t"
                f"{int(row['model_accepted'])}\t{row['model_code']}\t"
                f"{int(row['concrete_ok'])}\t{row['translation_error']}\t"
                f"{int(row['ok'])}\n"
            )
    reg_summary = {
        "unit_test_exit": reg_proc.returncode,
        "cases": len(reg_rows),
        "all_ok": reg_ok and reg_proc.returncode == 0,
    }

    # ------------------------------------------------------------------
    # Failing controls: mutant models that drop one rule
    # ------------------------------------------------------------------
    mutant_rows = []
    for mutant in MUTANT_RULES:
        if mutant == "none":
            continue
        unsafe_accepted = []
        valid_rejected = []
        for c in cases:
            cu = translated[c["unsafe"]]
            cv = translated[c["valid"]]
            if check_program(cu, mutant=mutant)["accepted"]:
                unsafe_accepted.append(c["id"])
            if not check_program(cv, mutant=mutant)["accepted"]:
                valid_rejected.append(c["id"])
        mutant_rows.append(
            {
                "mutant": mutant,
                "unsafe_accepted": len(unsafe_accepted),
                "unsafe_rejected": 43 - len(unsafe_accepted),
                "valid_rejected": len(valid_rejected),
                "example_unsafe_accepted": unsafe_accepted[:8],
                "example_valid_rejected": valid_rejected[:8],
            }
        )
    with (out / "mutants.tsv").open("w") as f:
        f.write("mutant\tunsafe_accepted\tunsafe_rejected\tvalid_rejected\texample_unsafe_accepted\n")
        for row in mutant_rows:
            f.write(
                f"{row['mutant']}\t{row['unsafe_accepted']}\t{row['unsafe_rejected']}\t"
                f"{row['valid_rejected']}\t{','.join(row['example_unsafe_accepted'])}\n"
            )

    # ------------------------------------------------------------------
    # Bounded exhaustion of the independent sequential core
    # ------------------------------------------------------------------
    exhaustion = bounded_exhaustion(args.max_len)
    (out / "bounded_exhaustion.json").write_text(
        json.dumps(exhaustion, indent=2, sort_keys=True) + "\n"
    )

    fixture_hash = hashlib.sha256(
        b"".join(
            (ROOT / c[side]).read_bytes()
            for c in cases
            for side in ("unsafe", "valid")
        )
    ).hexdigest()
    summary = {
        "schema": "slime-e05-results/1",
        "git_head": head,
        "slime_binary_sha256": slime_sha,
        "slime_binary_bytes": tools["slime_binary_bytes"],
        "fixtures_sha256": fixture_hash,
        "fixtures_count": 86,
        "compiler": compiler_summary,
        "model": model_summary,
        "mutants": mutant_rows,
        "bounded_exhaustion": {
            k: v for k, v in exhaustion.items() if k != "examples"
        },
        "regressions": reg_summary,
        "regression_cases": reg_rows,
        "lean": lean_stats,
    }
    (out / "summary.json").write_text(json.dumps(summary, indent=2, sort_keys=True) + "\n")

    print(json.dumps({k: v for k, v in summary.items() if k != "lean"}, indent=2))
    print("lean:", {k: v for k, v in lean_stats.items() if k not in ("verify_lean_stdout",)})
    ok = (
        compiler_summary["unsafe_accepted"] == 43
        and compiler_summary["valid_accepted"] == 43
        and model_summary["unsafe_rejected"] == 43
        and model_summary["unsafe_concrete_faults"] == 43
        and model_summary["valid_accepted"] == 43
        and model_summary["valid_concrete_ok"] == 43
        and exhaustion["accepted_with_concrete_fault"] == 0
        and len(forbidden_matches) == 0
        and reg_summary["all_ok"]
        and verified
    )
    if not ok:
        print("CONTROL FAILURE: expected all 43/43 results and zero bounded faults", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
