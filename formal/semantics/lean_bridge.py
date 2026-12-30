"""Generate a Lean corpus file and compare Lean's evaluator with Core interpreter.

The Lean definitions live in lean/CoreSlime.lean and lean/Eval.lean.  This
bridge serializes Core Slime ASTs to Lean constructor values, runs
`lean --run`, and compares every outcome token against the independent
expectation (and, in the runner, against the Python interpreter).
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

from core_ast import (
    Assert,
    BinOp,
    BoolLit,
    BufNew,
    Call,
    Clear,
    Clock,
    Do,
    Expr,
    Func,
    Get,
    If,
    IntLit,
    Len,
    Let,
    MView,
    Move,
    Param,
    Program,
    Push,
    Set,
    Spawn,
    Tasks,
    Var,
    View,
    parse_file,
)
from generate import generate
from core_interp import interpret
from runner import compare_core_expected, outcome_of_interp

BINOP = {
    "add": "BinOp.add",
    "sub": "BinOp.sub",
    "mul": "BinOp.mul",
    "div": "BinOp.div",
    "eq": "BinOp.eq",
    "lt": "BinOp.lt",
    "le": "BinOp.le",
}

TY = {
    "Int": "Ty.int",
    "Bool": "Ty.boolean",
    "Unit": "Ty.unit",
    "Buf": "Ty.buf",
    "View": "Ty.view",
    "MView": "Ty.mview",
}


def lean_str(s: str) -> str:
    return json.dumps(s)


def lean_int(n: int) -> str:
    if n < 0:
        return f"(-{-n})"
    return str(n)


def lean_expr(e: Expr) -> str:
    if isinstance(e, IntLit):
        return f"(Expr.intLit {lean_int(e.value)})"
    if isinstance(e, BoolLit):
        return f"(Expr.boolLit {'true' if e.value else 'false'})"
    if isinstance(e, Var):
        return f"(Expr.var {lean_str(e.name)})"
    if isinstance(e, Do):
        return f"(Expr.doE [{', '.join(lean_expr(x) for x in e.exprs)}])"
    if isinstance(e, Let):
        return (
            f"(Expr.letE {lean_str(e.name)} {'true' if e.mutable else 'false'} "
            f"{lean_expr(e.init)} {lean_expr(e.body)})"
        )
    if isinstance(e, If):
        return f"(Expr.ifE {lean_expr(e.cond)} {lean_expr(e.then)} {lean_expr(e.els)})"
    if isinstance(e, Assert):
        return f"(Expr.assertE {lean_expr(e.cond)})"
    if isinstance(e, BinOp):
        return f"(Expr.bin {BINOP[e.op]} {lean_expr(e.left)} {lean_expr(e.right)})"
    if isinstance(e, BufNew):
        return "Expr.bufNew"
    if isinstance(e, Len):
        return f"(Expr.len {lean_expr(e.target)})"
    if isinstance(e, Get):
        return f"(Expr.get {lean_expr(e.target)} {lean_expr(e.index)})"
    if isinstance(e, Set):
        return f"(Expr.set {lean_expr(e.target)} {lean_expr(e.index)} {lean_expr(e.value)})"
    if isinstance(e, Push):
        return f"(Expr.push {lean_expr(e.target)} {lean_expr(e.value)})"
    if isinstance(e, Clear):
        return f"(Expr.clear {lean_expr(e.target)})"
    if isinstance(e, View):
        return f"(Expr.view {lean_expr(e.target)})"
    if isinstance(e, MView):
        return f"(Expr.mview {lean_expr(e.target)})"
    if isinstance(e, Move):
        return f"(Expr.move {lean_expr(e.target)})"
    if isinstance(e, Call):
        return f"(Expr.call {lean_str(e.name)} [{', '.join(lean_expr(a) for a in e.args)}])"
    if isinstance(e, Clock):
        return "Expr.clock"
    if isinstance(e, Tasks):
        lim = "none" if e.limit is None else f"(some {e.limit})"
        return f"(Expr.tasks {lim} [{', '.join(lean_expr(sp.body) for sp in e.spawns)}])"
    raise TypeError(type(e))


def lean_param(p: Param) -> str:
    return f"{{ name := {lean_str(p.name)}, ty := {TY[p.ty]}, mode := {lean_str(p.mode)} }}"


def lean_func(f: Func) -> str:
    uses = "none"
    if f.uses is not None:
        uses = "some [" + ", ".join(
            "Effect.clock" if u == "Clock" else "Effect.clock" for u in f.uses
        ) + "]"
    params = "[" + ", ".join(lean_param(p) for p in f.params) + "]"
    fromp = "none" if f.from_param is None else f"(some {lean_str(f.from_param)})"
    return (
        f"{{ name := {lean_str(f.name)}, params := {params}, ret := {TY[f.ret]}, "
        f"body := {lean_expr(f.body)}, uses := {uses}, "
        f"isPublic := {'true' if f.public else 'false'}, fromParam := {fromp} }}"
    )


def lean_program(p: Program) -> str:
    fs = ", ".join(lean_func(f) for f in p.funcs)
    return f"{{ funcs := [{fs}] }}"


def expected_token(expected: dict) -> str:
    if expected["status"] == "ok":
        return f"ok:{expected['value']}"
    return f"trap:{expected['trap']}"


def build_cases(include_hand: bool, generated: int, seed_start: int):
    cases = []
    if include_hand:
        manifest = json.load(open(os.path.join(HERE, "tests", "manifest.json"), encoding="utf-8"))
        for name in sorted(manifest["hand"]):
            prog = parse_file(os.path.join(HERE, "tests", "hand", name + ".core"))
            cases.append((f"hand/{name}", prog, manifest["hand"][name]))
    seed = seed_start
    added = 0
    while added < generated:
        g = generate(seed)
        seed += 1
        if g.expected.get("status") == "reject":
            continue
        cases.append((f"gen/{g.seed}/{g.family}", g.program, g.expected))
        added += 1
    return cases, seed


def find_lean() -> str:
    import shutil

    env_lean = os.environ.get("LEAN")
    if env_lean:
        found = env_lean if os.path.exists(env_lean) else shutil.which(env_lean)
        if found:
            return found
    found = shutil.which("lean")
    if found:
        return found
    home = os.environ.get("HOME", "")
    toolchains = os.path.join(home, ".elan", "toolchains")
    if os.path.isdir(toolchains):
        for entry in sorted(os.listdir(toolchains)):
            cand = os.path.join(toolchains, entry, "bin", "lean")
            if os.path.exists(cand):
                return cand
    raise RuntimeError("Lean 4 was not found (looked on PATH and ~/.elan/toolchains)")


def ensure_oleans(lean_bin: str, out_dir: str):
    lean_dir = os.path.join(HERE, "lean")
    core_olean = os.path.join(out_dir, "CoreSlime.olean")
    eval_olean = os.path.join(out_dir, "Eval.olean")
    env = dict(os.environ)
    env["LEAN_PATH"] = out_dir
    for src, olean in [
        ("CoreSlime.lean", core_olean),
        ("Eval.lean", eval_olean),
    ]:
        # Proof directories are reusable across source and toolchain changes.
        # Both modules must be checked in dependency order on every run.
        cp = subprocess.run(
            [lean_bin, "-o", olean, os.path.join(lean_dir, src)],
            capture_output=True,
            text=True,
            env=env,
            cwd=lean_dir,
        )
        if cp.returncode != 0:
            raise RuntimeError(f"Lean failed compiling {src}:\n{cp.stdout}\n{cp.stderr}")
    return env


def run_lean_corpus(cases, tmp_dir: str | None = None) -> dict:
    lean_bin = find_lean()
    work = tmp_dir or tempfile.mkdtemp(prefix="slime-h03-lean-")
    os.makedirs(work, exist_ok=True)
    env = ensure_oleans(lean_bin, work)
    # Write the case file in the same directory as the oleans.
    case_file = os.path.join(work, "Cases.lean")
    chunks = []
    chunk_size = 50
    for start in range(0, len(cases), chunk_size):
        part = cases[start : start + chunk_size]
        entries = ",\n  ".join(
            f"({lean_str(name)}, {lean_program(prog)})" for name, prog, _ in part
        )
        chunks.append(
            f"def cases{start // chunk_size} : List (String × Program) := [\n  {entries}\n]"
        )
    joined = " ++ ".join(f"cases{i}" for i in range(len(chunks)))
    source = f"""import CoreSlime
