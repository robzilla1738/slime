#!/usr/bin/env python3
"""Inventory rust fn items in crates/slime-syntax and the parser-crate tests.

Pure standard library. Produces deterministic JSON so the experiment's
denominators can be recomputed from the pinned source snapshot.
"""
from __future__ import annotations

import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[4]
CRATE = ROOT / "crates" / "slime-syntax"


def strip_noncode(src: str) -> str:
    """Replace comments and literals with spaces, preserving offsets/newlines."""
    out = list(src)
    i = 0
    n = len(src)

    def blank(a: int, b: int) -> None:
        for k in range(a, min(b, n)):
            if out[k] != "\n":
                out[k] = " "

    while i < n:
        c = src[i]
        if c == "/" and i + 1 < n and src[i + 1] == "/":
            j = src.find("\n", i)
            if j < 0:
                j = n
            blank(i, j)
            i = j
        elif c == "/" and i + 1 < n and src[i + 1] == "*":
            depth = 1
            j = i + 2
            while j < n and depth:
                if src.startswith("/*", j):
                    depth += 1
                    j += 2
                elif src.startswith("*/", j):
                    depth -= 1
                    j += 2
                else:
                    j += 1
            blank(i, j)
            i = j
        elif c == "r" and i + 1 < n and src[i + 1] in "#\"":
            j = i + 1
            hashes = 0
            while j < n and src[j] == "#":
                hashes += 1
                j += 1
            if j < n and src[j] == '"':
                j += 1
                end_marker = '"' + "#" * hashes
                k = src.find(end_marker, j)
                j = n if k < 0 else k + len(end_marker)
                blank(i, j)
                i = j
            else:
                i += 1
        elif c == '"':
            j = i + 1
            while j < n:
                if src[j] == "\\":
                    j += 2
                elif src[j] == '"':
                    j += 1
                    break
                else:
                    j += 1
            blank(i, j)
            i = j
        elif c == "'":
            # Distinguish char literal from lifetime marker.
            m = re.match(r"'(?:\\.|[^'\\])'", src[i:])
            if m:
                blank(i, i + m.end())
                i += m.end()
            else:
                i += 1
        else:
            i += 1
    return "".join(out)


def match_brace(masked: str, start: int) -> int:
    depth = 0
    for j in range(start, len(masked)):
        if masked[j] == "{":
            depth += 1
        elif masked[j] == "}":
            depth -= 1
            if depth == 0:
                return j
    return len(masked) - 1


def line_of(src: str, offset: int) -> int:
    return src.count("\n", 0, offset) + 1


FN_RE = re.compile(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)")


def extract_functions(src: str) -> list[dict]:
    masked = strip_noncode(src)
    fns = []
    for m in FN_RE.finditer(masked):
        name = m.group(1)
        # Walk signature to body opening at top paren/angle/bracket depth.
        j = m.end()
        paren = 0
        angle = 0
        bracket = 0
        body = None
        while j < len(masked):
            ch = masked[j]
            if ch == "(":
                paren += 1
            elif ch == ")":
                paren -= 1
            elif ch == "<":
                angle += 1
            elif ch == ">" and (j == 0 or masked[j - 1] != "-"):
                if angle:
                    angle -= 1
            elif ch == "[":
                bracket += 1
            elif ch == "]":
                bracket -= 1
            elif ch == "{" and paren == 0 and angle == 0 and bracket == 0:
                body = j
                break
            elif ch == ";" and paren == 0 and angle == 0 and bracket == 0:
                break
            j += 1
        start_line = line_of(src, m.start())
        if body is None:
            end = j
        else:
            end = match_brace(masked, body)
        # Expand backwards over attributes, doc comments and pub/const/unsafe.
        line_start = src.rfind("\n", 0, m.start()) + 1
        head = src[line_start:m.start()]
        prefix_start = line_start
        # include preceding attribute/comment lines directly attached
        lines = src[:line_start].splitlines(keepends=True)
        k = len(lines) - 1
        while k >= 0:
            ln = lines[k].strip()
            if ln.startswith(("#[", "///", "//!")):
                prefix_start -= len(lines[k])
                k -= 1
            else:
                break
        prefix = src[prefix_start:m.start()]
        text = src[prefix_start:end + 1]
        fns.append({
            "file": str(pathlib.Path(),),
            "name": name,
            "line": start_line,
            "start": prefix_start,
            "end": end + 1,
            "is_test": "#[test]" in prefix,
            "text": text,
            "masked_text": masked[prefix_start:end + 1],
        })
    return fns


