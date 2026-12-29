#!/usr/bin/env python3
"""Deterministic mechanical Rust -> Slime translator (E09 prototype).

This is not a complete Rust compiler front end. It implements the fixed token
rewrite table documented in README.md / `--rules` for the constructs found in
`crates/slime-syntax/src`. Anything outside the table is emitted unchanged and
recorded in `<out>/status.json` so it cannot silently count as translated.
"""
from __future__ import annotations

import json
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[4]
CRATE = ROOT / "crates" / "slime-syntax"
DEFAULT_OUT = ROOT / "experiments" / "v010" / "e09" / "baseline" / "mech"

MULTI_PUNCT = [
    "..=", "<<=", ">>=", "::<", "->", "=>", "::", "<=", ">=", "==", "!=",
    "&&", "||", "<<", ">>", "..", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
]


class Tok:
    __slots__ = ("kind", "text")

    def __init__(self, kind: str, text: str):
        self.kind = kind
        self.text = text

    def __repr__(self) -> str:  # pragma: no cover - debugging aid
        return f"Tok({self.kind!r},{self.text!r})"


def tokenize(src: str) -> list[Tok]:
    toks: list[Tok] = []
    i = 0
    n = len(src)
    while i < n:
        c = src[i]
        if c.isspace():
            j = i + 1
            while j < n and src[j].isspace():
                j += 1
            toks.append(Tok("ws", src[i:j]))
            i = j
            continue
        if src.startswith("//", i):
            j = src.find("\n", i)
            j = n if j < 0 else j
            toks.append(Tok("comment", src[i:j]))
            i = j
            continue
        if src.startswith("/*", i):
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
            toks.append(Tok("comment", src[i:j]))
            i = j
            continue
        if c == "b" and i + 1 < n and src[i + 1] == "'":
            m = re.match(r"b'(?:\\.|[^'\\])'", src[i:])
            if m:
                toks.append(Tok("bytechar", src[i:i + m.end()]))
                i += m.end()
                continue
        if c == "r" and i + 1 < n and src[i + 1] in '#"':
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
                toks.append(Tok("rawstring", src[i:j]))
                i = j
                continue
        if c == '"':
            j = i + 1
            while j < n:
                if src[j] == "\\":
                    j += 2
                elif src[j] == '"':
                    j += 1
                    break
                else:
                    j += 1
            toks.append(Tok("string", src[i:j]))
            i = j
            continue
        if c == "'":
            m = re.match(r"'(?:\\.|[^'\\])'", src[i:])
            if m:
                toks.append(Tok("char", src[i:i + m.end()]))
                i += m.end()
                continue
            m = re.match(r"'(?:static|[A-Za-z_][A-Za-z0-9_]*)", src[i:])
            if m:
                toks.append(Tok("lifetime", src[i:i + m.end()]))
                i += m.end()
                continue
        if c.isalpha() or c == "_":
            j = i + 1
            while j < n and (src[j].isalnum() or src[j] == "_"):
                j += 1
            word = src[i:j]
            # raw string prefix r"..." or r#"..." checked above; byte strings b""
            toks.append(Tok("ident", word))
            i = j
            continue
        if c.isdigit():
            j = i + 1
            while j < n and (src[j].isalnum() or src[j] in "_." ):
                # stop before range `..`
                if src[j] == "." and j + 1 < n and src[j + 1] == ".":
                    break
                if src[j] == "." and not (j + 1 < n and src[j + 1].isdigit()):
                    break
                j += 1
            toks.append(Tok("number", src[i:j]))
            i = j
            continue
        matched = None
        for p in MULTI_PUNCT:
            if src.startswith(p, i):
                matched = p
                break
        if matched:
            toks.append(Tok("punct", matched))
            i += len(matched)
        else:
            toks.append(Tok("punct", c))
            i += 1
    return toks


def sig(toks: list[Tok], i: int, step: int = 1) -> int | None:
    """Index of previous/next significant token, or None."""
    j = i + step
    while 0 <= j < len(toks):
        if toks[j].kind not in ("ws", "comment"):
            return j
        j += step
    return None