import Eval
open CoreSlime

set_option maxRecDepth 20000

{chr(10).join(chunks)}

def cases : List (String × Program) := {joined if joined else "[]"}

def main : IO Unit := do
  for (name, p) in cases do
    IO.println s!"{{name}}\\t{{outcomeString (evalProgram p)}}"
"""
    with open(case_file, "w", encoding="utf-8") as fh:
        fh.write(source)
    cp = subprocess.run(
        [lean_bin, "--run", case_file],
        capture_output=True,
        text=True,
        env=env,
        cwd=work,
        timeout=600,
    )
    actual = {}
    for line in cp.stdout.splitlines():
        if "\t" in line:
            name, token = line.split("\t", 1)
            actual[name] = token.strip()
    failures = []
    for name, prog, exp in cases:
        want = expected_token(exp)
        got = actual.get(name)
        if got != want:
            failures.append({"case": name, "expected": want, "actual": got})
    return {
        "lean_version": subprocess.run([lean_bin, "--version"], capture_output=True, text=True).stdout.strip(),
        "cases": len(cases),
        "matched": len(cases) - len(failures),
        "failures": failures[:20],
        "stderr_tail": cp.stderr[-500:] if cp.returncode != 0 else "",
        "returncode": cp.returncode,
        "ok": cp.returncode == 0 and not failures,
    }


def cmd_verify(args):
    cases, _ = build_cases(args.include_hand, args.generated, args.seed_start)
    # Also verify the Python interpreter against the expected token here so
    # the Lean comparison is anchored to the same oracle.
    for name, prog, exp in cases:
        out = outcome_of_interp(interpret(prog, skip_check=True))
        if not compare_core_expected(exp, out):
            print(f"interpreter mismatch on {name}: {exp} vs {out}", file=sys.stderr)
            return 2
    res = run_lean_corpus(cases, args.work_dir)
    if args.json_out:
        with open(args.json_out, "w", encoding="utf-8") as fh:
            json.dump(res, fh, indent=2)
    print(json.dumps({
        "lean_cases": res["cases"],
        "matched": res["matched"],
        "failures": len(res["failures"]),
        "ok": res["ok"],
        "lean_version": res["lean_version"],
    }))
    if not res["ok"]:
        print(json.dumps(res["failures"][:5], indent=2), file=sys.stderr)
        if res["stderr_tail"]:
            print(res["stderr_tail"], file=sys.stderr)
    return 0 if res["ok"] else 1


def main(argv=None):
    parser = argparse.ArgumentParser(description="Lean 4 executable semantics agreement")
    sub = parser.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("verify")
    p.add_argument("--include-hand", action="store_true")
    p.add_argument("--generated", type=int, default=0)
    p.add_argument("--seed-start", type=int, default=0)
    p.add_argument("--work-dir")
    p.add_argument("--json-out")
    p.set_defaults(func=cmd_verify)
    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