CONSTRUCTS = {
    "lifetime": re.compile(r"'\w+"),
    "reference": re.compile(r"&(?:'[A-Za-z_]\w*\s+)?(?:mut\s+)?(?:str|self|[A-Za-z_\[(])"),
    "box": re.compile(r"\bBox\s*<"),
    "format_macro": re.compile(r"\bformat!\s*\("),
    "matches_macro": re.compile(r"\bmatches!\s*\("),
    "vec_macro": re.compile(r"\bvec!\s*\["),
    "question_op": re.compile(r"\?"),
    "iter_chain": re.compile(r"\.(?:iter|into_iter|chars|bytes|lines|split|splitn)\s*\("),
    "collect": re.compile(r"\.collect(?:::|::<|\s*\()"),
    "closure": re.compile(r"\|[^|{}]*\|\s"),
    "impl_trait_for": re.compile(r"\bimpl\b[^{]*\bfor\b[^{]*\{"),
    "derive": re.compile(r"#\[derive\("),
    "static_or_oncelock": re.compile(r"\b(?:static|OnceLock|LazyLock)\b"),
    "write_fmt": re.compile(r"\b(?:write|writeln)!\s*\("),
    "trait_object": re.compile(r"\bdyn\s+\w+"),
    "unsafe": re.compile(r"\bunsafe\b"),
    "macro_rules": re.compile(r"\bmacro_rules!"),
    "hash_collection": re.compile(r"\b(?:HashMap|HashSet|BTreeMap|BTreeSet)\b"),
    "string_methods": re.compile(r"\.(?:to_string|to_owned|to_ascii_lowercase|to_ascii_uppercase|repeat|push_str)\s*\("),
    "raw_pointer_or_box_new": re.compile(r"\bBox::new\b"),
    "slice_get": re.compile(r"\.get\s*\("),
    "unwrap_family": re.compile(r"\.(?:unwrap|expect|unwrap_or|unwrap_or_else|unwrap_or_default|ok_or|or_else)\s*\("),
}


def census(fn: dict) -> dict:
    text = fn["masked_text"]
    return {k: len(rx.findall(text)) for k, rx in CONSTRUCTS.items()}


def main() -> int:
    mode = sys.argv[1] if len(sys.argv) > 1 else "src"
    if mode == "src":
        files = sorted((CRATE / "src").rglob("*.rs"))
    elif mode == "tests":
        files = sorted((CRATE / "tests").rglob("*.rs"))
    else:
        print("usage: corpus.py [src|tests]", file=sys.stderr)
        return 2
    inventory = []
    for path in files:
        src = path.read_text()
        for fn in extract_functions(src):
            rec = {
                "file": str(path.relative_to(ROOT)),
                "name": fn["name"],
                "line": fn["line"],
                "is_test": fn["is_test"],
                "bytes": len(fn["text"].encode()),
                "lines": fn["text"].count("\n") + 1,
                "constructs": census(fn),
            }
            inventory.append(rec)
    summary = {
        "mode": mode,
        "files": [str(p.relative_to(ROOT)) for p in files],
        "functions": len(inventory),
        "test_functions": sum(1 for f in inventory if f["is_test"]),
        "per_file": {},
        "construct_functions": {},
    }
    for f in inventory:
        pf = summary["per_file"].setdefault(f["file"], {"functions": 0, "test_functions": 0, "lines": 0})
        pf["functions"] += 1
        pf["test_functions"] += 1 if f["is_test"] else 0
        pf["lines"] += f["lines"]
    for key in CONSTRUCTS:
        summary["construct_functions"][key] = sum(
            1 for f in inventory if f["constructs"][key] > 0
        )
    summary["inventory"] = inventory
    print(json.dumps(summary, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
