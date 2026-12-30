#!/usr/bin/env python3
"""Check each mechanical baseline file with the Slime CLI and map parse
diagnostics to functions. Usage: scan_mech.py SLIME_BINARY > results/mechanical_check.json
"""
from __future__ import annotations

import collections
import json
import pathlib
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
E09 = HERE.parent
sys.path.insert(0, str(HERE))
import measure  # noqa: E402

MECH = E09 / "baseline" / "mech"


def main() -> int:
    slime = sys.argv[1]
    out = {}
    for p in sorted(MECH.glob("*.slime")):
        proc = subprocess.run([slime, "check", str(p), "--json"], capture_output=True, text=True)
        data = json.loads(proc.stdout)
        diags = [] if isinstance(data, dict) else data
        codes = collections.Counter(d["code"] for d in diags)
        fns = measure.annotate_slime_fns(p)
        parse_errors = [d for d in diags if d["code"].startswith("E00") or d["code"].startswith("E01")]
        funcs = set()
        for d in parse_errors:
            ln = d["primary_span"]["start_line"]
            for f in fns:
                if f["start_line"] <= ln <= f["end_line"]:
                    funcs.add((f["name"], f["start_line"]))
        out[p.name] = {
            "diagnostics": len(diags),
            "codes": dict(codes),
            "functions": len(fns),
            "parse_error_diagnostics": len(parse_errors),
            "parse_error_functions": len(funcs),
            "parse_error_function_names": sorted(funcs),
        }
    print(json.dumps(out, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