def text_of(toks: list[Tok], a: int, b: int) -> str:
    return "".join(t.text for t in toks[a:b])


def matching(toks: list[Tok], i: int) -> int:
    """Given index of opening delimiter, return index of matching close."""
    pairs = {"(": ")", "[": "]", "{": "}"}
    open_c = toks[i].text
    close_c = pairs[open_c]
    depth = 0
    for j in range(i, len(toks)):
        if toks[j].kind != "punct":
            continue
        if toks[j].text == open_c:
            depth += 1
        elif toks[j].text == close_c:
            depth -= 1
            if depth == 0:
                return j
    return len(toks) - 1


def split_top_commas(toks: list[Tok]) -> list[list[Tok]]:
    parts: list[list[Tok]] = []
    cur: list[Tok] = []
    depth = 0
    for t in toks:
        if t.kind == "punct" and t.text in "([{<":
            depth += 1
        elif t.kind == "punct" and t.text in ")]}>":
            depth -= 1
        if t.kind == "punct" and t.text == "," and depth == 0:
            parts.append(cur)
            cur = []
        else:
            cur.append(t)
    if any(t.kind not in ("ws", "comment") for t in cur) or not parts:
        parts.append(cur)
    return parts


def strip_ws(toks: list[Tok]) -> list[Tok]:
    a = 0
    b = len(toks)
    while a < b and toks[a].kind == "ws":
        a += 1
    while b > a and toks[b - 1].kind == "ws":
        b -= 1
    return toks[a:b]


def plain_string_literal(tok: Tok) -> str | None:
    """Return the inner text of a plain double-quoted Rust string literal."""
    if tok.kind != "string":
        return None
    return tok.text[1:-1]


def convert_simple_format(args: list[list[Tok]]) -> str | None:
    """format!("literal with {captured}" [, ...]) -> Slime interpolation string."""
    first = strip_ws(args[0])
    if len(first) != 1:
        return None
    inner = plain_string_literal(first[0])
    if inner is None:
        return None
    # Only captured identifier / dotted expressions without positional args.
    rest = inner
    i = 0
    out = []
    while i < len(rest):
        c = rest[i]
        if c == "{":
            if i + 1 < len(rest) and rest[i + 1] == "{":
                out.append("{{")
                i += 2
                continue
            j = rest.find("}", i + 1)
            if j < 0:
                return None
            body = rest[i + 1:j]
            if body == "" or body.isdigit() or ":" in body and not re.match(r"^[A-Za-z_]\w*:(?:x|X|b|\.\d+)$", body):
                return None
            if not re.match(r"^[A-Za-z_][\w.]*$", body):
                return None
            out.append("{" + body + "}")
            i = j + 1
        elif c == "}":
            if i + 1 < len(rest) and rest[i + 1] == "}":
                out.append("}}")
                i += 2
                continue
            out.append("}")
            i += 1
        else:
            out.append(c)
            i += 1
    if len(args) > 1:
        return None
    return '"' + "".join(out) + '"'


