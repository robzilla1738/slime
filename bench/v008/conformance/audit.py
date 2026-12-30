"""Recompute the generated corpus and its expected values without invoking Slime."""

import argparse
import hashlib
import json
import re
import struct
from pathlib import Path


class Draw:
    """Mirror the published seed progression with explicit unsigned masking."""

    def __init__(self, seed):
        self.state = seed

    def next(self):
        self.state ^= (self.state << 13) & 0xFFFFFFFF
        self.state ^= self.state >> 17
        self.state ^= (self.state << 5) & 0xFFFFFFFF
        return self.state

    def expression(self, x):
        result = x
        expression = "x"
        for _ in range(self.next() % 4 + 2):
            op = ("wrapping_add", "wrapping_sub", "wrapping_mul", "saturating_add")[
                self.next() % 4
            ]
            value = signed(self.next())
            expression += f".{op}({value}i32)"
            if op == "saturating_add":
                result = min(2**31 - 1, max(-(2**31), result + value))
            elif op == "wrapping_mul":
                result = signed(result * value)
            elif op == "wrapping_sub":
                result = signed(result - value)
            else:
                result = signed(result + value)
        return expression, result


def signed(n):
    return (n + 2**31) % 2**32 - 2**31


def require(value, message):
    if not value:
        raise ValueError(message)


def edge_values():
    """Use Python's IEEE packing, UTF-8 encoding and a weighted field sum."""
    for x in (1, 2, 3):
        rounded = struct.unpack(">f", struct.pack(">f", 2**24 + x))[0]
        yield "round32", x, int.from_bytes(struct.pack(">f", rounded - 2**24), "big")
    for x in (1, 2, 3):
        delta = float(2**53 + x) - 2**53
        yield "round64", x, int.from_bytes(struct.pack(">d", delta)[:4], "big")
    for x in (0x7FC00007, -1, 0, 0x7F800000, 1, 0x3F800000):
        bits = x if x != -1 else 0x80000000
        exponent, fraction = (bits >> 23) & 255, bits & 0x7FFFFF
        if exponent == 255:
            tag = 1 if fraction else 4
        elif bits & 0x7FFFFFFF == 0:
            tag = 2 if bits >> 31 else 3
        else:
            tag = 5 if bits == 1 else 6
        yield "classify", x, tag
    for x, text in enumerate(("é中", "é😀中")):
        data = text.encode("utf-8")
        yield "text", x, sum(b * 3**i for i, b in enumerate(reversed(data)))
    for x in (7, -5):
        yield "record", x, 31 * x + 98
    yield "checked", 0, len("é中".encode())
    yield "divide", 2, 12 // 2
    yield "lookup", 1, [7, 11][1]
    yield "child", 1, 2


