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
    data = json.loads((directory / "edges.json").read_text())
    source = (directory / "edges.slime").read_text()
    require(source == Path(__file__).with_name("edges.slime").read_text(), "edge source")
    remember({"source": source, "key": data["key"]}, "source")
    changes = [
        ("assert x >= 0", "assert x", "E0301", 66, 12),
        ("let mut b = a", "let b = a", "E0405", 59, 5),
        ("b.second.a", "b.second.absent", "E0306", 59, 26),
        ("    value.as_str()", "    let consume = value\n    value.as_str()", "E0407", 68, 5),
        ("    let bytes = title", "    title.clear()\n    let bytes = title", "E0405", 38, 5),
        ("    x + 1\n}", "    Clock.now_ns().to_i32()\n}", "E0315", 82, 5),
    ]
    require(len(data["rejected"]) == len(changes), "edge refusals")
    for i, (before, after, code, line, col) in enumerate(changes):
        row = data["rejected"][i]
        require(row["name"] == f"mutation_{i}.slime", "mutation filename")
        variant = (directory / row["name"]).read_text()
        require(variant == source.replace(before, after), "mutation source")
        remember({"source": variant, "key": row["key"]}, "source")
        diagnostic, = row["diagnostics"]
        span = diagnostic["primary_span"]
        require(
            diagnostic["severity"] == "error" and diagnostic["code"] == code
            and (span["start_line"], span["start_col"]) == (line, col),
            f"mutation {i} diagnostic",
        )
    observations = data["observations"]
    backends = {"vm", "jit", "native", "wasm"}
    values = list(edge_values())
    traps = [("checked", -1, "AssertFailed", 6), ("divide", 0, "DivideByZero", 2),
             ("lookup", 2, "OutOfBounds", 3), ("child", 0, "Panic", 5)]
    require(len(observations) == len(values) + len(traps), "edge coverage")
    for row, (fn, x, value) in zip(observations, values):
        expected = dict.fromkeys(backends, value)
        require(row == {"fn": fn, "x": x, "actual": expected}, f"{fn}({x})")
    for row, (fn, x, kind, number) in zip(observations[len(values):], traps):
        actual = row["actual"]
        require((row["fn"], row["x"]) == (fn, x) and set(actual) == backends, fn)
        require(actual["wasm"] == "unreachable", f"{fn} wasm trap")
        require(f"native trap code {number} (Some({kind}))" in actual["native"], fn)
        for backend in ("vm", "jit"):
            require(f"trap {kind} ({number})" in actual[backend], fn)
            if kind == "Panic":
                require("AssertFailed (6)" in actual[backend], "child trap cause")


def audit(directory, smoke):
    report = json.loads((directory / "report.json").read_text())
    positive, negative = (24, 8) if smoke else (100000, 10000)
    expected = {
        "positive": positive,
        "negative": negative,
        "curatedChecks": 6,
        "uniqueSources": positive + negative + 6 + 7,
        "backendExecutions": 4 * (positive + 4 + 24),
        "edges": {"sources": 7, "values": 20, "traps": 4, "refusals": 6, "backendExecutions": 96},
        "smoke": smoke,
        "verdict": "smoke" if smoke else "pass",
        "compiler": hashlib.sha256((directory / "slime").read_bytes()).hexdigest(),
        "seed": 0x20260008,
    }
    for key, value in expected.items():
        require(report[key] == value, "report mismatch " + key)
    draws = Draw(expected["seed"])
    keys = {}

    def remember(row, field):
        key = hashlib.sha256(row[field].encode()).hexdigest()
        require(
            key == row["key"] and key not in keys, "modified or duplicate source " + key
        )
        keys[key] = None

    curated = json.loads((directory / "curated.json").read_text())
    require(
        [r["expected"] for r in curated["rows"]]
        == [-2147483648, 2147483647, 0, 4294967295],
        "curated answers",
    )
    for row in curated["rows"]:
        remember(row, "body")
    negatives = [
        json.loads(line)
        for line in (directory / "rejections.jsonl").read_text().splitlines()
    ]
    require(len(negatives) == negative + 2, "missing rejection records")
    for row, line in zip(negatives[:2], [5, 4]):
        require((row["code"], row["line"]) == ("E0407", line), "curated diagnostic")
        remember(row, "source")

    audit_edges(directory, remember)

    for offset in range(0, positive, 128):
        stem = directory / f"group_{offset}"
        source = stem.with_suffix(".slime").read_text()
        data = json.loads(stem.with_suffix(".json").read_text())
        x = signed(draws.next())
        require(
            data["input"] == x and len(data["rows"]) == min(128, positive - offset),
            f"batch {offset}",
        )
        for i, row in enumerate(data["rows"]):
            remember(row, "body")
            expression, y = draws.expression(x)
            values = {
                "numeric_edges": y,
                "higher_order_generics": signed(9 * y - 22),
                "aliases": signed(y ^ (x + y)),
                "slices": signed((x + y) ^ y),
                "field_loans": len("fixedsecond") + y,
                "owned_returns": len("slime" if y % 2 == 0 else "ok") + y,
            }
            category = list(values)[(i + offset) % 6]
            value = values[category]
            fn = f"pub fn case_{i}(x: i32) -> i64 {{\n    {row['body']}\n}}"
            guard = f"if case_{i}(x) != {value}i64 {{ return {i + 1}i64 }}"
            require(
                row["category"] == category
                and row["expected"] == value
                and expression in row["body"]
                and fn in source
                and guard in source,
                f"wrong case {i + offset}",
            )

    # Processes finish out of order. Recover original seed order independently.
    expressions = {
        re.search(r"x(?:\.\w+\(-?\d+i32\))+", r["source"])[0]: r for r in negatives[2:]
    }
    for i in range(negative):
        expression, _ = draws.expression(0)
        row = expressions.pop(expression)
        code, line = [("E0301", 2), ("E0405", 3), ("E0306", 3), ("E0409", 5)][i % 4]
        require(row["code"] == code and row["line"] == line, f"negative case {i}")
        remember(row, "source")
    require(
        hashlib.sha256("\n".join(keys).encode()).hexdigest() == report["corpusDigest"],
        "corpus identity",
    )
    return len(keys)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--smoke", action="store_true")
    args = parser.parse_args()
    print(audit(args.directory, args.smoke), "unique source records checked")
