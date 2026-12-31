"""Strict fail-closed validation protocol for Z06 Moonshot column report."""

from __future__ import annotations

import json
import math
import re
from pathlib import Path
from typing import Any

SCHEMA_VERSION = "slime.moonshot.report.v1"
VALID_STATUSES = frozenset({"met", "partial", "not_met", "blocked_external"})
HEX40_RE = re.compile(r"\A[0-9a-f]{40}\Z")
HEX64_RE = re.compile(r"\A[0-9a-f]{64}\Z")
SECRET_OR_PII_RE = re.compile(
    r"((?i:/Users/|/home/[a-zA-Z0-9._-]+/|C:\\Users\\|C:/Users/)"
    r"|ghp_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9]{20,}|AKIA[0-9A-Z]{16}"
    r"|[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,})"
)


class ProtocolError(ValueError):
    """Raised whenever a moonshot report or manifest fails closed."""


def _reject_constant(token: str) -> Any:
    raise ProtocolError(f"non-finite JSON constant rejected: {token}")


def _reject_duplicates(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    obj: dict[str, Any] = {}
    for k, v in pairs:
        if k in obj:
            raise ProtocolError(f"duplicate JSON key rejected: {k!r}")
        obj[k] = v
    return obj


def loads_strict_json(raw: str) -> Any:
    try:
        return json.loads(
            raw,
            parse_constant=_reject_constant,
            object_pairs_hook=_reject_duplicates,
        )
    except ProtocolError:
        raise
    except Exception as exc:
        raise ProtocolError(f"invalid JSON: {exc}") from exc


def is_strict_int(val: Any) -> bool:
    return isinstance(val, int) and not isinstance(val, bool)


def is_finite_number(val: Any) -> bool:
    return isinstance(val, (int, float)) and not isinstance(val, bool) and math.isfinite(val)


def scan_no_pii_or_secrets(obj: Any, where: str = "root") -> None:
    if isinstance(obj, str):
        m = SECRET_OR_PII_RE.search(obj)
        if m:
            raise ProtocolError(f"privacy/secret leak rejected at {where}: {m.group(0)[:24]!r}")
    elif isinstance(obj, dict):
        for k, v in obj.items():
            scan_no_pii_or_secrets(k, f"{where}.key")
            scan_no_pii_or_secrets(v, f"{where}.{k}")
    elif isinstance(obj, list):
        for idx, item in enumerate(obj):
            scan_no_pii_or_secrets(item, f"{where}[{idx}]")


def check_safe_rel_path(path_str: str, where: str) -> None:
    if not isinstance(path_str, str) or not path_str.strip():
        raise ProtocolError(f"empty path at {where}")
    if "\\" in path_str or path_str.startswith("/") or path_str.startswith("~"):
        raise ProtocolError(f"unsafe absolute/home path at {where}: {path_str!r}")
    parts = Path(path_str).parts
    if not parts or any(p in ("..", ".") for p in parts):
        raise ProtocolError(f"unsafe traversal path at {where}: {path_str!r}")


def _validate_attempt(att: Any, where: str) -> str:
    if not isinstance(att, dict):
        raise ProtocolError(f"{where} must be object")
    for req in ("order_id", "agent", "prediction", "code_change_commit", "measured_result", "evidence_path"):
        if req not in att or not isinstance(att[req], str) or not att[req].strip():
            raise ProtocolError(f"{where}.{req} missing or empty")
    if not HEX40_RE.match(att["code_change_commit"]):
        raise ProtocolError(f"{where}.code_change_commit must be 40-hex SHA")
    check_safe_rel_path(att["evidence_path"], f"{where}.evidence_path")
    return att["agent"].strip()


def validate_report(report: Any, plan_gates: list[dict[str, Any]]) -> dict[str, int]:
    """Validates every structural, verbatim-plan, anti-gaming, and rollup invariant."""
    if not isinstance(report, dict):
        raise ProtocolError("report root must be an object")
    scan_no_pii_or_secrets(report)

    if report.get("schema") != SCHEMA_VERSION:
        raise ProtocolError(f"unexpected schema: {report.get('schema')!r}")
    for key in ("generated_at_base_commit", "ledger_commit", "host", "compiler_version", "python_version"):
        if not isinstance(report.get(key), str) or not report[key].strip():
            raise ProtocolError(f"missing/empty top-level field {key}")
    if not HEX40_RE.match(report["generated_at_base_commit"]):
        raise ProtocolError("generated_at_base_commit must be 40-hex SHA")
    if not HEX40_RE.match(report["ledger_commit"]):
        raise ProtocolError("ledger_commit must be 40-hex SHA")

    if report.get("owner_decision_approved") is not False:
        raise ProtocolError("owner_decision_approved must remain false until the project owner decides")

    rows = report.get("rows")
    if not isinstance(rows, list):
        raise ProtocolError("rows must be a list")

    expected_by_id = {g["id"]: g for g in plan_gates}
    if len(expected_by_id) != 45 or len(plan_gates) != 45:
        raise ProtocolError(f"expected 45 plan gates, got {len(plan_gates)}")

    seen_ids: set[str] = set()
    counts = {
        "total_rows": 0,
        "met": 0,
        "partial": 0,
        "not_met": 0,
        "blocked_external": 0,
        "owner_decision_required": 0,
        "rows_with_three_distinct_linked_agents": 0,
        "rows_dedicated_three_attempts_complete": 0,
    }

    for i, row in enumerate(rows):
        where = f"rows[{i}]"
        if not isinstance(row, dict):
            raise ProtocolError(f"{where} must be object")
        gid = row.get("id")
        if not isinstance(gid, str) or gid not in expected_by_id:
            raise ProtocolError(f"{where}.id unknown gate: {gid!r}")
        if gid in seen_ids:
            raise ProtocolError(f"duplicate gate row: {gid}")
        seen_ids.add(gid)

        pg = expected_by_id[gid]
        for verbatim in ("metric", "required", "moonshot"):
            if row.get(verbatim) != pg.get(verbatim):
                raise ProtocolError(
                    f"{gid}.{verbatim} drifted from plan.json (never move/relabel/drop)"
                )

        status = row.get("status")
        if status not in VALID_STATUSES:
            raise ProtocolError(f"{gid}.status invalid: {status!r}")

        for req_str in ("best_result", "host", "explained_limit", "owner_decision_needed"):
            if not isinstance(row.get(req_str), str) or not row[req_str].strip():
                raise ProtocolError(f"{gid}.{req_str} missing or empty")

        mc = row.get("measured_commit")
        if not isinstance(mc, str) or not HEX40_RE.match(mc):
            raise ProtocolError(f"{gid}.measured_commit must be 40-hex SHA")

        ev_paths = row.get("evidence_paths")
        if not isinstance(ev_paths, list) or not ev_paths:
            raise ProtocolError(f"{gid}.evidence_paths must be non-empty list")
        for j, ep in enumerate(ev_paths):
            check_safe_rel_path(ep, f"{gid}.evidence_paths[{j}]")

        blockers = row.get("owner_blockers")
        if not isinstance(blockers, list) or not all(isinstance(b, str) and b.strip() for b in blockers):
            raise ProtocolError(f"{gid}.owner_blockers must be list of non-empty strings")

        ext_req = row.get("external_decision_required")
        ind_ver = row.get("independent_verified")
        if not isinstance(ext_req, bool) or not isinstance(ind_ver, bool):
            raise ProtocolError(f"{gid}.external_decision_required/independent_verified must be bool")

        # Fail-closed guard against spoofing "met".
        if status == "met":
            if not ind_ver or ext_req or blockers:
                raise ProtocolError(
                    f"{gid} cannot be marked 'met' while unverified or holding external/owner blockers"
                )
        else:
            if not ext_req or not blockers:
                raise ProtocolError(
                    f"{gid} with status={status!r} must mark external_decision_required=true and list owner_blockers"
                )

        attempts = row.get("attempts")
        if not isinstance(attempts, list):
            raise ProtocolError(f"{gid}.attempts must be list")
        distinct_agents: set[str] = set()
        for j, att in enumerate(attempts):
            agent = _validate_attempt(att, f"{gid}.attempts[{j}]")
            distinct_agents.add(agent)

        rep_distinct = row.get("distinct_attempt_agents")
        if not is_strict_int(rep_distinct) or rep_distinct != len(distinct_agents):
            raise ProtocolError(
                f"{gid}.distinct_attempt_agents={rep_distinct!r} != actual {len(distinct_agents)}"
            )

        ded_complete = row.get("dedicated_three_attempts_complete")
        if not isinstance(ded_complete, bool):
            raise ProtocolError(f"{gid}.dedicated_three_attempts_complete must be bool")
        if ded_complete and len(distinct_agents) < 3:
            raise ProtocolError(
                f"{gid}.dedicated_three_attempts_complete=true requires >=3 distinct agents"
            )

        missing_cnt = row.get("missing_attempts_count")
        if not is_strict_int(missing_cnt) or missing_cnt < 0:
            raise ProtocolError(f"{gid}.missing_attempts_count must be non-negative int")
        if status != "met" and not ded_complete and missing_cnt == 0:
            raise ProtocolError(
                f"{gid} with dedicated_three_attempts_complete=false must record missing_attempts_count > 0"
            )

        linked_orders = row.get("linked_orders")
        if not isinstance(linked_orders, list) or not all(isinstance(o, str) and o.strip() for o in linked_orders):
            raise ProtocolError(f"{gid}.linked_orders must be list of order IDs")
        if len(set(linked_orders)) != len(linked_orders):
            raise ProtocolError(f"{gid}.linked_orders contains duplicate order IDs")
        for key_cnt in ("accepted_order_count", "provisional_order_count"):
            if not is_strict_int(row.get(key_cnt)) or row[key_cnt] < 0:
                raise ProtocolError(f"{gid}.{key_cnt} must be non-negative int")
        if row["accepted_order_count"] + row["provisional_order_count"] > len(linked_orders):
            raise ProtocolError(f"{gid} accepted+provisional exceeds linked_orders length")

        counts["total_rows"] += 1
        counts[status] += 1
        if ext_req:
            counts["owner_decision_required"] += 1
        if len(distinct_agents) >= 3:
            counts["rows_with_three_distinct_linked_agents"] += 1
        if ded_complete:
            counts["rows_dedicated_three_attempts_complete"] += 1

    if seen_ids != set(expected_by_id.keys()):
        missing = sorted(set(expected_by_id.keys()) - seen_ids)
        raise ProtocolError(f"missing plan gate rows: {missing}")

    overall = report.get("overall_moonshot_column_passed")
    if not isinstance(overall, bool):
        raise ProtocolError("overall_moonshot_column_passed must be bool")
    if overall and counts["met"] != counts["total_rows"]:
        raise ProtocolError("overall_moonshot_column_passed cannot be true while any row is not 'met'")
    if overall and counts["owner_decision_required"] > 0:
        raise ProtocolError("overall_moonshot_column_passed cannot be true with open owner decisions")

    summary = report.get("summary")
    if not isinstance(summary, dict):
        raise ProtocolError("summary must be object")
    for k, expected_v in counts.items():
        got_v = summary.get(k)
        if not is_strict_int(got_v) or got_v != expected_v:
            raise ProtocolError(f"summary.{k}={got_v!r} != recomputed {expected_v}")

    return counts
