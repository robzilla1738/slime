"""Lower H04 closed library fixtures and replay their observations on Core."""

import argparse
from dataclasses import replace
from functools import cache
import hashlib
import json
from pathlib import Path

from core_ast import parse, render_func
from h04_collections import collection
from h04_external import external
from h04_features import validate
from h04_model import accept, buffer, eq, matches, program, text
from h04_numeric import SCALAR, numeric
from h04_providers import access
from h04_values import value_case
from lean_bridge import run_lean_corpus
from runner import run_hand_slime, sha256_file


@cache
def sources():
    path = Path(__file__).with_name("h04_library_sources.json")
    return json.loads(path.read_text(encoding="utf-8"))


def builtin(key, source):
    _, _, receiver, method, _ = key.split(".")
    if receiver == "builtin" and method in ("print", "println"):
        newline = [10] if method == "println" else []
        return accept("Observe the emitted UTF-8 bytes.", *buffer("out", [*text("ok"), *newline]),
                      *matches("out", text("ok\n" if newline else "ok")))
    if receiver == "builtin" and method == "fmt_into":
        return accept("Write two bytes into caller-provided capacity.",
                      *buffer("bufdata", text("hi")), "(assert (le (len bufdata) 16))",
                      *matches("bufdata", [104, 105]))
    if SCALAR.fullmatch(receiver):
        return numeric(key, source)
    return collection(receiver, method) or value_case(receiver, method)


def check_library(row, root):
    key = row["id"]
    programs = {cell["program"] for cell in row["cells"].values()}
    if len(programs) != 1:
        raise ValueError("separate backend sources need separate reductions")
    content = (root / programs.pop()).read_bytes()
    if sources().get(key) != hashlib.sha256(content).hexdigest():
        raise ValueError(f"{key} needs retranslation after a source change")
    case = builtin(key, content.decode()) if key.startswith("library.builtin.") else None
    case = case or external(key, content.decode())
    if case is None:
        return None
    validate(case)
    for backend, cell in row["cells"].items():
        expected = access(key, backend)
        if cell["status"] != expected:
            raise ValueError(f"unexpected backend restriction on {key}.{backend}")
    return case


def batch(cases):
    """Call each projection and assert its individual result, without a digest."""
    helpers, checks = [], []
    for index, (name, prog, expected) in enumerate(cases):
        if len(prog.funcs) != 1:
            raise ValueError(f"library projection {name} needs independent helper names")
        fn = replace(prog.entry(), name=f"example{index}")
        if "(clock)" in render_func(fn):
            fn = replace(fn, uses=["Clock"])
        helpers.append(render_func(fn))
        checks.append(eq(f"(call {fn.name})", expected["value"]))
    return parse(program(*checks, helpers="\n".join(helpers)))


def main():
    from h04_bridge import BACKENDS, load_h04_table

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--slime", type=Path)
    parser.add_argument("--lean", action="store_true")
    parser.add_argument("--strict", action="store_true")
    args = parser.parse_args()
    table = args.root / "conformance/table.toml"
    rows, info = load_h04_table(table)
    if info["parse_error"] or info["malformed_rows"]:
        parser.error(str(info))
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    cases, evidence, missing = [], {}, []
    for row in rows:
        if row["kind"] != "library":
            continue
        key = row["id"]
        case = check_library(row, args.root)
        if not case:
            missing.append(key)
            continue
        evidence[key] = {
            "scope": case.reason, "source_sha256": sources()[key],
            "core_sha256": hashlib.sha256(case.source.encode()).hexdigest(),
        }
        (out / f"{key}.core").write_text(case.source, encoding="utf-8")
        cases.append((key, parse(case.source), {"status": "ok", "value": 0}))
    if not cases or set(evidence) | set(missing) != set(sources()):
        raise ValueError("library inventory changed")
    report = {"table_sha256": sha256_file(table), "library": evidence, "missing": missing}
    ok = not (args.strict and missing)
    if args.lean:
        report["lean"] = run_lean_corpus(cases, str(out / "lean"))
        ok &= report["lean"]["ok"]
    if args.slime:
        report["binary_sha256"] = sha256_file(args.slime)
        grouped = []
        for start in range(0, len(cases), 32):
            group = cases[start:start + 32]
            grouped.append((f"batch{start}", batch(group), {"status": "ok", "value": 0}))
        runs, failures = run_hand_slime(str(args.slime.resolve()), grouped, str(out), BACKENDS)
        report.update(runs=runs, failures=failures)
        ok &= not failures and len(runs) == len(grouped) * (1 + len(BACKENDS))
    report["ok"] = ok
    (out / "results.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(f"{len(evidence)} library projections, {len(missing)} unmapped, ok={ok}")
    return int(not ok)


if __name__ == "__main__":
    raise SystemExit(main())