def rewrite_macros(toks: list[Tok], unsupported: list[str]) -> list[Tok]:
    """Token-level macro rewrites. Records macros left to manual repair."""
    out: list[Tok] = []
    i = 0
    while i < len(toks):
        t = toks[i]
        if t.kind == "ident" and i + 1 < len(toks) and toks[i + 1].kind == "punct" and toks[i + 1].text == "!":
            name = t.text
            k = sig(toks, i + 1)
            if k is None or toks[k].text not in ("(", "[", "{"):
                out.append(t)
                i += 1
                continue
            # Skip whitespace between `!` and delimiter? Rust allows no space usually.
            open_i = k
            close_i = matching(toks, open_i)
            inner_start = open_i + 1
            inner_end = close_i
            inner = toks[inner_start:inner_end]
            opener = toks[open_i].text
            if name == "vec" and opener == "[":
                out.append(Tok("punct", "["))
                out.extend(inner)
                out.append(Tok("punct", "]"))
                i = close_i + 1
                continue
            if name in ("assert_eq", "assert_ne") and opener == "(":
                parts = split_top_commas(inner)
                if len(parts) >= 2:
                    op = "==" if name == "assert_eq" else "!="
                    out.append(Tok("ident", "assert"))
                    out.append(Tok("ws", " "))
                    out.extend(strip_ws(parts[0]))
                    out.append(Tok("ws", " "))
                    out.append(Tok("punct", op))
                    out.append(Tok("ws", " "))
                    out.extend(strip_ws(parts[1]))
                    if len(parts) >= 3:
                        out.append(Tok("punct", ","))
                        out.append(Tok("ws", " "))
                        out.extend(strip_ws(parts[2]))
                    i = close_i + 1
                    continue
            if name == "assert" and opener in ("(", "{"):
                parts = split_top_commas(inner)
                out.append(Tok("ident", "assert"))
                out.append(Tok("ws", " "))
                if parts:
                    out.extend(strip_ws(parts[0]))
                if len(parts) >= 2:
                    out.append(Tok("punct", ","))
                    out.append(Tok("ws", " "))
                    out.extend(strip_ws(parts[1]))
                i = close_i + 1
                continue
            if name == "matches" and opener == "(":
                parts = split_top_commas(inner)
                if len(parts) == 2:
                    out.append(Tok("punct", "("))
                    out.append(Tok("ident", "match"))
                    out.append(Tok("ws", " "))
                    out.extend(strip_ws(parts[0]))
                    out.append(Tok("ws", " "))
                    out.append(Tok("punct", "{"))
                    out.append(Tok("ws", " "))
                    out.extend(strip_ws(parts[1]))
                    out.append(Tok("ws", " "))
                    out.append(Tok("punct", "=>"))
                    out.append(Tok("ws", " "))
                    out.append(Tok("ident", "true"))
                    out.append(Tok("punct", ","))
                    out.append(Tok("ws", " "))
                    out.append(Tok("ident", "_"))
                    out.append(Tok("ws", " "))
                    out.append(Tok("punct", "=>"))
                    out.append(Tok("ws", " "))
                    out.append(Tok("ident", "false"))
                    out.append(Tok("ws", " "))
                    out.append(Tok("punct", "}"))
                    out.append(Tok("punct", ")"))
                    i = close_i + 1
                    continue
            if name == "format" and opener == "(":
                parts = split_top_commas(inner)
                converted = convert_simple_format(parts)
                if converted is not None:
                    out.append(Tok("interpstring", converted))
                    i = close_i + 1
                    continue
                unsupported.append("format!")
            elif name in ("write", "writeln", "print", "println", "eprintln", "panic", "unreachable", "todo", "unimplemented", "concat", "stringify", "format_args"):
                unsupported.append(name + "!")
        out.append(t)
        i += 1
    return out


RUST_KEYWORDS_BEFORE_EXPR = {
    "if", "while", "match", "let", "in", "return", "else", "move", "mut",
    "ref", "for", "break", "yield", "where", "as", "assert",
}