def audit_edges(directory, remember):
    data = load((directory / "edges.json").read_bytes())
    source = (directory / "edges.slime").read_bytes().decode()
    require(
        source == Path(__file__).with_name("edges.slime").read_bytes().decode(),
        "edge source",
    )
    remember(source, data["key"])
    changes = [
        ("assert x >= 0", "assert x", "E0301", 66, 12),
        ("let mut b = a", "let b = a", "E0405", 59, 5),
        ("b.second.a", "b.second.absent", "E0306", 59, 26),
        (
            "    value.as_str()",
            "    let consume = value\n    value.as_str()",
            "E0407",
            68,
            5,
        ),
        (
            "    let bytes = title",
            "    title.clear()\n    let bytes = title",
            "E0405",
            38,
            5,
        ),
        ("    x + 1\n}", "    Clock.now_ns().to_i32()\n}", "E0315", 82, 5),
    ]
    require(len(data["rejected"]) == len(changes), "edge refusals")
    for i, (before, after, code, line, col) in enumerate(changes):
        row = data["rejected"][i]
        require(row["name"] == f"mutation_{i}.slime", "mutation filename")
        variant = (directory / row["name"]).read_bytes().decode()
        require(variant == source.replace(before, after), "mutation source")
        remember(variant, row["key"])
        (diagnostic,) = row["diagnostics"]
        span = diagnostic["primary_span"]
        require(
            diagnostic["severity"] == "error"
            and diagnostic["code"] == code
            and equal(span["start_line"], line)
            and equal(span["start_col"], col),
            f"mutation {i} diagnostic",
        )
    observations = data["observations"]
    backends = {"vm", "jit", "native", "wasm"}
    values = list(edge_values())
    calls = [f'  printf("%d\\n", {fn}({x}));' for fn, x, _ in values]
    check = native_source("edges", calls)
    require(
        (directory / "edges/check.c").read_bytes() == check.encode(),
        "edge native driver",
    )
    traps = [
        ("checked", -1, "AssertFailed", 6, 66, 5),
        ("divide", 0, "DivideByZero", 2, 71, 32),
        ("lookup", 2, "OutOfBounds", 3, 74, 30),
        ("child", 0, "Panic", 5, 81, 5),
    ]
    require(len(observations) == len(values) + len(traps), "edge coverage")
    for row, (fn, x, value) in zip(observations, values):
        expected = dict.fromkeys(backends, value)
        require(equal(row, {"fn": fn, "x": x, "actual": expected}), f"{fn}({x})")
    for row, (fn, x, kind, number, line, col) in zip(observations[len(values) :], traps):
        actual = row["actual"]
        require(row["fn"] == fn and equal(row["x"], x) and set(actual) == backends, fn)
        require(all(isinstance(v, str) for v in actual.values()), "trap message")
        require(actual["wasm"] == "unreachable", f"{fn} wasm trap")
        for backend in ("vm", "jit", "native"):
            prefix = "vm trap " if backend == "vm" else "trap "
            require(f"{prefix}{kind} ({number})" in actual[backend], fn)
            require(f"edges.slime:{line}:{col}" in actual[backend], f"{fn} trap location")
            if kind == "Panic" and backend != "native":
                require("AssertFailed (6)" in actual[backend], "child trap cause")


def load(data):
    def unique_fields(pairs):
        fields = dict(pairs)
        require(len(fields) == len(pairs), "ambiguous JSON field")
        return fields

    return json.loads(data, object_pairs_hook=unique_fields)


def equal(actual, expected):
    """Python considers False, 0 and 0.0 equal. The evidence format distinguishes them."""
    if type(actual) is not type(expected):
        return False
    if isinstance(expected, dict):
        return actual.keys() == expected.keys() and all(
            equal(actual[k], v) for k, v in expected.items()
        )
    if isinstance(expected, list):
        return len(actual) == len(expected) and all(
            equal(a, e) for a, e in zip(actual, expected)
        )
    return actual == expected


PRELUDE = """
@copy
struct Pair { x: i32, y: i32 }
view struct Names { left: str, right: str }
fn apply<T>(f: fn(T) -> T, x: T) -> T { f(x) }
fn rotate(x: i32) -> i32 { x.wrapping_mul(-3i32).wrapping_add(11i32) }
fn owned<T>(take x: T) -> T { x }
fn change(mut values: [i32], y: i32) -> i32 {
    values[0] = values[0].wrapping_add(y)
    values[0] ^ values[1]
}
"""
CURATED = [
    ("x.wrapping_add(1i32).to_i64()", -(2**31)),
    ("x.saturating_add(1i32).to_i64()", 2**31 - 1),
    ('let s = String.from("")\n    s.as_str().len().to_i64()', 0),
    ("(0u32.wrapping_sub(1u32)).to_i64()", 2**32 - 1),
]
BODIES = {
    "numeric_edges": "VALUE.to_i64()",
    "higher_order_generics": """let f = rotate
    apply(f,apply(f,VALUE)).to_i64()""",
    "aliases": """let a = Pair { x: x, y: VALUE }
    let mut b = a
    b.y = b.y.wrapping_add(x)
    (a.y ^ b.y).to_i64()""",
    "slices": """let mut values = [x, VALUE]
    let delta = values[1]
    change(mut values,delta).to_i64()""",
    "field_loans": """let mut a = String.from("old")
    let b = String.from("second")
    let mut p = Names { left: a.as_str(), right: b.as_str() }
    p.left = "fixed"
    a.clear()
    p.left.len().to_i64() + p.right.len().to_i64() + VALUE.to_i64()""",
    "owned_returns": """let a = if (VALUE & 1i32) == 0i32 { String.from("slime") } else { String.from("ok") }
    let b = owned(take a)
    b.as_str().len().to_i64() + VALUE.to_i64()""",
}
INVALID = [
    ("E0301", 2, "let bad: bool = VALUE\n    0i64"),
    ("E0405", 3, "let n = VALUE\n    n = x\n    n.to_i64()"),
    ("E0306", 3, "let n = VALUE\n    n.absent"),
    (
        "E0409",
        5,
        """let mut s = String.from("text")
    let v = s.as_str()
    s.clear()
    v.len().to_i64() + VALUE.to_i64()""",
    ),
]


