"""Inventory Core Slime coverage and bridge to H04's conformance table.

H04 owns conformance/ and keeps conformance/table.toml (schema
slime-conformance-table/1): one [[rows]] entry per language feature or
library operation with cells per backend.  H03 owns Core Slime under
formal/semantics/.  This audit:
  1. validates formal/semantics/features.json fixtures, tags and rules;
  2. parses conformance/table.toml (TOML, official schema) or a --table
     override;
  3. checks every reviewed source, reduction and backend expectation
     (metadata-only checks use the earlier h04_map.json index);
  4. never reports completion when the table is absent, malformed or has
     unmapped rows.
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path, PurePosixPath
import re
import sys
import tomllib

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))
BACKENDS = ["vm", "jit", "native", "wasm"]
STATUS = re.compile(r"works|refused:(?:E[A-Z0-9_]+|TRAP_[A-Z0-9_]+)")


def validate_features(path: str):
    with open(path, encoding="utf-8") as source:
        data = json.load(source)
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


def rel_label(path: str) -> str:
    try:
        rel = os.path.relpath(path, ROOT)
        if not rel.startswith(".."):
            return rel
    except ValueError:
        pass
    return "external-snapshot"


def valid_cell(cell) -> bool:
    if not isinstance(cell, dict) or set(cell) != {"program", "status"}:
        return False
    status, program = cell["status"], cell["program"]
    if not isinstance(status, str) or not STATUS.fullmatch(status):
        return False
    if not isinstance(program, str) or not program.startswith("conformance/cases/"):
        return False
    path = PurePosixPath(program)
    return ".." not in path.parts and path.suffix == ".slime"


def load_h04_table(path: str):
    """Parse H04's official conformance/table.toml schema."""
    info = {
        "present": True,
        "table": rel_label(path),
        "schema": None,
        "backends": [],
        "rows": 0,
        "feature_rows": 0,
        "library_rows": 0,
        "cells": 0,
        "parse_error": None,
        "malformed_rows": [],
    }
    if not os.path.exists(path):
        info["present"] = False
        info["parse_error"] = f"missing {rel_label(path)}"
        return None, info
    try:
        with open(path, "rb") as fh:
            doc = tomllib.load(fh)
    except (OSError, ValueError) as exc:
        info["parse_error"] = f"TOML parse failed: {exc}"
        return None, info
    info["schema"] = doc.get("schema")
    backends = doc.get("backends")
    info["backends"] = backends if isinstance(backends, list) else []
    if info["schema"] != "slime-conformance-table/1":
        info["parse_error"] = f"unexpected schema {info['schema']!r}"
    elif backends != BACKENDS:
        info["parse_error"] = f"expected backend columns {BACKENDS}"
    rows = doc.get("rows")
    if not isinstance(rows, list) or not rows:
        info["parse_error"] = "missing or empty [[rows]] list"
        return None, info
    info["rows"] = len(rows)
    seen = set()
    for row in rows:
        if not isinstance(row, dict) or not isinstance(row.get("id"), str):
            info["malformed_rows"].append("<no id>")
            continue
        rid = row["id"]
        kind = row.get("kind")
        cells = row.get("cells")
        if (
            not rid.strip() or rid in seen or kind not in ("feature", "library")
            or not isinstance(cells, dict) or set(cells) != set(BACKENDS)
            or not all(valid_cell(cell) for cell in cells.values())
        ):
            info["malformed_rows"].append(rid)
        seen.add(rid)
        if kind == "feature":
            info["feature_rows"] += 1
        elif kind == "library":
            info["library_rows"] += 1
        if isinstance(cells, dict):
            info["cells"] += len(cells)
    return rows, info