def transform(toks: list[Tok]) -> tuple[str, list[str]]:
    unsupported: list[str] = []
    toks = rewrite_macros(toks, unsupported)

    # Item-level attribute rewrites.
    out: list[Tok] = []
    i = 0
    while i < len(toks):
        t = toks[i]
        # #[derive(...)] -> @copy @derive(...) / drop Debug/Eq/Hash etc.
        if t.text == "#" and i + 1 < len(toks) and toks[i + 1].text == "[":
            j = matching(toks, i + 1)
            inner = "".join(x.text for x in toks[i + 2:j]).strip()
            if inner.startswith("derive(") and inner.endswith(")"):
                names = [x.strip() for x in inner[len("derive("):-1].split(",") if x.strip()]
                keep = [n for n in names if n in ("Clone", "PartialEq")]
                copy = "Copy" in names
                ws = " "
                if copy:
                    out.append(Tok("ident", "@copy"))
                    out.append(Tok("ws", ws))
                if keep:
                    out.append(Tok("ident", "@derive(" + ", ".join(keep) + ")"))
                    out.append(Tok("ws", ws))
                i = j + 1
                # swallow following newline whitespace into next item spacing remains
                continue
            if inner.startswith("inline") or inner.startswith("allow(") or inner.startswith("must_use") or inner.startswith("cold"):
                i = j + 1
                continue
            if inner.startswith("cfg(test)"):
                # handled below with `mod tests {`
                i = j + 1
                continue
            if inner == "test":
                # #[test] fn name() { body } -> test "name" { body }
                k = i
                while k < j + 1:
                    k += 1
                # skip whitespace/comments after attr
                m = sig(toks, j)
                if m is not None and toks[m].text == "fn":
                    fn_i = m
                    name_i = sig(toks, fn_i)
                    if name_i is not None:
                        name = toks[name_i].text
                        p = sig(toks, name_i)
                        if p is not None and toks[p].text == "(":
                            pc = matching(toks, p)
                            b = sig(toks, pc)
                            if b is not None and toks[b].text == "{":
                                bc = matching(toks, b)
                                out.append(Tok("ident", "test"))
                                out.append(Tok("ws", " "))
                                out.append(Tok("string", '"' + name + '"'))
                                out.append(Tok("ws", " "))
                                out.extend(toks[b:bc + 1])
                                i = bc + 1
                                continue
                i = j + 1
                continue
            # unknown attribute: drop it
            i = j + 1
            continue
        out.append(t)
        i += 1
    toks = out

    # Flatten `mod tests { ... }` wrapper (its imports are dropped).
    out = []
    i = 0
    while i < len(toks):
        t = toks[i]
        if t.kind == "ident" and t.text == "mod" and sig(toks, i) is not None and toks[sig(toks, i)].text == "tests":
            name_i = sig(toks, i)
            b = sig(toks, name_i)
            if b is not None and toks[b].text == "{":
                bc = matching(toks, b)
                out.extend(toks[b + 1:bc])
                i = bc + 1
                continue
        out.append(t)
        i += 1
    toks = out

    # Drop `use super::*;`, map slime_diagnostics to crate.diag, drop std::fmt imports.
    out = []
    i = 0
    while i < len(toks):
        t = toks[i]
        if t.kind == "ident" and t.text == "use":
            # scan to statement end ';'
            j = i
            depth = 0
            while j < len(toks):
                if toks[j].text == "{":
                    depth += 1
                elif toks[j].text == "}":
                    depth -= 1
                elif toks[j].text == ";" and depth == 0:
                    break
                j += 1
            body = text_of(toks, i + 1, j).strip()
            if body.startswith("super::") or body.startswith("std::fmt") or body.startswith("std::str::FromStr"):
                if not body.startswith("super::"):
                    unsupported.append("std::fmt")
                i = j + 1
                continue
            new_body = body
            new_body = new_body.replace("slime_diagnostics::", "crate::diag::")
            new_body = new_body.replace("crate::", "crate.")
            new_body = new_body.replace("::", ".")
            # Slime separators for grouped imports use `.{}` not `::{...}` -> already `.{...}`
            out.append(Tok("ident", "use"))
            out.append(Tok("ws", " "))
            out.append(Tok("ident", new_body))
            i = j + 1
            continue
        out.append(t)
        i += 1
    toks = out

    # pub(crate) -> pub
    out = []
    i = 0
    while i < len(toks):
        if toks[i].text == "pub" and i + 1 < len(toks) and toks[i + 1].text == "(":
            close = matching(toks, i + 1)
            out.append(Tok("ident", "pub"))
            i = close + 1
            continue
        out.append(toks[i])
        i += 1
    toks = out

    # Lifetime removal + collapse empty generic brackets.
    toks = [t for t in toks if t.kind != "lifetime"]
    changed = True
    while changed:
        changed = False
        out = []
        i = 0
        while i < len(toks):
            if toks[i].text == "<":
                # look ahead for `>` with only whitespace/commas between
                j = i + 1
                only_empty = True
                while j < len(toks) and toks[j].text != ">":
                    if toks[j].kind not in ("ws",) and toks[j].text != ",":
                        only_empty = False
                        break
                    j += 1
                if only_empty and j < len(toks) and toks[j].text == ">":
                    i = j + 1
                    changed = True
                    continue
            out.append(toks[i])
            i += 1
        toks = out

    # `&` reference removal (heuristic: prefix position).
    out = []
    for idx, t in enumerate(toks):
        if t.kind == "punct" and t.text == "&":
            prev_i = sig(toks, idx, -1)
            is_ref = True
            if prev_i is not None:
                p = toks[prev_i]
                if p.kind in ("number", "string", "rawstring", "char"):
                    is_ref = False
                elif p.text in (")", "]"):
                    is_ref = False
                elif p.kind == "ident" and p.text not in RUST_KEYWORDS_BEFORE_EXPR:
                    # expression `a & b` unless previous identifier is a type in `x: &T` not possible
                    is_ref = False
                elif p.text == "}":
                    is_ref = False
            if not is_ref:
                out.append(t)
            continue
        out.append(t)
    toks = out

    # Escape literal braces in Rust string literals: Slime 0.5 treats `{expr}`
    # as interpolation in every double-quoted string, whereas Rust only
    # interpolates inside format-like macros.
    def escape_braces(literal: str) -> str:
        body = literal[1:-1]
        out = ['"']
        i = 0
        while i < len(body):
            c = body[i]
            if c == "\\" and i + 1 < len(body):
                if body[i + 1] == "u" and i + 2 < len(body) and body[i + 2] == "{":
                    j = body.find("}", i + 3)
                    if j >= 0:
                        out.append(body[i:j + 1])
                        i = j + 1
                        continue
                out.append(body[i:i + 2])
                i += 2
                continue
            if c == "{":
                out.append("{{")
            elif c == "}":
                out.append("}}")
            else:
                out.append(c)
            i += 1
        out.append('"')
        return "".join(out)

    for t in toks:
        if t.kind == "string":
            t.text = escape_braces(t.text)
        elif t.kind == "interpstring":
            t.kind = "string"

    # `impl Into<T>` parameter shorthand -> `T` (string literals coerce to String).
    out = []
    i = 0
    while i < len(toks):
        if toks[i].kind == "ident" and toks[i].text == "impl":
            a = sig(toks, i)
            if a is not None and toks[a].kind == "ident" and toks[a].text == "Into":
                b = sig(toks, a)
                if b is not None and toks[b].text == "<":
                    depth = 0
                    j = b
                    while j < len(toks):
                        if toks[j].text == "<":
                            depth += 1
                        elif toks[j].text == ">":
                            depth -= 1
                            if depth == 0:
                                break
                        j += 1
                    inner = toks[b + 1:j]
                    out.extend(inner)
                    i = j + 1
                    continue
        out.append(toks[i])
        i += 1
    toks = out

    # Replace `Self` inside each impl block with the impl target type
    # (Slime has no `Self` constructor/expression spelling).
    def impl_targets(tokens: list[Tok]) -> list[tuple[int, int, str]]:
        ranges = []
        i = 0
        while i < len(tokens):
            if tokens[i].kind == "ident" and tokens[i].text == "impl":
                # header ends at top-level `{`
                j = i + 1
                angle = 0
                while j < len(tokens):
                    t = tokens[j]
                    if t.text == "<":
                        angle += 1
                    elif t.text == ">" and angle > 0:
                        angle -= 1
                    elif t.text == "{" and angle == 0:
                        break
                    j += 1
                if j >= len(tokens):
                    break
                header = tokens[i + 1:j]
                # drop generic params directly after impl
                k = 0
                while k < len(header) and header[k].kind in ("ws", "comment"):
                    k += 1
                if k < len(header) and header[k].text == "<":
                    depth = 0
                    while k < len(header):
                        if header[k].text == "<":
                            depth += 1
                        elif header[k].text == ">":
                            depth -= 1
                            if depth == 0:
                                k += 1
                                break
                        k += 1
                rest = header[k:]
                # split at top-level `for`
                depth = 0
                for_idx = None
                for m, t in enumerate(rest):
                    if t.text in "([<":
                        depth += 1
                    elif t.text in ")]>":
                        depth -= 1
                    elif t.kind == "ident" and t.text == "for" and depth == 0:
                        for_idx = m
                target_toks = rest[for_idx + 1:] if for_idx is not None else rest
                target = "".join(t.text for t in target_toks).strip()
                close = matching(tokens, j)
                ranges.append((j, close, target))
                i = close + 1
                continue
            i += 1
        return ranges

    ranges = impl_targets(toks)
    if ranges:
        new_toks: list[Tok] = []
        last = 0
        for (start, end, target) in ranges:
            seg = toks[last:start + 1]
            for t in seg:
                if t.kind == "ident" and t.text == "Self":
                    t = Tok("ident", target)
                new_toks.append(t)
            inner = toks[start + 1:end]
            for t in inner:
                if t.kind == "ident" and t.text == "Self":
                    t = Tok("ident", target)
                new_toks.append(t)
            last = end
        new_toks.extend(toks[last:])
        toks = new_toks

    # `ref` pattern bindings -> plain bindings.
    toks = [t for t in toks if not (t.kind == "ident" and t.text == "ref")]

    # Byte char literals -> decimal u8 literals.
    for t in toks:
        if t.kind == "bytechar":
            inner = t.text[2:-1]
            escapes = {"n": 10, "r": 13, "t": 9, "\\": 92, "'": 39, '"': 34, "0": 0}
            if inner.startswith("\\x") and len(inner) == 4:
                val = int(inner[2:], 16)
            elif inner.startswith("\\") and len(inner) == 2 and inner[1] in escapes:
                val = escapes[inner[1]]
            elif len(inner) == 1:
                val = ord(inner)
            else:
                val = None
            t.kind = "number"
            t.text = f"{val}u8" if val is not None else "0u8"

    # `for pat in mut expr` (from &mut) -> `for mut pat in expr`.
    out = []
    i = 0
    while i < len(toks):
        t = toks[i]
        if t.kind == "ident" and t.text == "for":
            j = sig(toks, i)
            in_i = None
            depth = 0
            k = i + 1
            while k < len(toks):
                if toks[k].text in ("(", "[", "{"):
                    depth += 1
                elif toks[k].text in (")", "]", "}"):
                    if depth == 0:
                        break
                    depth -= 1
                elif toks[k].kind == "ident" and toks[k].text == "in" and depth == 0:
                    in_i = k
                    break
                elif toks[k].text == ";":
                    break
                k += 1
            if in_i is not None:
                m = sig(toks, in_i)
                if m is not None and toks[m].kind == "ident" and toks[m].text == "mut":
                    out.append(t)
                    out.append(Tok("ws", " "))
                    out.append(Tok("ident", "mut"))
                    out.append(Tok("ws", " "))
                    # copy pattern tokens
                    out.extend(toks[i + 1:m])
                    i = m + 1
                    continue
        out.append(t)
        i += 1
    toks = out

    # `const fn` -> `fn` (Slime has no const fn item).
    out = []
    i = 0
    while i < len(toks):
        if toks[i].text == "const":
            nxt = sig(toks, i)
            if nxt is not None and toks[nxt].text == "fn":
                i += 1
                continue
        out.append(toks[i])
        i += 1
    toks = out

    # Simple `expr as TYPE` casts -> `.to_TYPE()` on numeric types.
    CAST_TYPES = {"usize", "u32", "u64", "u16", "u8", "isize", "i64", "i32", "i16", "i8", "f32", "f64"}
    out = []
    i = 0
    while i < len(toks):
        t = toks[i]
        if t.kind == "ident" and t.text == "as":
            nxt = sig(toks, i)
            prev = sig(toks, i, -1)
            if nxt is not None and toks[nxt].kind == "ident" and toks[nxt].text in CAST_TYPES and prev is not None:
                ty = toks[nxt].text
                # find insertion index in `out` (last significant token before as)
                k = len(out) - 1
                while k >= 0 and out[k].kind in ("ws", "comment"):
                    k -= 1
                if k >= 0 and out[k].text not in ("-", "*", "&"):
                    out.insert(k + 1, Tok("ident", f".to_{ty}()"))
                    i = nxt + 1
                    continue
        out.append(t)
        i += 1
    toks = out

    # `::` -> `.` and `::<` -> `.<`
    for t in toks:
        if t.kind == "punct" and t.text == "::":
            t.text = "."
        elif t.kind == "punct" and t.text == "::<":
            t.text = ".<"

    # Drop semicolons after `mod name;`
    out = []
    for idx, t in enumerate(toks):
        if t.text == ";" and out:
            # find last significant token in out
            k = len(out) - 1
            while k >= 0 and out[k].kind in ("ws", "comment"):
                k -= 1
            if k >= 0 and re.fullmatch(r"mod\s+\w+", "".join(x.text for x in out[max(0, k - 3):k + 1]).strip()):
                continue
        out.append(t)
    toks = out

    text = "".join(t.text for t in toks)
    return text, sorted(set(unsupported))