def generated(draws, x, index):
    expression, y = draws.expression(x)
    values = {
        "numeric_edges": y,
        "higher_order_generics": signed(9 * y - 22),
        "aliases": signed(y ^ (x + y)),
        "slices": signed((x + y) ^ y),
        "field_loans": len("fixedsecond") + y,
        "owned_returns": len("slime" if y % 2 == 0 else "ok") + y,
    }
    category = tuple(BODIES)[index % len(BODIES)]
    body = BODIES[category].replace("VALUE", expression)
    return {"category": category, "body": body, "expected": values[category]}


def batch_source(rows):
    functions = [
        f"pub fn case_{i}(x: i32) -> i64 {{\n    {row['body']}\n}}"
        for i, row in enumerate(rows)
    ]
    guards = [
        f"    if case_{i}(x) != {row['expected']}i64 {{ return {i + 1}i64 }}"
        for i, row in enumerate(rows)
    ]
    return PRELUDE + "\n".join(
        [*functions, "pub fn verify(x: i32) -> i64 {", *guards, "    0i64", "}", ""]
    )


def native_source(label, lines):
    return "\n".join(
        [
            f'#include "{label}.h"',
            "#include <stdio.h>",
            "int main(void) {",
            *lines,
            "  return 0;",
            "}",
            "",
        ]
    )


def driver(label, x, count):
    lines = [f"  int32_t x = {x};"]
    lines.extend(f'  printf("%lld\\n", (long long)case_{i}(x));' for i in range(count))
    return native_source(label, lines)


def audit_batch(directory, label, x, rows, remember):
    stem = directory / label
    data = load(stem.with_suffix(".json").read_bytes())
    require(equal(data["input"], x), f"{label} input")
    require(len(data["rows"]) == len(rows), f"{label} length")
    for i, (row, expected) in enumerate(zip(data["rows"], rows)):
        key = row["key"]
        require(equal(row, dict(expected, key=key)), f"{label} case {i}")
        remember(expected["body"], key)
    values = [row["expected"] for row in rows]
    observed = {"vm": 0, "jit": 0, "native": values, "wasm": values}
    require(equal(data.get("observed"), observed), f"{label} backend observations")
    require(
        stem.with_suffix(".slime").read_bytes() == batch_source(rows).encode(),
        f"{label} source or guards",
    )
    require(
        (stem / "check.c").read_bytes() == driver(label, x, len(rows)).encode(),
        f"{label} native driver",
    )


def rejection(row, source, code, line, remember):
    require(row["source"] == source, "rejection source")
    require(row["code"] == code and equal(row["line"], line), "rejection expectation")
    errors = row.get("errors")
    require(
        isinstance(errors, list)
        and all(
            isinstance(e, dict)
            and set(e) == {"code", "line"}
            and isinstance(e["code"], str)
            and e["code"]
            and type(e["line"]) is int
            and 1 <= e["line"] <= len(source.splitlines())
            for e in errors
        ),
        "rejection errors",
    )
    require({"code": code, "line": line} in errors, "missing observed diagnostic")
    remember(source, row["key"])


