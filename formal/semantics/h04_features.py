"""Check source-bound Core translations of the finite H04 feature examples."""

import argparse
from functools import cache
import hashlib
import json
from pathlib import Path

from core_ast import parse
from core_check import check_program
from core_interp import interpret
from h04_language import lexical, numbers, specialization
from h04_model import Witness
from h04_refusals import refusals
from h04_runtime import capabilities, shaders, tooling, verification
from h04_state import collections, ownership, tasks
from lean_bridge import run_lean_corpus
from runner import run_cmd, run_hand_slime, sha256_file

# These restrictions apply to the original program. Its finite Core model
# describes the successful provider path independently of the host backend.
HOST_REFUSALS = {
    ("feature.caps_runtime_grants", "wasm"): "TRAP_14",
    ("feature.caps_rooted_files", "wasm"): "TRAP_14",
    ("feature.verify_std_verify", "wasm"): "E0611",
    ("feature.tooling_extern_c", "jit"): "E_JIT_SHARED_LIBRARY",
}


@cache
def sources():
    return json.loads(Path(__file__).with_name("h04_sources.json").read_text(encoding="utf-8"))


@cache
def bindings() -> dict[str, Witness]:
    cases = {}
    for group in (
        lexical, numbers, specialization, ownership, tasks, collections, shaders,
        capabilities, verification, tooling, refusals,
    ):
        for name, case in group().items():
            key = f"feature.{name}"
            if key in cases:
                raise ValueError(f"duplicate translation {key}")
            cases[key] = case
    if set(cases) != set(sources()):
        raise ValueError(f"source binding mismatch: {sorted(set(cases) ^ set(sources()))}")
    return cases


def project(key: str, source: bytes) -> Witness:
    if hashlib.sha256(source).hexdigest() != sources().get(key):
        raise ValueError(f"{key} has no translation for this source revision")
    return bindings()[key]


def validate(item: Witness):
    program = parse(item.source)
    codes = {d.code for d in check_program(program)}
    if item.diagnostic:
        if codes != {item.diagnostic}:
            raise ValueError(f"expected {item.diagnostic}, got {codes}")
        return
    if codes:
        raise ValueError(f"unexpected Core diagnostics {codes}")
    for source, expected in [(item.source, 0), (item.repair, 1)]:
        if source:
            result = interpret(parse(source))
            if result.get("status") != "ok" or result.get("value") != expected:
                raise ValueError(f"expected {expected}, got {result}")


def check_row(row, root: Path) -> Witness:
    key = row["id"]
    programs = {cell["program"] for cell in row["cells"].values()}
    if len(programs) != 1:
        raise ValueError(f"{key}: backend programs require separate translations")
    item = project(key, (root / programs.pop()).read_bytes())
    validate(item)
    for backend, cell in row["cells"].items():
        refusal = item.refusal or HOST_REFUSALS.get((key, backend))
        expected = f"refused:{refusal}" if refusal else "works"
        if cell["status"] != expected:
            raise ValueError(f"{key}.{backend} expected {expected}, got {cell['status']}")
    return item


def corpus(rows, root, out, slime):
    cases, evidence = [], {}
    for row in rows:
        if row["kind"] != "feature":
            continue
        key = row["id"]
        item = check_row(row, root)
        (out / f"{key}.core").write_text(item.source, encoding="utf-8")
        evidence[key] = {
            "scope": item.reason,
            "source_sha256": sources()[key],
            "core_sha256": hashlib.sha256(item.source.encode()).hexdigest(),
            "diagnostic": item.diagnostic,
            "refusal": item.refusal,
            "repair": bool(item.repair),
        }
        if item.refusal and slime:
            src = root / row["cells"]["vm"]["program"]
            result, _, _ = run_cmd([str(slime), "check", str(src), "--json"])
            errors = {d["code"] for d in json.loads(result.stdout) if d["severity"] == "error"}
            if result.returncode == 0 or item.refusal not in errors:
                raise ValueError(f"{key} expected {item.refusal}, got {errors}")
        if not item.diagnostic:
            cases.append((key, parse(item.source), {"status": "ok", "value": 0}))
        if item.repair:
            cases.append((key + "_repair", parse(item.repair), {"status": "ok", "value": 1}))
    if set(evidence) != set(bindings()):
        raise ValueError(f"feature inventory changed: {sorted(set(evidence) ^ set(bindings()))}")
    return cases, evidence


def main():
    from h04_bridge import BACKENDS, load_h04_table

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[2])
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--slime", type=Path)
    parser.add_argument("--lean", action="store_true")
    args = parser.parse_args()
    table = args.root / "conformance/table.toml"
    rows, info = load_h04_table(table)
    if info["parse_error"] or info["malformed_rows"]:
        parser.error(str(info))
    out = args.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    cases, evidence = corpus(rows, args.root, out, args.slime)
    report = {"table_sha256": sha256_file(table), "features": evidence, "programs": len(cases)}
    ok = True
    if args.lean:
        report["lean"] = run_lean_corpus(cases, str(out / "lean"))
        ok = report["lean"]["ok"]
    if args.slime:
        report["binary_sha256"] = sha256_file(args.slime)
        runs, failures = run_hand_slime(str(args.slime.resolve()), cases, str(out), BACKENDS)
        report.update(runs=runs, failures=failures)
        ok &= not failures and len(runs) == len(cases) * (1 + len(BACKENDS))
    report["ok"] = ok
    (out / "results.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(f"{len(evidence)} features, {len(cases)} executable checks, ok={ok}")
    return int(not ok)


if __name__ == "__main__":
    raise SystemExit(main())
