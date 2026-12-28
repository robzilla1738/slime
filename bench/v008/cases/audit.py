"""Audit complete native candidate campaigns without importing the replay evaluator."""
import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import random
import re

HERE = Path(__file__).resolve().parent
# Reconstruct source bytes independently. A list of distinct hashes alone
# cannot show whether all candidates came from the same source revision.
TEMPLATES = {
    "dispatch": ("dispatch/server/dispatch.slime", "capacity=capacity-1, version=", "version+1", "(version+1)"),
    "shop": ("slime_shop/server/main.slime", "UPDATE balance SET stock=?, reserved=?, ledger=", "?", "?3"),
    "w5": ("order_service/slime_native/src/main.slime", "INSERT INTO orders VALUES(?,", "?", "?2"),
}
# Expected observations from the independent client and SQLite fixture checks.
BOUNDARIES = {
    "dispatch": ("reserve", "points", "7", "version", 0, 1),
    "shop": ("A", "balance", "1", "ledger", 0, 4500),
    "w5": ("A", "orders", "7", "cents", None, 7),
}
OUTCOMES = {
    "valid": ("pass", "OK"),
    "invalid": ("fail", "E_DURABLE_MISMATCH"),
    "incomplete": ("inconclusive", "E_INCONCLUSIVE_MISSING_INPUT"),
}


def unique(pairs):
    obj = {}
    for key, value in pairs:
        if key in obj:
            raise ValueError(f"duplicate JSON field {key}")
        obj[key] = value
    return obj


def digest(value):
    if not isinstance(value, str) or not re.fullmatch("[a-f0-9]{64}", value):
        raise ValueError("invalid SHA-256")
    return value


def audit(report, tool):
    name = report["service"]
    rid, table, pk, column, before, expected = BOUNDARIES[name]
    contract = (HERE / (name + ".contract")).read_bytes()
    if sha256(contract).hexdigest() != report["contract_sha256"] or tool != report["tool_sha256"]:
        raise ValueError(f"{name} contract or compiler mismatch")
    path, prefix, value, token = TEMPLATES[name]
    source = (HERE.parents[2] / "apps" / path).read_text()
    if source.count(prefix + value) != 1 or sha256(source.encode()).hexdigest() != report.get("template_sha256"):
        raise ValueError(f"{name} unpinned or stale source template")
    digest(report["incident_sha256"])
    groups = report["groups"]
    rows = report["cases"]
    if type(groups) is not int or groups < 34 or len(rows) != groups * 3:
        raise ValueError(f"{name} incomplete campaign")
    if type(report["seed"]) is not int:
        raise ValueError("invalid campaign seed")
    deltas = random.Random(report["seed"]).sample(range(2, 32000), len(rows))
    for field in ("binary_sha256", "source_sha256"):
        if len({digest(row[field]) for row in rows}) != len(rows):
            raise ValueError(f"{name} reused {field}")
    indices = set()
    for row in rows:
        i = row["index"]
        if type(i) is not int or i not in range(len(rows)) or i in indices:
            raise ValueError(f"{name} missing or duplicate candidate index")
        indices.add(i)
        edited = source.replace(prefix + value, prefix + row["expression"].replace("X", token))
        if sha256(edited.encode()).hexdigest() != row["source_sha256"]:
            raise ValueError(f"{name} #{i} source digest mismatch")
        kind = ("valid", "invalid", "incomplete")[i % 3]
        if row["kind"] != kind or (row["verdict"], row["error_code"]) != OUTCOMES[kind]:
            raise ValueError(f"{name} #{i} unexpected verdict")
        wanted = None
        if kind == "invalid":
            wanted = dict(boundary="after_response", request_id=rid, table=table, pk=pk,
                          column=column, before=before, expected=expected, actual=expected + deltas[i])
        if json.dumps(row["first_wrong_effect"], sort_keys=True) != json.dumps(wanted, sort_keys=True):
            raise ValueError(f"{name} #{i} wrong first divergence")
    return Counter(row["verdict"] for row in rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("reports", nargs=3, type=Path)
    args = parser.parse_args()
    compiler = sha256(args.slime.read_bytes()).hexdigest()
    reports = [json.loads(p.read_text(), object_pairs_hook=unique) for p in args.reports]
    if {r["service"] for r in reports} != set(BOUNDARIES):
        raise ValueError("supply one report per service")
    if len({r["incident_sha256"] for r in reports}) != 3:
        raise ValueError("duplicate incident across services")
    print(json.dumps({r["service"]: audit(r, compiler) for r in reports}, sort_keys=True))


if __name__ == "__main__":
    main()