def campaign(smoke, million):
    if million is not None:
        require(
            not smoke and type(million) is int and 1 <= million < 2**32, "million seed"
        )
    positive = 24 if smoke else (1_000_000 if million else 100_000)
    negative = 8 if smoke else 10_000
    return {
        "positive": positive,
        "negative": negative,
        "curatedChecks": 6,
        "uniqueSources": positive + negative + 6 + 7,
        "backendExecutions": 4 * (positive + 4 + 24),
        "edges": {
            "sources": 7,
            "values": 20,
            "traps": 4,
            "refusals": 6,
            "backendExecutions": 96,
        },
        "smoke": smoke,
        "verdict": "smoke" if smoke else "pass",
        "seed": million or 0x20260008,
        "categories": {
            name: len(range(i, positive, len(BODIES))) for i, name in enumerate(BODIES)
        },
        "diagnostics": {"E0407": 2, **{code: negative // 4 for code, _, _ in INVALID}},
        "duplicates": 0,
    }


def audit(directory, smoke, million=None):
    report = load((directory / "report.json").read_bytes())
    expected = campaign(smoke, million)
    expected["compiler"] = hashlib.sha256(
        (directory / "slime").read_bytes()
    ).hexdigest()
    for key, value in expected.items():
        require(equal(report.get(key), value), "report mismatch " + key)
    draws = Draw(expected["seed"])
    keys = set()
    corpus = hashlib.sha256()

    def remember(source, key):
        digest = hashlib.sha256(source.encode()).digest()
        require(
            digest.hex() == key and digest not in keys,
            f"modified or duplicate source {key}",
        )
        if keys:
            corpus.update(b"\n")
        corpus.update(key.encode())
        keys.add(digest)

    curated = [{"body": body, "expected": value} for body, value in CURATED]
    audit_batch(directory, "curated", 2**31 - 1, curated, remember)
    negatives = [
        load(line)
        for line in (directory / "rejections.jsonl").read_bytes().splitlines()
    ]
    require(len(negatives) == expected["negative"] + 2, "missing rejection records")
    examples = Path(__file__).resolve().parents[3] / "contracts/examples"
    for i, (file, line) in enumerate(
        [("neg_db_double_commit", 5), ("neg_fs_use_after_close", 4)]
    ):
        source = (examples / f"{file}.slime").read_bytes().decode()
        rejection(negatives[i], source, "E0407", line, remember)

    audit_edges(directory, remember)
    positive = expected["positive"]
    for offset in range(0, positive, 128):
        x = signed(draws.next())
        rows = [
            generated(draws, x, i) for i in range(offset, min(offset + 128, positive))
        ]
        audit_batch(directory, f"group_{offset}", x, rows, remember)

    # Processes finish out of order. Recover original seed order independently.
    rejected = {r["source"]: r for r in negatives[2:]}
    for i in range(expected["negative"]):
        expression, _ = draws.expression(0)
        code, line, template = INVALID[i % len(INVALID)]
        body = template.replace("VALUE", expression)
        source = f"fn rejected(x: i32) -> i64 {{\n    {body}\n}}\n"
        require(source in rejected, f"missing negative case {i}")
        rejection(rejected.pop(source), source, code, line, remember)
    require(len(keys) == expected["uniqueSources"], "unique source count")
    require(corpus.hexdigest() == report["corpusDigest"], "corpus identity")
    return len(keys)


def seed(value):
    if not re.fullmatch("[1-9][0-9]{0,9}", value) or int(value) >= 2**32:
        raise argparse.ArgumentTypeError(
            "SEED must be a decimal integer from 1 to 4294967295"
        )
    return int(value)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--smoke", action="store_true")
    mode.add_argument("--million", type=seed, metavar="SEED")
    args = parser.parse_args()
    print(
        audit(args.directory, args.smoke, args.million), "unique source records checked"
    )
