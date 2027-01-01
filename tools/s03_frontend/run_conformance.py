#!/usr/bin/env python3
"""Independent conformance runner for tools/s03_frontend (Y11 / draft S03).

Runs the standalone clean-room front-end against all 1,090 rows in
conformance/table.toml (never passing table verdicts to the front-end itself!)
and verifies independent negative controls.
"""

from __future__ import annotations

import json
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
sys.path.insert(0, str(ROOT))

from tools.s03_frontend import check_source  # noqa: E402

NEGATIVE_CONTROLS: list[tuple[str, str, str]] = [
    ("double_colon", "fn main() { let x = a::b() }", "E0008"),
    ("unclosed_brace", "fn main() { let x = 1", "E0101"),
    ("unterminated_str", 'fn main() { let s = "oops }', "E0002"),
    ("unterminated_comment", "fn main() { /* /* nested */ }", "E0002"),
    ("immutable_assign", "pub fn f() { let x = 1; x = 2; }", "E0405"),
    ("type_mismatch_int_float", "pub fn f() { let x: i32 = 1.5 }", "E0301"),
    ("type_mismatch_str_int", "pub fn f() { let x: i32 = \"hi\" }", "E0301"),
    ("no_alloc_vec", "@no_alloc pub fn f() { let v = Vec.new() }", "E_ALLOC_IN_NO_ALLOC"),
    ("missing_console_effect", "pub fn f() uses {} { println(\"hi\") }", "E0315"),
    ("gpu_divergent_barrier", "@gpu(compute) pub fn k() { if true { barrier() } }", "E_GPU_DIVERGENT_BARRIER"),
]


def main() -> int:
    # 1. Independent negative controls
    neg_ok = 0
    for name, src, want_code in NEGATIVE_CONTROLS:
        res = check_source(src)
        codes = [d.code for d in res.diagnostics]
        if res.accepted or want_code not in codes:
            print(f"FAIL negative control {name}: accepted={res.accepted} codes={codes} want={want_code}", file=sys.stderr)
            return 1
        neg_ok += 1

    # 2. Full conformance/table.toml evaluation
    table = tomllib.loads((ROOT / "conformance" / "table.toml").read_text(encoding="utf-8"))
    rows = table["rows"]
    total = len(rows)
    works_total = 0
    works_accepted = 0
    trap_total = 0
    trap_accepted = 0
    static_refused_total = 0
    static_refused_caught = 0
    mismatches: list[dict[str, object]] = []

    cache: dict[str, tuple[bool, list[str]]] = {}
    for row in rows:
        cell = row["cells"]["vm"]
        prog = cell["program"]
        status = cell["status"]
        if prog not in cache:
            src = (ROOT / prog).read_text(encoding="utf-8")
            res = check_source(src)
            cache[prog] = (res.accepted, [d.code for d in res.diagnostics])
        accepted, codes = cache[prog]

        if status == "works":
            works_total += 1
            if accepted:
                works_accepted += 1
            else:
                mismatches.append({"id": row["id"], "expected": status, "got": codes[:4], "program": prog})
        elif status.startswith("refused:TRAP_"):
            # Runtime traps are statically well-formed programs.
            trap_total += 1
            if accepted:
                trap_accepted += 1
            else:
                mismatches.append({"id": row["id"], "expected": status, "got": codes[:4], "program": prog})
        else:
            static_refused_total += 1
            if not accepted:
                static_refused_caught += 1
            else:
                mismatches.append({"id": row["id"], "expected": status, "got": "accepted", "program": prog})

    matched = works_accepted + trap_accepted + static_refused_caught
    pct = (matched * 100.0) / total if total else 0.0
    summary = {
        "schema": "slime.s03_frontend.report.v1",
        "total_rows": total,
        "matched_rows": matched,
        "match_pct": round(pct, 2),
        "works_accepted": works_accepted,
        "works_total": works_total,
        "trap_accepted_statically": trap_accepted,
        "trap_total": trap_total,
        "static_refused_caught": static_refused_caught,
        "static_refused_total": static_refused_total,
        "negative_controls_passed": neg_ok,
        "negative_controls_total": len(NEGATIVE_CONTROLS),
        "mismatch_count": len(mismatches),
        "sample_mismatches": mismatches[:25],
    }
    print(json.dumps(summary, indent=2))
    out_p = Path(__file__).resolve().parent / "conformance_report.json"
    out_p.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    return 0 if neg_ok == len(NEGATIVE_CONTROLS) else 1


if __name__ == "__main__":
    raise SystemExit(main())