def h04_mapping(rows, info, map_path: str, core_rows: list[dict], source_root=None):
    core_ids = {r["id"] for r in core_rows}
    core_tags = {t for r in core_rows for t in r.get("generator_tags", [])}
    with open(map_path, encoding="utf-8") as source:
        mapping_doc = json.load(source)
    map_errors = []
    mapping = mapping_doc.get("mappings")
    if mapping_doc.get("schema") != "core-slime-h04-map-v1" or not isinstance(mapping, dict):
        map_errors.append("invalid Core Slime mapping schema")
        mapping = {}
    for key, targets in mapping.items():
        if not isinstance(targets, list) or not targets:
            map_errors.append(f"map {key}: expected a nonempty target list")
            continue
        for target in targets:
            if not isinstance(target, str) or (target not in core_ids and target not in core_tags):
                map_errors.append(f"map {key}: unknown core target {target}")
    if rows is None:
        info.update({
            "mapped_rows": 0,
            "unmapped_rows": 0,
            "unmapped_feature_rows": 0,
            "unmapped_library_rows": 0,
            "mapped_feature_rows": 0,
            "mapped_library_rows": 0,
            "unmapped_feature_sample": [],
            "unmapped_library_sample": [],
            "map_errors": map_errors,
            "stale_map_keys": [],
            "status": "invalid_table" if info["present"] else "waiting_for_H04_table",
            "complete": False,
        })
        return info
    mapped = 0
    unmapped_feature = []
    unmapped_library = []
    mapped_feature = 0
    mapped_library = 0
    seen_ids = set()
    checked_features = []
    checked_library = []
    if source_root is not None:
        from h04_features import check_row, sources as feature_sources
        from h04_library import check_library, sources as library_sources
    for row in rows:
        if not isinstance(row, dict) or not isinstance(row.get("id"), str):
            continue
        rid = row["id"]
        seen_ids.add(rid)
        covered = bool(mapping.get(rid))
        if source_root is not None:
            covered = False
            if rid not in info["malformed_rows"]:
                try:
                    if row.get("kind") == "feature":
                        check_row(row, source_root)
                        checked_features.append(rid)
                        covered = True
                    elif check_library(row, source_root):
                        checked_library.append(rid)
                        covered = True
                except (ValueError, OSError, SyntaxError) as exc:
                    map_errors.append(f"{rid}: {exc}")
        if covered:
            mapped += 1
            if row.get("kind") == "feature":
                mapped_feature += 1
            elif row.get("kind") == "library":
                mapped_library += 1
        else:
            if row.get("kind") == "feature":
                unmapped_feature.append(rid)
            else:
                unmapped_library.append(rid)
    reviewed = set(mapping)
    if source_root is not None:
        reviewed.update(feature_sources())
        reviewed.update(library_sources())
    stale_map_keys = sorted(reviewed - seen_ids)
    total = info["rows"]
    unmapped = len(unmapped_feature) + len(unmapped_library)
    malformed = len(info.get("malformed_rows", []))
    complete = (
        info["parse_error"] is None
        and malformed == 0
        and total > 0
        and unmapped == 0
        and not map_errors
        and not stale_map_keys
    )
    if info["parse_error"] is not None or malformed:
        status = "invalid_table"
    elif complete:
        status = "complete"
    else:
        status = "incomplete_unmapped_rows"
    info.update({
        "mapped_rows": mapped,
        "unmapped_rows": unmapped,
        "unmapped_feature_rows": len(unmapped_feature),
        "unmapped_library_rows": len(unmapped_library),
        "mapped_feature_rows": mapped_feature,
        "checked_feature_sources": checked_features,
        "checked_library_sources": checked_library,
        "mapped_library_rows": mapped_library,
        "unmapped_feature_sample": unmapped_feature[:12],
        "unmapped_library_sample": unmapped_library[:6],
        "map_errors": map_errors,
        "stale_map_keys": stale_map_keys,
        "status": status,
        "complete": complete,
    })
    return info


def main(argv=None):
    parser = argparse.ArgumentParser(description="Audit Core Slime feature coverage and H04 bridge")
    parser.add_argument("--features", default=os.path.join(HERE, "features.json"))
    parser.add_argument("--map", default=os.path.join(HERE, "h04_map.json"))
    parser.add_argument("--table", default=os.path.join(ROOT, "conformance", "table.toml"))
    parser.add_argument("--root", type=Path, help="H04 checkout containing the conformance cases")
    parser.add_argument("--json-out")
    parser.add_argument("--strict", action="store_true", help="exit nonzero unless H04 mapping is complete")
    args = parser.parse_args(argv)
    data, errors = validate_features(args.features)
    rows = data.get("rows", [])
    h04_rows, h04_info = load_h04_table(args.table)
    root = args.root
    if root is None and Path(args.table).resolve() == Path(ROOT, "conformance", "table.toml"):
        root = Path(ROOT)
    if args.strict and root is None:
        parser.error("--strict needs --root with a separate H04 table")
    h04 = h04_mapping(h04_rows, h04_info, args.map, rows, root)
    fixture_ok = not errors
    table_valid = (not h04["present"]) or (
        h04.get("parse_error") is None and not h04.get("malformed_rows")
    )
    complete = fixture_ok and h04["present"] and table_valid and bool(h04.get("complete"))
    blocking = []
    if errors:
        blocking.append("feature fixture validation errors")
    if not h04["present"]:
        blocking.append("conformance/table.toml is absent on this revision; H04 is not accepted yet")
    elif h04.get("parse_error"):
        blocking.append(f"H04 table invalid: {h04['parse_error']}")
    elif h04.get("malformed_rows"):
        blocking.append(f"H04 table contains {len(h04['malformed_rows'])} malformed rows")
    elif not h04.get("complete"):
        blocking.append(
            f"{h04['unmapped_rows']} H04 rows have no Core Slime mapping "
            f"({h04['unmapped_feature_rows']} features, {h04['unmapped_library_rows']} library rows)"
        )
    if h04.get("map_errors"):
        blocking.append("H04 mapping or source validation errors")
    if h04.get("stale_map_keys"):
        blocking.append(f"{len(h04['stale_map_keys'])} reviewed keys absent from H04 table")
    report = {
        "schema": "core-slime-h04-bridge-v2",
        "core_rows": len(rows),
        "core_rules": len(data.get("rules", [])),
        "fixture_errors": errors,
        "h04": h04,
        "fixtures_ok": fixture_ok,
        "complete": complete,
        "blocking": blocking,
        "status": "complete" if complete else ("waiting_for_H04" if not h04["present"] else "incomplete"),
    }
    if args.json_out:
        with open(args.json_out, "w", encoding="utf-8") as fh:
            json.dump(report, fh, indent=2)
    print(json.dumps(report))
    if args.strict:
        return 0 if complete else 1
    return 0 if fixture_ok and table_valid and not h04["map_errors"] else 1


if __name__ == "__main__":
    sys.exit(main())
