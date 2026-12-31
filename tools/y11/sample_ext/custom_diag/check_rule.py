#!/usr/bin/env python3
"""Sample contributor diagnostic rule (`Y11_NO_TODO_MACRO` / `Y11_NO_UNSAFE`).

Scans `.slime` source lines outside `//` line comments and double-quoted strings,
emitting machine-readable JSON diagnostics with exact file, line, column, code,
and fix hint. Exits 1 on violations, 0 when clean.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

BANNED = [
    ("Y11_NO_UNSAFE", re.compile(r"\bunsafe\b"), "Remove `unsafe` or isolate behind an audited FFI boundary."),
    ("Y11_NO_TODO_MARKER", re.compile(r"\bTODO\s*\("), "Resolve the TODO before landing or track it explicitly outside production code."),
]


def strip_comment_and_strings(line: str) -> str:
    # Remove double-quoted string literals first so `"//"` does not truncate code.
    out: list[str] = []
    i = 0
    in_str = False
    while i < len(line):
        ch = line[i]
        if in_str:
            if ch == "\\" and i + 1 < len(line):
                out.append("  ")
                i += 2
                continue
            if ch == '"':
                in_str = False
            out.append(" ")
            i += 1
            continue
        if ch == "/" and i + 1 < len(line) and line[i + 1] == "/":
            break
        if ch == '"':
            in_str = True
            out.append(" ")
            i += 1
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def check_file(path: Path) -> list[dict[str, object]]:
    diags: list[dict[str, object]] = []
    for lineno, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
        code = strip_comment_and_strings(raw)
        for rule_id, pat, fix in BANNED:
            for m in pat.finditer(code):
                diags.append({
                    "code": rule_id,
                    "file": path.name,
                    "line": lineno,
                    "column": m.start() + 1,
                    "fix": fix,
                })
    return diags


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: check_rule.py <file.slime>", file=sys.stderr)
        return 2
    diags = check_file(Path(sys.argv[1]))
    print(json.dumps({"diagnostics": diags}))
    return 1 if diags else 0


if __name__ == "__main__":
    raise SystemExit(main())
