#!/usr/bin/env python3
"""Validate and run the Slime conformance table.

Every row is a language feature or library operation. Every backend column
holds one runnable program marked either `works` or `refused:E<code>`.

Default mode validates the table, the generated documentation and then runs
every cell on every backend, failing on the first disagreement between the
declared status and the observed compiler behavior.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from functools import lru_cache
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
TABLE_PATH = HERE / "table.toml"
CONTRACT_PATH = ROOT / "contracts" / "v007_ops.toml"
SPEC_DIR = ROOT / "docs" / "spec"
BACKENDS = ("vm", "jit", "native", "wasm")
STATUS_RE = re.compile(r"works|refused:(?:E(?!0000)\d{4}|E_[A-Z][A-Z0-9_]*|TRAP_\d+)")
CODE_RE = re.compile(r"\b(E\d{4}|E_[A-Z0-9_]+)\b")
TRAP_RE = re.compile(r"trap(?:ped)?(?:\s*\(?\s*code\s*(\d+))?|trap code (\d+)", re.I)


# ---------------------------------------------------------------------------
# Spec rules: every Markdown heading in docs/spec is a rule with a stable id.

def spec_rules() -> dict[str, str]:
    rules: dict[str, str] = {}
    fence = False
    for path in sorted(SPEC_DIR.glob("*.md")):
        stem = path.name[:2]
        text = path.read_text().splitlines()
        seen: dict[str, int] = {}
        for line in text:
            if line.startswith("```"):
                fence = not fence
                continue
            if fence:
                continue
            m = re.match(r"^(#{2,4})\s+(.*?)\s*#*$", line)
            if not m:
                continue
            title = m.group(2).strip()
            num = re.match(r"^(\d+(?:\.\d+)*)\.?\s", title)
            if num:
                slug = num.group(1)
            else:
                slug = re.sub(r"[^a-z0-9]+", "-", title.lower()).strip("-")
                # Drop markdown formatting/backticks already gone through regex.
                if not slug:
                    continue
            key = f"{stem}#{slug}"
            if key in rules:
                seen[key] = seen.get(key, 0) + 1
                key = f"{key}-{seen[key]}"
            rules[key] = title
    return rules


def load_table() -> dict:
    return tomllib.loads(TABLE_PATH.read_text())


@lru_cache(maxsize=1)
def load_contract() -> dict:
    return tomllib.loads(CONTRACT_PATH.read_text())


def strip_comments_and_strings(src: str) -> str:
    """Blank comments and string/char literals while preserving offsets/newlines."""
    out = list(src)
    n = len(src)
    i = 0
    def blank(a: int, b: int, placeholder: bool = False) -> None:
        for k in range(a, min(b, n)):
            if src[k] not in "\r\n":
                out[k] = " "
        if placeholder and a < n:
            out[a] = "0"
    while i < n:
        c = src[i]
        if c == "/" and i + 1 < n and src[i + 1] == "/":
            j = src.find("\n", i)
            if j < 0:
                j = n
            blank(i, j)
            i = j
            continue
        if c == "/" and i + 1 < n and src[i + 1] == "*":
            depth, j = 1, i + 2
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
            continue
        if c == "r" and i + 1 < n and src[i + 1] == "#":
            m = re.match(r'r(#+)"', src[i:])
            if m:
                hashes = m.group(1)
                end = src.find('"' + hashes, i + len(m.group(0)))
                j = n if end < 0 else end + 1 + len(hashes)
                blank(i, j, placeholder=True)
                i = j
                continue
        if c == "r" and i + 1 < n and src[i + 1] == '"':
            j = i + 2
            while j < n:
                if src[j] == "\\":
                    j += 2
                    continue
                if src[j] == '"':
                    j += 1
                    break
                j += 1
            blank(i, j, placeholder=True)
            i = j
            continue
        if c == '"':
            j = i + 1
            while j < n:
                if src[j] == "\\":
                    j += 2
                    continue
                if src[j] == '"':
                    j += 1
                    break
                j += 1
            blank(i, j, placeholder=True)
            i = j
            continue
        if c == "'":
            j = i + 1
            if j < n and src[j] == "\\":
                j += 2
                while j < n and src[j] not in ("'", "\n"):
                    j += 1
                if j < n and src[j] == "'":
                    j += 1
            elif j < n:
                j += 1
                if j < n and src[j] == "'":
                    j += 1
            blank(i, j, placeholder=True)
            i = j
            continue
        i += 1
    return "".join(out)


def _matching(text: str, start: int, open_ch: str, close_ch: str) -> int:
    depth = 0
    for i in range(start, len(text)):
        if text[i] == open_ch:
            depth += 1
        elif text[i] == close_ch:
            depth -= 1
            if depth == 0:
                return i
    return -1


Body = tuple[str, str, int]


def function_bodies(clean: str) -> list[Body]:
    """Return (name, body, character offset) for fn declarations in comment/string-free code."""
    bodies: list[Body] = []
    for m in re.finditer(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)\s*", clean):
        j = m.end()
        if j < len(clean) and clean[j] == "<":
            end = clean.find(">", j)
            if end < 0:
                continue
            j = end + 1
        while j < len(clean) and clean[j].isspace():
            j += 1
        if j >= len(clean) or clean[j] != "(":
            continue
        close = _matching(clean, j, "(", ")")
        if close < 0:
            continue
        k = close + 1
        body_start = -1
        while k < len(clean):
            if clean.startswith("uses", k) and (k == 0 or not (clean[k - 1].isalnum() or clean[k - 1] == "_")):
                b = clean.find("{", k)
                if b < 0:
                    break
                end = _matching(clean, b, "{", "}")
                if end < 0:
                    break
                k = end + 1
                continue
            if clean[k] == "{":
                body_start = k
                break
            if clean[k] == ";":
                break
            k += 1
        if body_start < 0:
            continue
        end = _matching(clean, body_start, "{", "}")
        if end < 0:
            continue
        bodies.append((m.group(1), clean[body_start + 1:end], body_start + 1))
    return bodies


def reachable_bodies(bodies: list[Body]) -> str:
    by_name: dict[str, list[str]] = {}
    for name, body, _ in bodies:
        by_name.setdefault(name, []).append(body)
    if "main" not in by_name:
        return ""
    seen: set[str] = set()
    queue = ["main"]
    chunks: list[str] = []
    while queue:
        name = queue.pop()
        if name in seen:
            continue
        seen.add(name)
        for body in by_name.get(name, []):
            chunks.append(body)
            for call in re.finditer(r"\b([A-Za-z_][A-Za-z0-9_]*)\s*(?:\.\s*<[^>{}()]*>\s*)?\(", body):
                if call.group(1) in by_name and call.group(1) not in seen:
                    queue.append(call.group(1))
    return "\n".join(chunks)


def _argument_count(text: str, open_idx: int) -> int:
    close_idx = _matching(text, open_idx, "(", ")")
    if close_idx < 0:
        return -1
    inner = text[open_idx + 1:close_idx]
    if not inner.strip():
        return 0
    depth = 0
    parts = []
    start = 0
    for i, ch in enumerate(inner):
        if ch in "([{":
            depth += 1
        elif ch in ")]}":
            depth -= 1
        elif ch == "," and depth == 0:
            parts.append(inner[start:i])
            start = i + 1
    parts.append(inner[start:])
    if parts and not parts[-1].strip():
        parts = parts[:-1]
    return len(parts)


def call_arities(reachable: str, method: str) -> list[int]:
    """Return top-level argument counts for every call matching method."""
    pat = re.compile(r"\b" + re.escape(method) + r"\s*(?:\.\s*<[^>{}()]*>\s*)?\(")
    return [_argument_count(reachable, m.end() - 1) for m in pat.finditer(reachable)
            if _argument_count(reachable, m.end() - 1) >= 0]


# --- constant-expression folding for dead branches and constant matches -------

_CONST_TOKEN = re.compile(
    r"\s*(?:"
    r"(?P<num>0[xX][0-9a-fA-F_]+|0[oO][0-7_]+|0[bB][01_]+|\d[\d_]*(?:\.\d+)?(?:[eE][+-]?\d+)?)"
    r"(?:i8|i16|i32|i64|isize|u8|u16|u32|u64|usize|f32|f64)?"
    r"|(?P<boolean>true|false)"
    r"|(?P<op>&&|\|\||==|!=|<=|>=|<<|>>|[!()\+\-*/%<>&|])"
    r")"
)


def _const_tokens(expr: str):
    tokens = []
    pos = 0
    while pos < len(expr):
        if expr[pos:].strip() == "":
            break
        m = _CONST_TOKEN.match(expr, pos)
        if not m:
            return None
        if m.end() == pos:
            return None
        if m.group("num") is not None:
            raw = m.group("num")
            # suffix begins after the numeric match; token regex consumed it if present
            full = m.group(0).strip()
            suffix = full[len(raw):]
            if suffix in ("f32", "f64") or "." in raw or "e" in raw.lower():
                tokens.append(("val", float(raw.replace("_", ""))))
            else:
                cleaned = raw.replace("_", "")
                if cleaned.lower().startswith("0x"):
                    tokens.append(("val", int(cleaned, 16)))
                elif cleaned.lower().startswith("0o"):
                    tokens.append(("val", int(cleaned, 8)))
                elif cleaned.lower().startswith("0b"):
                    tokens.append(("val", int(cleaned, 2)))
                else:
                    tokens.append(("val", int(cleaned, 10)))
        elif m.group("boolean") is not None:
            tokens.append(("val", m.group("boolean") == "true"))
        else:
            tokens.append(("op", m.group("op")))
        pos = m.end()
    return tokens


class _ConstParser:
    def __init__(self, tokens):
        self.tokens = tokens
        self.i = 0

    def peek(self):
        return self.tokens[self.i] if self.i < len(self.tokens) else (None, None)

    def take(self, kind=None, value=None):
        t = self.peek()
        if t[0] is None or (kind is not None and t[0] != kind) or (value is not None and t[1] != value):
            raise ValueError()
        self.i += 1
        return t

    def parse_or(self):
        left = self.parse_and()
        while self.peek() == ("op", "||"):
            self.i += 1
            right = self.parse_and()
            if not isinstance(left, bool) or not isinstance(right, bool):
                raise ValueError()
            left = left or right
        return left

    def parse_and(self):
        left = self.parse_eq()
        while self.peek() == ("op", "&&"):
            self.i += 1
            right = self.parse_eq()
            if not isinstance(left, bool) or not isinstance(right, bool):
                raise ValueError()
            left = left and right
        return left

    def parse_eq(self):
        left = self.parse_rel()
        while self.peek()[0] == "op" and self.peek()[1] in ("==", "!="):
            op = self.take("op")[1]
            right = self.parse_rel()
            if isinstance(left, bool) or isinstance(right, bool):
                if not (isinstance(left, bool) and isinstance(right, bool)):
                    raise ValueError()
            elif not (isinstance(left, (int, float)) and isinstance(right, (int, float))):
                raise ValueError()
            left = (left == right) if op == "==" else (left != right)
        return left

    def parse_rel(self):
        left = self.parse_add()
        while self.peek()[0] == "op" and self.peek()[1] in ("<", "<=", ">", ">="):
            op = self.take("op")[1]
            right = self.parse_add()
            if isinstance(left, bool) or isinstance(right, bool):
                raise ValueError()
            if not (isinstance(left, (int, float)) and isinstance(right, (int, float))):
                raise ValueError()
            left = {
                "<": left < right, "<=": left <= right,
                ">": left > right, ">=": left >= right,
            }[op]
        return left

    def parse_add(self):
        left = self.parse_mul()
        while self.peek()[0] == "op" and self.peek()[1] in ("+", "-"):
            op = self.take("op")[1]
            right = self.parse_mul()
            if isinstance(left, bool) or isinstance(right, bool):
                raise ValueError()
            if not (isinstance(left, (int, float)) and isinstance(right, (int, float))):
                raise ValueError()
            left = left + right if op == "+" else left - right
        return left

    def parse_mul(self):
        left = self.parse_unary()
        while self.peek()[0] == "op" and self.peek()[1] in ("*", "/", "%"):
            op = self.take("op")[1]
            right = self.parse_unary()
            if isinstance(left, bool) or isinstance(right, bool):
                raise ValueError()
            if not (isinstance(left, (int, float)) and isinstance(right, (int, float))):
                raise ValueError()
            if op == "*":
                left = left * right
            elif right == 0:
                raise ValueError()
            elif op == "/":
                left = left / right if isinstance(left, float) or isinstance(right, float) else int(left / right)
            else:
                if not (isinstance(left, int) and isinstance(right, int)):
                    raise ValueError()
                left = left % right
        return left

    def parse_unary(self):
        if self.peek() == ("op", "!"):
            self.i += 1
            v = self.parse_unary()
            if not isinstance(v, bool):
                raise ValueError()
            return not v
        if self.peek() == ("op", "-"):
            self.i += 1
            v = self.parse_unary()
            if isinstance(v, bool) or not isinstance(v, (int, float)):
                raise ValueError()
            return -v
        if self.peek() == ("op", "+"):
            self.i += 1
            v = self.parse_unary()
            if isinstance(v, bool) or not isinstance(v, (int, float)):
                raise ValueError()
            return v
        if self.peek() == ("op", "("):
            self.i += 1
            v = self.parse_or()
            self.take("op", ")")
            return v
        kind, value = self.peek()
        if kind == "val":
            self.i += 1
            return value
        raise ValueError()


def constant_bool(expr: str):
    """Return True/False for a constant boolean expression, else None."""
    tokens = _const_tokens(expr.strip())
    if not tokens:
        return None
    try:
        parser = _ConstParser(tokens)
        value = parser.parse_or()
        if parser.i != len(tokens):
            return None
        return value if isinstance(value, bool) else None
    except ValueError:
        return None


def constant_scalar(expr: str):
    tokens = _const_tokens(expr.strip())
    if not tokens:
        return None
    try:
        parser = _ConstParser(tokens)
        value = parser.parse_or()
        if parser.i != len(tokens):
            return None
        if isinstance(value, (bool, int, float)):
            return value
        return None
    except ValueError:
        return None


def branch_headers(clean: str):
    """Yield (keyword, start, header_text) for if/while conditions."""
    n = len(clean)
    for m in re.finditer(r"\b(if|while)\b", clean):
        k = m.end()
        depth = 0
        header_end = None
        while k < n:
            ch = clean[k]
            if ch in "([":
                depth += 1
            elif ch in ")]":
                depth = max(0, depth - 1)
            elif ch == "{" and depth == 0:
                header_end = k
                break
            elif ch == ";" and depth == 0:
                header_end = k
                break
            if ch == "}" and depth == 0:
                break
            k += 1
        if header_end is not None:
            yield m.group(1), m.start(), clean[m.end():header_end].strip()


def match_headers(clean: str):
    n = len(clean)
    for m in re.finditer(r"\bmatch\b", clean):
        k = m.end()
        depth = 0
        header_end = None
        while k < n:
            ch = clean[k]
            if ch in "([":
                depth += 1
            elif ch in ")]":
                depth = max(0, depth - 1)
            elif ch == "{" and depth == 0:
                header_end = k
                break
            elif ch in ";" and depth == 0:
                break
            if ch == "}" and depth == 0:
                break
            k += 1
        if header_end is not None:
            yield m.start(), clean[m.end():header_end].strip()


def control_block_ranges(text: str):
    """Return (kind, start, body_open, body_close) for conditional blocks."""
    n = len(text)
    ranges = []
    for m in re.finditer(r"\b(if|while|for|match|else)\b", text):
        kw = m.group(1)
        k = m.end()
        depth = 0
        body = None
        while k < n:
            ch = text[k]
            if ch in "([":
                depth += 1
            elif ch in ")]":
                depth = max(0, depth - 1)
            elif ch == "{" and depth == 0:
                body = k
                break
            elif ch in ";}":
                break
            k += 1
        if body is None:
            continue
        end = _matching(text, body, "{", "}")
        if end > 0:
            ranges.append((kw, body, end))
    # Short-circuit operands may never run, even without a branch body.
    # Include the next line when the operator ends the first line.
    for match in re.finditer(r"(?:&&|\|\|)\s*([^;}\n]+)", text):
        ranges.append(("short-circuit", match.start(), match.end()))
    return ranges


def expected_operation(row: dict):
    """Return (method, kind, regex_or_none) for the operation a library row tests."""
    key = row.get("contract_key", "")
    if key.startswith("op."):
        try:
            op = _contract_ops()[int(key[3:])]
        except Exception:
            return None, "op", None
        return op["method"], "op", None  # scope/paren regex built below
    if key.startswith("builtin."):
        b = _contract_builtins().get(key)
        if not b:
            parts = key.split(".")
            method = parts[-2] if len(parts) >= 3 else None
            return method, "unknown", None
        return b["method"], b["kind"], None
    return None, "unknown", None


def _is_gated(pos: int, ranges: list[tuple[str, int, int]]) -> bool:
    return any(body < pos < end for _, body, end in ranges)


def first_top_level_exit(body: str) -> int:
    """Position of the first `return`/`break`/`continue` at body nesting depth 0.

    Code after an unconditional early exit never runs, so an operation placed
    there must not count as executed.
    """
    depth = 0
    for m in re.finditer(r"[{}]|\b(?:return|break|continue)\b", body):
        tok = m.group(0)
        if tok == "{":
            depth += 1
        elif tok == "}":
            depth -= 1
        elif depth == 0:
            # The exit's own operand (`return x.op()`) still runs: dead code
            # starts at the end of the exit statement.
            nest = 0
            for k in range(m.end(), len(body)):
                ch = body[k]
                if ch in "([{":
                    nest += 1
                elif ch in ")]}":
                    nest -= 1
                    if nest < 0:
                        return k
                elif ch in ";\n" and nest == 0:
                    return k
            return len(body)
    return -1



def library_key(entry: dict) -> str:
    if entry.get("contract_key"):
        return entry["contract_key"]
    if entry.get("kind") == "op":
        return f"op.{entry['id']}"
    return f"builtin.{entry['receiver']}.{entry['method']}.{entry['kind']}"


def expanded_builtins(contract: dict) -> list[dict]:
    """Expand `{R}` builtin templates once per concrete receiver."""
    out: list[dict] = []
    for item in contract.get("builtins", []):
        for recv in (item.get("receivers") or [item.get("receiver")]):
            entry = dict(item)
            entry["receiver"] = recv
            for field in ("signature", "returns", "example"):
                if isinstance(entry.get(field), str):
                    entry[field] = entry[field].replace("{R}", recv)
            entry["params"] = [p.replace("{R}", recv) for p in entry.get("params", [])]
            out.append(entry)
    return out


@lru_cache(maxsize=1)
def _contract_ops() -> dict[int, dict]:
    return {int(op["id"]): op for op in load_contract().get("ops", [])}


@lru_cache(maxsize=1)
def _contract_builtins() -> dict[str, dict]:
    return {library_key({"kind": "builtin", **b}): b for b in expanded_builtins(load_contract())}


def reachable_pattern_matches(bodies: list[Body], pattern: re.Pattern):
    """Return the body, match, gate state and body offset of reachable calls.

    Calls made inside an if/while/for/match/else block propagate gated=True to
    callees, so moving the operation into a helper does not hide a gate.
    """
    by_name: dict[str, list[tuple[str, int]]] = {}
    for name, body, offset in bodies:
        by_name.setdefault(name, []).append((body, offset))
    if "main" not in by_name:
        return []
    seen: set[tuple[str, bool]] = set()
    stack: list[tuple[str, bool]] = [("main", False)]
    out = []
    call_re = re.compile(r"\b([A-Za-z_][A-Za-z0-9_]*)\s*(?:\.\s*<[^>{}()]*>\s*)?\(")
    while stack:
        name, incoming_gated = stack.pop()
        if (name, incoming_gated) in seen:
            continue
        seen.add((name, incoming_gated))
        for body, offset in by_name.get(name, []):
            ranges = control_block_ranges(body)
            exit_at = first_top_level_exit(body)

            def dead(pos: int) -> bool:
                return exit_at >= 0 and pos > exit_at

            for m in pattern.finditer(body):
                out.append((body, m, incoming_gated or _is_gated(m.start(), ranges) or dead(m.start()), offset))
            for cm in call_re.finditer(body):
                callee = cm.group(1)
                if callee in by_name:
                    callee_gated = incoming_gated or _is_gated(cm.start(), ranges) or dead(cm.start())
                    if (callee, callee_gated) not in seen:
                        stack.append((callee, callee_gated))
    return out


ReceiverFacts = dict[int, tuple[str, str]]


@lru_cache(maxsize=32)
def checked_calls(sources: tuple[str, ...]) -> dict[str, ReceiverFacts]:
    """Check a batch once. Rust records byte offsets, Python uses character offsets."""
    if any("\0" in src for src in sources):
        raise ValueError("NUL byte in conformance program")
    result = subprocess.run(
        ["cargo", "run", "--offline", "--quiet", "--locked", "-p", "slime-check",
         "--example", "conformance_receivers"],
        cwd=ROOT, check=True, input="\0".join(sources), text=True, stdout=subprocess.PIPE,
    )
    facts: dict[str, ReceiverFacts] = {src: {} for src in sources}
    for line in result.stdout.splitlines():
        index, offset, method, receiver = line.split("\t")
        source = sources[int(index)]
        position = len(source.encode()[:int(offset)].decode())
        facts[source][position] = method, receiver
    return facts


def receiver_issues(source: str, matches, method: str, receiver: str,
                    facts: ReceiverFacts | None, arity: int | None = None) -> list[str]:
    """Require the same reachable, unconditional call to satisfy every obligation."""
    if facts is None:
        facts = checked_calls((source,))[source]
    actual = set()
    for body, match, gated, offset in matches:
        if gated or (arity is not None and _argument_count(body, match.end() - 1) != arity):
            continue
        fact = facts.get(offset + match.start("method"))
        if fact == (method, receiver):
            return []
        if fact:
            actual.add(fact[1])
    return [f"expected unconditional `{receiver}.{method}` call, checked receivers {sorted(actual)}"]


def source_issues(row: dict, source: str, facts: ReceiverFacts | None = None) -> list[str]:
    """Static guards against stub cells, gated calls and shadowed names."""
    issues: list[str] = []
    clean = strip_comments_and_strings(source)
    for kw, _pos, header in branch_headers(clean):
        if constant_bool(header) is False:
            issues.append(f"constant-false {kw} condition `{header}` creates a dead branch")
    for _pos, header in match_headers(clean):
        if constant_scalar(header) is not None:
            issues.append(f"constant match scrutinee `{header}` creates a dead match arm")
    bodies = function_bodies(clean)
    main_bodies = [body for name, body, _ in bodies if name == "main"]
    if main_bodies and not re.search(r"[A-Za-z0-9_]", main_bodies[0]):
        issues.append("empty main entry does not execute any operation")
    if row.get("kind") != "library":
        return issues
    if not main_bodies:
        issues.append("library cell program has no reachable `main` entry")
        return issues
    reachable = reachable_bodies(bodies)
    if not reachable.strip():
        issues.append("empty reachable code does not execute the operation")
        return issues
    defined_names = {name for name, _, _ in bodies}
    key = row.get("contract_key", "")
    method, kind, _ = expected_operation(row)
    if method is None:
        return issues + [f"unknown library contract key {key}"]
    if method in defined_names:
        issues.append(f"local function `{method}` shadows the contract operation")
        return issues
    if key.startswith("op."):
        try:
            op = _contract_ops()[int(key[3:])]
        except Exception:
            return issues + [f"unknown contract op key {key}"]
        if method in ("spawn", "join_all", "cancel_all"):
            token = r"\bspawn\s*\{" if method == "spawn" else r"\btasks\s*\{"
            if not re.search(token, reachable):
                issues.append(f"reachable code does not invoke scope operation `{method}`")
            return issues
        expected_arity = len(op.get("args") or [])
        pattern = re.compile(
            r"\.\s*(?:<[^>{}()]*>\s*\.\s*)?"
            + "(?P<method>" + re.escape(method) + ")"
            + r"\s*(?:\.\s*<[^>{}()]*>\s*)?\("
        )
        matches = reachable_pattern_matches(bodies, pattern)
        if not matches:
            issues.append(
                f"reachable code does not invoke contract operation `{method}` as a method call"
            )
            return issues
        arities = []
        for body, m, _gated, _ in matches:
            arity = _argument_count(body, m.end() - 1)
            if arity >= 0:
                arities.append(arity)
        if expected_arity not in arities:
            issues.append(
                f"contract operation `{method}` expects {expected_arity} argument(s), "
                f"found call arities {sorted(set(arities))}"
            )
        if not any(not gated for _body, _m, gated, _ in matches):
            issues.append(
                f"tested operation `{method}` is gated behind conditional control flow; "
                "it must run unconditionally"
            )
        if not issues:
            receiver = op["signature"].split(".")[0].split("<")[0]
            # The Desktop contract spells its DesktopWindow handle "Window".
            if op["cap"] == "Desktop" and receiver == "Window":
                receiver = "DesktopWindow"
            issues.extend(receiver_issues(source, matches, method, receiver, facts, expected_arity))
        return issues
    # Expanded built-in operation.
    b = _contract_builtins().get(key)
    if b is None:
        return issues + [f"unknown library contract key {key}"]
    if method == "None":
        pattern = re.compile(r"\bNone\b")
    elif method in ("Some", "Ok", "Err"):
        pattern = re.compile(r"(?:\.\s*)?\b" + re.escape(method) + r"\s*\(")
    elif kind == "free":
        pattern = re.compile(
            r"(?<![A-Za-z0-9_.])"
            + "(?P<method>" + re.escape(method) + ")"
            + r"\s*(?:\.\s*<[^>{}()]*>\s*)?\("
        )
    else:
        pattern = re.compile(
            r"\.\s*(?:<[^>{}()]*>\s*\.\s*)?"
            + "(?P<method>" + re.escape(method) + ")"
            + r"\s*(?:\.\s*<[^>{}()]*>\s*)?\("
        )
    matches = reachable_pattern_matches(bodies, pattern)
    if not matches:
        issues.append(
            f"reachable code does not invoke built-in operation `{method}`"
            + ("" if kind == "free" or method in ("None", "Some", "Ok", "Err") else " as a method call")
        )
        return issues
    if not any(not gated for _body, _m, gated, _ in matches):
        issues.append(
            f"tested operation `{method}` is gated behind conditional control flow; "
            "it must run unconditionally"
        )
    if not issues and kind in ("method", "handle", "static", "cap"):
        issues.extend(receiver_issues(source, matches, method, b["receiver"], facts))
    return issues


def validate(check_docs: bool = True) -> list[str]:
    """Return validation errors (empty means valid)."""
    errors: list[str] = []
    rules = spec_rules()
    table = load_table()
    if table.get("schema") != "slime-conformance-table/1":
        errors.append("schema must be slime-conformance-table/1")
    if tuple(table.get("backends", ())) != BACKENDS:
        errors.append(f"backends must be {list(BACKENDS)}")
    rows = table.get("rows", [])
    programs = {
        ROOT / cell["program"]
        for row in rows if row.get("kind") == "library"
        for cell in row.get("cells", {}).values()
        if cell.get("program", "").startswith("conformance/cases/")
    }
    sources = {path: path.read_text() for path in sorted(programs) if path.is_file()}
    facts = checked_calls(tuple(dict.fromkeys(sources.values())))
    ids: set[str] = set()
    covered: set[str] = set()
    for row in rows:
        rid = row.get("id", "")
        if not rid or rid in ids:
            errors.append(f"duplicate or empty row id: {rid!r}")
        ids.add(rid)
        if row.get("kind") not in ("feature", "library"):
            errors.append(f"{rid}: kind must be feature or library")
        for spec in row.get("spec", []):
            if spec not in rules:
                errors.append(f"{rid}: unknown spec rule {spec}")
            covered.add(spec)
        cells = row.get("cells", {})
        if set(cells) != set(BACKENDS):
            errors.append(f"{rid}: cells must have exactly {list(BACKENDS)}")
        checked_programs: set[str] = set()
        for backend, cell in cells.items():
            if set(cell) != {"program", "status"}:
                errors.append(f"{rid}.{backend}: cell allows only program and status")
            status = cell.get("status", "")
            if not STATUS_RE.fullmatch(status):
                errors.append(f"{rid}.{backend}: invalid status {status!r}")
            program = cell.get("program", "")
            if not program.startswith("conformance/cases/"):
                errors.append(f"{rid}.{backend}: program must be under conformance/cases/")
            if not (ROOT / program).is_file():
                errors.append(f"{rid}.{backend}: missing program {program}")
            elif program not in checked_programs:
                checked_programs.add(program)
                path = ROOT / program
                src = sources[path] if path in sources else path.read_text()
                for issue in source_issues(row, src, facts.get(src)):
                    errors.append(f"{rid} [{program}]: {issue}")
    # Validate non-Slime (C-header / CLI / Rust-API / runtime-backend) spec evidence.
    seen_ev_rules: set[str] = set()
    valid_ev_kinds = {"c_header", "cli", "rust_api", "runtime_backend"}
    for ev in table.get("spec_evidence", []):
        rule = ev.get("rule", "")
        if rule not in rules:
            errors.append(f"spec_evidence: unknown spec rule {rule!r}")
        if rule in seen_ev_rules:
            errors.append(f"spec_evidence: duplicate rule {rule!r}")
        seen_ev_rules.add(rule)
        if ev.get("kind") not in valid_ev_kinds:
            errors.append(f"spec_evidence {rule}: kind must be one of {sorted(valid_ev_kinds)}")
        if not isinstance(ev.get("reason"), str) or not ev["reason"].strip():
            errors.append(f"spec_evidence {rule}: missing reason")
        paths = ev.get("evidence", [])
        if not paths or not isinstance(paths, list):
            errors.append(f"spec_evidence {rule}: evidence must be a non-empty list of repo paths")
        else:
            for p in paths:
                if not isinstance(p, str) or Path(p).is_absolute() or ".." in Path(p).parts or not (ROOT / p).is_file():
                    errors.append(f"spec_evidence {rule}: missing or invalid evidence path {p!r}")
        if rule in rules:
            covered.add(rule)
    missing_rules = sorted(set(rules) - covered)
    if missing_rules:
        errors.append(
            "spec rules without a row: " + ", ".join(missing_rules[:20])
            + (f" (+{len(missing_rules) - 20})" if len(missing_rules) > 20 else "")
        )
    # Contract library coverage: one row per op and builtin.
    contract = load_contract()
    expected_keys: set[str] = set()
    for op in contract.get("ops", []):
        expected_keys.add(library_key({"kind": "op", **op}))
    for b in expanded_builtins(contract):
        expected_keys.add(library_key({"kind": "builtin", **b}))
    library_rows: dict[str, dict] = {}
    for row in rows:
        if row.get("kind") == "library":
            key = row.get("contract_key")
            if not key:
                errors.append(f"{row.get('id')}: library row missing contract_key")
                continue
            if key in library_rows:
                errors.append(f"{row.get('id')}: duplicate contract_key {key}")
            library_rows[key] = row
    missing_ops = sorted(expected_keys - set(library_rows))
    extra_ops = sorted(set(library_rows) - expected_keys)
    if missing_ops:
        errors.append(
            "library operations without rows: " + ", ".join(missing_ops[:10])
            + (f" (+{len(missing_ops) - 10})" if len(missing_ops) > 10 else "")
        )
    if extra_ops:
        errors.append("rows without contract operation: " + ", ".join(extra_ops[:10]))
    seen_gaps = set()
    for gap in table.get("gaps", []):
        rid, backend = gap.get("row"), gap.get("backend")
        if (rid, backend) in seen_gaps:
            errors.append(f"duplicate gap {rid}.{backend}")
        seen_gaps.add((rid, backend))
        if not gap.get("owner", "").strip():
            errors.append(f"gap {rid}.{backend}: missing owner")
        row = next((r for r in rows if r.get("id") == rid), None)
        if row is None or backend not in row.get("cells", {}):
            errors.append(f"gap {rid}.{backend}: unknown cell")
        elif not row["cells"][backend]["status"].startswith("refused:"):
            errors.append(f"gap {rid}.{backend}: cell is not refused")
        elif gap.get("observed") != row["cells"][backend]["status"]:
            errors.append(f"gap {rid}.{backend}: observed refusal differs from cell status")
    if check_docs:
        for name, render in (("TABLE.md", render_docs), ("SPEC_RULES.md", render_spec_docs)):
            path = HERE / name
            if not path.is_file() or path.read_text() != render(table, rules):
                errors.append(f"{name} is missing or stale; run verify.py --write-docs")
    return errors


def render_docs(table: dict, rules: dict[str, str]) -> str:
    rows = table.get("rows", [])
    feature = [r for r in rows if r.get("kind") == "feature"]
    library = [r for r in rows if r.get("kind") == "library"]
    works = sum(1 for r in rows for b in BACKENDS if r["cells"][b]["status"] == "works")
    refused = sum(1 for r in rows for b in BACKENDS if r["cells"][b]["status"] != "works")
    out = [
        "# Slime conformance table",
        "",
        "Generated from `conformance/table.toml` by `conformance/verify.py --write-docs`.",
        "Do not edit by hand. Each cell names a runnable program under",
        "`conformance/cases/` and is either `works` or `refused:<error code>`",
        "(`E<code>` compiler diagnostic or `TRAP_<n>` standardized runtime trap code).",
        "",
        f"- Rows: {len(rows)} ({len(feature)} features, {len(library)} library operations)",
        f"- Cells: {len(rows) * len(BACKENDS)} ({works} works, {refused} refused)",
        f"- Backends: {', '.join(BACKENDS)}",
        f"- Spec rules linked: {len(rules)}",
        f"- Recorded gaps: {len(table.get('gaps', []))}",
        "",
    ]

    def emit_section(title: str, items: list[dict], note: str) -> None:
        out.extend([f"## {title}", "", note, ""])
        for row in items:
            spec = ", ".join(f"`{s}`" for s in row.get("spec", []))
            out.append(f"### `{row['id']}` — {row.get('name', '')}")
            out.append("")
            desc = row.get("description", "").strip()
            if desc:
                out.append(desc)
                out.append("")
            out.append(f"Spec: {spec}.")
            extra = row.get("contract_ref")
            if extra:
                out.append(f"Contract: `{extra}`.")
            out.append("")
            out.append("| Backend | Status | Program |")
            out.append("| --- | --- | --- |")
            for b in BACKENDS:
                cell = row["cells"][b]
                out.append(
                    f"| {b} | `{cell['status']}` | `{cell['program']}` |"
                )
            out.append("")

    emit_section(
        "Language features",
        feature,
        "Each row is one language feature. Every cell runs the listed program on that backend.",
    )
    emit_section(
        "Library operations",
        library,
        "Each row is one operation from `contracts/v007_ops.toml` (capability or handle operation, or built-in method/free function).",
    )
    gaps = table.get("gaps", [])
    out.extend(["## Recorded gaps", ""])
    if not gaps:
        out.append("None.")
    else:
        out.append("Cells where `slime check` passes but building or running the program fails.")
        out.append("")
        out.append("| Row | Backend | Observed | Owner | Reason |")
        out.append("| --- | --- | --- | --- | --- |")
        for gap in gaps:
            out.append(
                f"| `{gap['row']}` | {gap['backend']} | `{gap.get('observed', '')}` | {gap['owner']} | {gap.get('reason', '')} |"
            )
    out.append("")
    return "\n".join(out)


def render_spec_docs(table: dict, rules: dict[str, str]) -> str:
    by_rule: dict[str, list[str]] = {rule: [] for rule in rules}
    for row in table.get("rows", []):
        for spec in row.get("spec", []):
            by_rule.setdefault(spec, []).append(f"`{row['id']}`")
    for ev in table.get("spec_evidence", []):
        ev_paths = ", ".join(f"`{p}`" for p in ev.get("evidence", []))
        note = f"non-Slime ({ev.get('kind', '')}): {ev_paths} — {ev.get('reason', '')}"
        by_rule.setdefault(ev["rule"], []).append(note)
    out = [
        "# Spec rule coverage",
        "",
        "Generated from `conformance/table.toml` and `docs/spec/*.md` by",
        "`conformance/verify.py --write-docs`. Every spec rule must link to at",
        "least one conformance row or strictly validated non-Slime evidence entry.",
        "",
        "| Rule | Title | Rows / Evidence |",
        "| --- | --- | --- |",
    ]
    for rule, title in sorted(rules.items()):
        rows = by_rule.get(rule, [])
        out.append(
            f"| `{rule}` | {title.replace('|', '\\|')} | "
            + (", ".join(rows) if rows else "**MISSING**")
            + " |"
        )
    out.append("")
    return "\n".join(out)


def find_code(text: str) -> str | None:
    m = CODE_RE.search(text)
    return m.group(1) if m else None


def run_cmd(args: list[str], cwd: Path, env: dict[str, str], timeout: int = 120) -> subprocess.CompletedProcess:
    return subprocess.run(
        args, cwd=cwd, env=env, text=True, capture_output=True,
        stdin=subprocess.DEVNULL, timeout=timeout
    )


def observe(slime: str, program: str, backend: str, work: Path) -> tuple[str, str, str]:
    """Return (status, stage, detail). stage is works, check, build or run."""
    src = str(ROOT / program)
    env = os.environ.copy()
    env["SLIME_DESKTOP_HEADLESS"] = "1"
    # Use the same in-memory picker behavior as the VM and JIT providers.
    env["SLIME_DESKTOP_VIRTUAL_PICKER"] = "1"
    env.pop("SLIME_ENFORCE_TIMING", None)
    fixtures = ROOT / "conformance" / "cases" / "fixtures"
    if fixtures.is_dir():
        for item in fixtures.iterdir():
            if item.is_file():
                shutil.copy2(item, work / item.name)
    check_args = [slime, "check", src]
    if backend == "wasm":
        check_args.extend(["--target", "web", "--release"])
    elif backend in ("vm", "jit", "native"):
        check_args.extend(["--target", backend])
    check = run_cmd(check_args, ROOT, env, 60)
    if check.returncode != 0:
        code = find_code(check.stderr + "\n" + check.stdout)
        if not code:
            return "refused:E0000", "check", f"check failed without code:\n{check.stderr[-1500:]}"
        return f"refused:{code}", "check", f"check:{code}"

    if backend in ("vm", "jit"):
        args = [slime, "run", src, "--backend", backend, "--no-record", "--io-mode", "memory"]
        proc = run_cmd(args, work, env, 120)
        if proc.returncode == 0:
            return "works", "works", ""
        out = proc.stderr + "\n" + proc.stdout
        code = find_code(out)
        if code:
            return f"refused:{code}", "run", f"{backend}:{code}"
        if "requires a shared library path for Cranelift JIT" in out:
            return "refused:E_JIT_SHARED_LIBRARY", "build", "jit:shared-library"
        m = (re.search(r"trap[^\n]*?\((\d+)\)", out)
             or re.search(r"trap code (\d+)", out)
             or re.search(r"trap(?:ped)?\s+(\d+)", out))
        if m:
            return f"refused:TRAP_{m.group(1)}", "run", f"{backend} trap {m.group(1)}"
        return "refused:TRAP_RUNTIME", "run", f"{backend} exit {proc.returncode}:\n{out[-1500:]}"

    if backend == "native":
        fs_dir = work / "fs"
        fs_dir.mkdir(exist_ok=True)
        args = [
            slime, "run", src, "--backend", "native", "--no-record",
            "--grant-fs", str(fs_dir), "--grant-db", ":memory:",
            "--grant-net", "loopback",
        ]
        proc = run_cmd(args, work, env, 240)
        if proc.returncode == 0:
            return "works", "works", ""
        out = proc.stderr + "\n" + proc.stdout
        code = find_code(out)
        if code:
            return f"refused:{code}", "run", f"native:{code}"
        m = (re.search(r"trap[^\n]*?\((\d+)\)", out)
             or re.search(r"trap code (\d+)", out)
             or re.search(r"trap(?:ped)?\s+(\d+)", out))
        if m:
            return f"refused:TRAP_{m.group(1)}", "run", f"native trap {m.group(1)}"
        return "refused:TRAP_RUNTIME", "run", f"native exit {proc.returncode}:\n{out[-1500:]}"

    if backend == "wasm":
        out = work / "wasm-out"
        args = [slime, "build", src, "--target", "web", "--release", "--out", str(out)]
        proc = run_cmd(args, work, env, 240)
        if proc.returncode != 0:
            err = proc.stderr + "\n" + proc.stdout
            code = find_code(err)
            if not code:
                return "refused:E0000", "build", f"wasm build failed without code:\n{err[-1500:]}"
            return f"refused:{code}", "build", f"wasm-build:{code}"
        wasms = sorted(out.glob("*.wasm"))
        if not wasms:
            return "refused:E0000", "build", f"wasm build produced no .wasm:\n{proc.stdout[-800:]}"
        runner = str(HERE / "wasm_runner.mjs")
        proc = run_cmd(["node", runner, str(wasms[0]), "main"], out, env, 120)
        if proc.returncode == 0:
            return "works", "works", ""
        err = proc.stderr + "\n" + proc.stdout
        code = find_code(err)
        if code:
            return f"refused:{code}", "run", f"wasm:{code}"
        m = re.search(r"trap code (\d+)", err)
        if m:
            return f"refused:TRAP_{m.group(1)}", "run", f"wasm trap {m.group(1)}"
        return "refused:TRAP_RUNTIME", "run", f"wasm run exit {proc.returncode}:\n{err[-1500:]}"

    return "refused:E0000", "check", f"unknown backend {backend}"

def toml_str(s: str) -> str:
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"') + '"'


def write_table(table: dict) -> None:
    lines = [
        '# Slime conformance table. One row per language feature and library',
        '# operation; one column per backend. Each cell names a runnable program',
        '# and is marked only works or refused:<error code>.',
        '# Regenerate docs with: python3 conformance/verify.py --write-docs',
        f'schema = {toml_str(table["schema"])}',
        "backends = [" + ", ".join(toml_str(b) for b in table["backends"]) + "]",
        "",
    ]
    for row in table["rows"]:
        lines.append("[[rows]]")
        lines.append(f"id = {toml_str(row['id'])}")
        lines.append(f"kind = {toml_str(row['kind'])}")
        lines.append(f"name = {toml_str(row.get('name', ''))}")
        if row.get("contract_key"):
            lines.append(f"contract_key = {toml_str(row['contract_key'])}")
        if row.get("contract_ref"):
            lines.append(f"contract_ref = {toml_str(row['contract_ref'])}")
        lines.append("spec = [" + ", ".join(toml_str(s) for s in row.get("spec", [])) + "]")
        if row.get("description"):
            lines.append(f"description = {toml_str(row['description'])}")
        for b in BACKENDS:
            cell = row["cells"][b]
            lines.append(f"[rows.cells.{b}]")
            lines.append(f"program = {toml_str(cell['program'])}")
            lines.append(f"status = {toml_str(cell['status'])}")
        lines.append("")
    if table.get("spec_evidence"):
        lines.append("# Non-Slime spec rules (C headers, CLI tools, Rust APIs, runtime backends).")
        for ev in table["spec_evidence"]:
            lines.append("[[spec_evidence]]")
            lines.append(f"rule = {toml_str(ev['rule'])}")
            lines.append(f"kind = {toml_str(ev['kind'])}")
            lines.append("evidence = [" + ", ".join(toml_str(p) for p in ev["evidence"]) + "]")
            lines.append(f"reason = {toml_str(ev['reason'])}")
            lines.append("")
    if table.get("gaps"):
        lines.append("# Cells where check passes but build or execution fails, with an owner.")
        for gap in table["gaps"]:
            lines.append("[[gaps]]")
            for k in ("row", "backend", "observed", "owner", "reason"):
                if gap.get(k) is not None:
                    lines.append(f"{k} = {toml_str(gap[k])}")
            lines.append("")
    TABLE_PATH.write_text("\n".join(lines))


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--slime", default=str(ROOT / "target" / "release" / "slime"),
                    help="path to slime CLI")
    ap.add_argument("--jobs", type=int, default=min(8, os.cpu_count() or 4))
    ap.add_argument("--update", action="store_true",
                    help="record observed statuses and gaps into table.toml")
    ap.add_argument("--write-docs", action="store_true",
                    help="regenerate TABLE.md and SPEC_RULES.md and exit")
    ap.add_argument("--row", action="append", default=[],
                    help="restrict execution to matching row ids (repeatable substring)")
    ap.add_argument("--kind", choices=["feature", "library"], help="restrict to a kind")
    ap.add_argument("--validate-only", action="store_true")
    ap.add_argument("--report-gates", action="store_true",
                    help="emit one named CI result per verified backend cell")
    args = ap.parse_args()

    if args.write_docs:
        errors = validate(check_docs=False)
        if errors:
            for e in errors:
                print("INVALID:", e)
            return 1
        table = load_table()
        rules = spec_rules()
        (HERE / "TABLE.md").write_text(render_docs(table, rules))
        (HERE / "SPEC_RULES.md").write_text(render_spec_docs(table, rules))
        print("wrote TABLE.md and SPEC_RULES.md")
        return 0
    errors = validate()
    if args.validate_only or errors:
        for e in errors:
            print("INVALID:", e)
        print(f"validate: {len(errors)} error(s)")
        return 1 if errors else 0

    table = load_table()
    rules = spec_rules()
    slime = str(Path(args.slime).resolve())
    if not Path(slime).is_file():
        print(f"missing slime binary: {slime}", file=sys.stderr)
        return 2

    selected = []
    for row in table["rows"]:
        if args.kind and row["kind"] != args.kind:
            continue
        if args.row and not any(pat in row["id"] for pat in args.row):
            continue
        for b in BACKENDS:
            selected.append((row, b))

    if not selected:
        print("No conformance cells matched", file=sys.stderr)
        return 2
    results: dict[tuple[str, str], tuple[str, str, str]] = {}
    tmp_root = Path(tempfile.mkdtemp(prefix="slime-conformance-"))
    try:
        def job(item):
            row, backend = item
            work = tmp_root / re.sub(r"[^A-Za-z0-9_.-]", "_", f"{row['id']}.{backend}")
            work.mkdir(parents=True, exist_ok=True)
            try:
                status, stage, detail = observe(slime, row["cells"][backend]["program"], backend, work)
            except subprocess.TimeoutExpired:
                status, stage, detail = "refused:TRAP_TIMEOUT", "run", "timeout"
            return row, backend, status, stage, detail

        with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
            for row, backend, status, stage, detail in pool.map(job, selected):
                results[(row["id"], backend)] = (status, stage, detail)
    finally:
        shutil.rmtree(tmp_root, ignore_errors=True)

    mismatches = 0
    counts: dict[str, int] = {}
    gaps = {(gap["row"], gap["backend"]): gap for gap in table.get("gaps", [])}
    check_passed_failures: list[dict] = []
    for row, backend in selected:
        status, stage, detail = results[(row["id"], backend)]
        counts[status] = counts.get(status, 0) + 1
        declared = row["cells"][backend]["status"]
        key = (row["id"], backend)
        needs_gap = stage == "build" or (stage == "run" and (
            not status.startswith("refused:TRAP_") or status == "refused:TRAP_6"
        ))
        if args.report_gates and not args.update:
            passed = status == declared and (not needs_gap or key in gaps)
            verdict = "PASS" if passed else "FAIL"
            print(f"[{verdict}] H04 {row['id']} [{backend}] {status}")
        if not STATUS_RE.fullmatch(status):
            errors.append(f"{row['id']}.{backend}: {stage} failed without a diagnostic ({detail})")
            continue
        if args.update:
            row["cells"][backend]["status"] = status
        elif status != declared:
            mismatches += 1
            print(
                f"MISMATCH {row['id']} [{backend}]: declared {declared}, observed {status} (stage {stage})"
                + (f": {detail.splitlines()[0]}" if detail else "")
            )
        # Expected capability and explicit language traps are runtime outcomes.
        # Every post-check build error and unexpected execution refusal needs an owner.
        if needs_gap:
            if not args.update and key not in gaps:
                errors.append(f"{row['id']}.{backend}: missing gap for {stage} failure {status}")
            check_passed_failures.append({
                "row": row["id"], "backend": backend, "observed": status,
                "reason": f"check passed; {stage} failed",
            })

    if errors:
        for error in errors:
            print("INVALID:", error)
        return 1
    if args.update:
        # Record every cell that passes check and then fails to build or run.
        new_gaps = []
        for failure in check_passed_failures:
            key = (failure["row"], failure["backend"])
            prev = gaps.get(key, {})
            new_gaps.append({
                "row": failure["row"], "backend": failure["backend"],
                "observed": failure["observed"],
                "owner": prev.get("owner", "V01"),
                "reason": prev.get("reason", failure["reason"]),
            })
        # Preserve manual gaps (owners/reasons) only while the observed status still matches.
        for gap in table.get("gaps", []):
            key = (gap["row"], gap["backend"])
            if key in {(n["row"], n["backend"]) for n in new_gaps}:
                continue
            row = next((r for r in table["rows"] if r["id"] == gap["row"]), None)
            if not row or gap["backend"] not in row["cells"]:
                continue
            cell_status = row["cells"][gap["backend"]]["status"]
            if cell_status.startswith("refused:") and cell_status == gap.get("observed"):
                new_gaps.append(gap)
        table["gaps"] = new_gaps
        write_table(table)
        (HERE / "TABLE.md").write_text(render_docs(table, rules))
        (HERE / "SPEC_RULES.md").write_text(render_spec_docs(table, rules))
        print(f"updated table: {len(selected)} cells, {len(new_gaps)} gap(s)")
        for status in sorted(counts):
            print(f"  {status}: {counts[status]}")
        for failure in check_passed_failures:
            print(f"  GAP {failure['row']} [{failure['backend']}]: {failure['observed']}")
        return 0

    # Normal verification mode.
    print(f"Ran {len(selected)} cells across {len(BACKENDS)} backends.")
    for status in sorted(counts):
        print(f"  {status}: {counts[status]}")
    if mismatches:
        return 1
    print("Conformance table verified.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