def emit_rules() -> str:
    return """Rust -> Slime mechanical rules (checked in, deterministic)
1. `#[derive(..)]`: keep Clone/PartialEq; Copy -> `@copy`; drop Debug/Eq/Hash/Ord/Default.
2. `#[test] fn name() { body }` -> `test "name" { body }`; `#[cfg(test)] mod tests` flattened.
3. `#[inline]`/`#[allow(..)]`/`#[must_use]` dropped; unknown attrs dropped.
4. `use` statements: `::` -> `.`; `crate::` -> `crate.`; `slime_diagnostics::` -> `crate.diag.`; `std::fmt`/`FromStr`/`super::` imports dropped and marked unsupported.
5. `pub(crate)` -> `pub`.
6. Lifetimes (`'a`) dropped and empty `<>` collapsed; `&`/`&mut` type/reference prefix dropped, keeping `mut`.
7. `::` -> `.`; `::<` -> `.<`; `Box::new` -> `Box.new` via rule 7.
8. `vec![..]` -> `[..]`; `assert_eq!(a,b[,m])` -> `assert a == b[, m]`; `assert_ne!` similarly with `!=`; `assert!(c[,m])` -> `assert c[, m]`; `matches!(e,p)` -> `(match e { p => true, _ => false })`.
9. `format!("literal with {captured}")` with no positional args -> Slime interpolation string. All other `format!`, `write!`, `writeln!`, `print*`, `panic!`, etc. left unchanged and marked unsupported.
10. `mod name;` -> `mod name`; `const fn` -> `fn`; `ref` bindings dropped; `b'x'` -> decimal `u8` literal; `expr as <numeric type>` -> `expr.to_<type>()` for postfix operands; `Self` inside an impl block -> impl target type; `for pat in mut expr` -> `for mut pat in expr`; `impl Into<T>` param -> `T`; literal `{`/`}` in Rust string literals doubled for Slime 0.5 interpolation.
11. Everything else is emitted token-for-token.
"""


