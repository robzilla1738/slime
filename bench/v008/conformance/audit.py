"""Recompute the generated corpus and its expected values without invoking Slime."""

import argparse
import hashlib
import json
import re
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


def audit(directory, smoke):
    report = json.loads((directory / "report.json").read_text())
    positive, negative = (24, 8) if smoke else (100000, 10000)
    expected = {
        "positive": positive,
        "negative": negative,
        "curatedChecks": 6,
        "uniqueSources": positive + negative + 6,
        "backendExecutions": 4 * (positive + 4),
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
