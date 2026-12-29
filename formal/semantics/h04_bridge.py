"""Inventory Core Slime coverage and bridge to H04's feature table when present.

H04 owns conformance/ and keeps one row per language feature and library
operation.  H03 owns Core Slime under formal/semantics/.  This audit:
  1. validates formal/semantics/features.json fixtures, tags and rules;
  2. checks every fixture referenced actually exists;
  3. if an H04 row table exists under conformance/ (JSON with a rows list),
     requires each H04 row to name a Core Slime row or one of its generator
     tags, and reports unmapped rows.
"""

from __future__ import annotations

import argparse
import glob
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))


def validate_features(path: str):
    data = json.load(open(path, encoding="utf-8"))
    rows = data.get("rows", [])
    rules = {r["id"] for r in data.get("rules", [])}
    errors = []
    ids = set()
    for row in rows:
        rid = row.get("id")
        if not rid or rid in ids:
            errors.append(f"missing or duplicate row id: {rid}")
        ids.add(rid)
        for r in row.get("rules", []):
            if r not in rules:
                errors.append(f"{rid}: unknown rule {r}")
        for fixture in row.get("fixtures", []):
            if "/" in fixture:
                path_fix = os.path.join(HERE, "tests", fixture + ".core")
            else:
                path_fix = os.path.join(HERE, "tests", "hand", fixture + ".core")
            if not os.path.exists(path_fix):
                errors.append(f"{rid}: missing fixture {fixture}")
        if not row.get("generator_tags"):
            errors.append(f"{rid}: no generator tags")
        if not row.get("backends"):
            errors.append(f"{rid}: no backend cells")
    return data, errors


def find_h04_tables() -> list[str]:
    conformance = os.path.join(ROOT, "conformance")
    if not os.path.isdir(conformance):
        return []
    found = []
    for pattern in ("**/*.json", "**/*.toml"):
        for path in glob.glob(os.path.join(conformance, pattern), recursive=True):
            found.append(path)
    return sorted(found)


def h04_row_mapping(tables: list[str], rows: list[dict]):
    """Best-effort adapter for JSON tables; report clearly if absent."""
    if not tables:
        return {"present": False, "rows": 0, "mapped": 0, "unmapped": [], "note": "conformance/ absent at this revision"}
    known_ids = {r["id"] for r in rows}
    known_tags = {t for r in rows for t in r.get("generator_tags", [])}
    total = 0
    mapped = 0
    unmapped = []
    for path in tables:
        if not path.endswith(".json"):
            continue
        try:
            obj = json.load(open(path, encoding="utf-8"))
        except Exception:
            continue
        raw_rows = obj.get("rows") if isinstance(obj, dict) else obj if isinstance(obj, list) else None
        if not isinstance(raw_rows, list):
            continue
        for item in raw_rows:
            if not isinstance(item, dict):
                continue
            if not any(k in item for k in ("feature", "name", "id")):
                continue
            total += 1
            refs = set()
            for key in ("core_row", "core", "core_ids", "tags", "core_tags"):
                val = item.get(key)
                if isinstance(val, str):
                    refs.add(val)
                elif isinstance(val, list):
                    refs.update(str(v) for v in val)
            if refs & (known_ids | known_tags):
                mapped += 1
            else:
                unmapped.append({"table": os.path.relpath(path, ROOT), "row": item.get("id") or item.get("name")})
    return {"present": True, "rows": total, "mapped": mapped, "unmapped": unmapped}


def main(argv=None):
    parser = argparse.ArgumentParser(description="Audit Core Slime feature coverage and H04 bridge")
    parser.add_argument("--features", default=os.path.join(HERE, "features.json"))
    parser.add_argument("--json-out")
    args = parser.parse_args(argv)
    data, errors = validate_features(args.features)
    rows = data.get("rows", [])
    h04 = h04_row_mapping(find_h04_tables(), rows)
    ok = not errors and (not h04["present"] or not h04["unmapped"])
    report = {
        "schema": data.get("schema"),
        "core_rows": len(rows),
        "core_rules": len(data.get("rules", [])),
        "fixture_errors": errors,
        "h04": h04,
        "ok": ok,
    }
    if args.json_out:
        with open(args.json_out, "w", encoding="utf-8") as fh:
            json.dump(report, fh, indent=2)
    print(json.dumps(report))
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