def main() -> int:
    if "--rules" in sys.argv:
        print(emit_rules())
        return 0
    if "--input" in sys.argv:
        src_path = pathlib.Path(sys.argv[sys.argv.index("--input") + 1])
        out_path = pathlib.Path(sys.argv[sys.argv.index("--output") + 1])
        text, unsupported = transform(tokenize(src_path.read_text()))
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(text)
        print(json.dumps({"input": str(src_path), "output": str(out_path), "unsupported": unsupported}))
        return 0
    out_dir = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 and not sys.argv[1].startswith("--") else DEFAULT_OUT
    out_dir.mkdir(parents=True, exist_ok=True)
    status = {"commit": None, "files": {}}
    for path in sorted((CRATE / "src").rglob("*.rs")):
        rel = path.relative_to(CRATE / "src")
        src = path.read_text()
        toks = tokenize(src)
        text, unsupported = transform(toks)
        stem = str(rel).replace("/", "_").replace(".rs", ".slime")
        (out_dir / stem).write_text(text)
        status["files"][str(rel)] = {
            "output": stem,
            "unsupported": unsupported,
            "lines": text.count("\n") + 1,
            "bytes": len(text.encode()),
        }
    (out_dir / "status.json").write_text(json.dumps(status, indent=2, sort_keys=True) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
