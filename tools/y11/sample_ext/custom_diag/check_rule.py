#!/usr/bin/env python3
"""Sample contributor diagnostic rule (`Y11_NO_UNSAFE` / `Y11_NO_TODO_MARKER`).

Scans `.slime` source text while skipping `//` line comments, nested `/* ... */`
block comments, and single- or multi-line double-quoted strings, preserving exact
line numbers and columns. Emits JSON diagnostics; exits 1 on violations, 0 when
clean, and 2 on usage or unreadable-file errors.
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


def strip_comments_and_strings(text: str) -> str:
    out: list[str] = []
    i = 0
    n = len(text)
    block_depth = 0
    in_line = False
    in_str = False
    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""
        if in_line:
            if ch == "\n":
                in_line = False
                out.append("\n")
            else:
                out.append(" ")
            i += 1
            continue
        if block_depth > 0:
            if ch == "/" and nxt == "*":
                block_depth += 1
                out.append("  ")
                i += 2
            elif ch == "*" and nxt == "/":
                block_depth -= 1
                out.append("  ")
                i += 2
            else:
                out.append("\n" if ch == "\n" else " ")
                i += 1
            continue
        if in_str:
            if ch == "\\" and i + 1 < n:
                out.append(" " + ("\n" if nxt == "\n" else " "))
                i += 2
                continue
            if ch == '"':
                in_str = False
            out.append("\n" if ch == "\n" else " ")
            i += 1
            continue
        if ch == "/" and nxt == "/":
            in_line = True
            out.append("  ")
            i += 2
        elif ch == "/" and nxt == "*":
            block_depth = 1
            out.append("  ")
            i += 2
        elif ch == '"':
            in_str = True
            out.append(" ")
            i += 1
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def check_file(path: Path) -> list[dict[str, object]]:
    cleaned = strip_comments_and_strings(path.read_text(encoding="utf-8"))
    diags: list[dict[str, object]] = []
    for lineno, code in enumerate(cleaned.splitlines(), start=1):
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
    target = Path(sys.argv[1])
    if not target.is_file():
        print(f"error: unreadable or missing file: {target.name}", file=sys.stderr)
        return 2
    try:
        diags = check_file(target)
    except (OSError, UnicodeDecodeError) as exc:
        print(f"error: failed to read {target.name}: {exc}", file=sys.stderr)
        return 2
    print(json.dumps({"diagnostics": diags}))
    return 1 if diags else 0


if __name__ == "__main__":
    raise SystemExit(main())
