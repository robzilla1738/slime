"""Strict per-peer adoption gate validator and manifest verifier for Y12.

Enforces:
- Duplicate JSON key rejection across all nested objects.
- Anonymization and host-path leak rejection (no emails, no /Users/<id>, /home/<id>, C:\\Users\\<id>).
- Separate per-peer gates (blood and rust evaluated independently; never pooled).
- Anti-aggregation: any correctness failure, missing capability, unsupported claim,
  or parity mismatch blocks the peer gate even if aggregate medians look better.
- Loss ownership: every losing metric must name an owner and a repro/regression case_id.
- External-team honesty: zero completed external teams forbids claiming independent
  switch verification or overall adoption-gate pass.
- Bijective manifest verification with lstat symlink and traversal rejection.
"""
from __future__ import annotations

import hashlib
import json
import math
import os
from pathlib import Path
import re
from typing import Any

REQUIRED_PEERS = ("blood", "rust")
TEAM_ID_RE = re.compile(r"^team-[a-z0-9][a-z0-9-]{1,40}$")
HOST_PATH_RE = re.compile(
    r"(/Users/[A-Za-z0-9._-]+|/home/[A-Za-z0-9._-]+|[A-Za-z]:\\Users\\[A-Za-z0-9._-]+)",
    re.IGNORECASE,
)
EMAIL_RE = re.compile(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b")
SHA256_RE = re.compile(r"^[0-9a-f]{64}$")


class ProtocolError(ValueError):
    def __init__(self, code: str, message: str) -> None:
        super().__init__(f"{code}: {message}")
        self.code = code
        self.message = message


def _no_dup_pairs(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for k, v in pairs:
        if k in out:
            raise ProtocolError("E_DUPLICATE_KEY", f"duplicate JSON key {k!r}")
        out[k] = v
    return out


def _reject_json_constant(token: str) -> Any:
    raise ProtocolError("E_INVALID_JSON", f"non-standard JSON constant {token!r} rejected")


def loads_strict_json(text: str) -> Any:
    try:
        return json.loads(text, object_pairs_hook=_no_dup_pairs, parse_constant=_reject_json_constant)
    except ProtocolError:
        raise
    except Exception as exc:
        raise ProtocolError("E_INVALID_JSON", str(exc)) from exc


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def scan_no_pii_or_host_paths(value: Any, loc: str = "$") -> None:
    if isinstance(value, str):
        if HOST_PATH_RE.search(value):
            raise ProtocolError("E_HOST_PATH_LEAK", f"host path found at {loc}")
        if EMAIL_RE.search(value) or "mailto:" in value.lower():
            raise ProtocolError("E_PII_LEAK", f"email/PII found at {loc}")
    elif isinstance(value, list):
        for i, item in enumerate(value):
            scan_no_pii_or_host_paths(item, f"{loc}[{i}]")
    elif isinstance(value, dict):
        for k, v in value.items():
            scan_no_pii_or_host_paths(k, f"{loc}.<key:{k}>")
            scan_no_pii_or_host_paths(v, f"{loc}.{k}")


def _require_nonempty_str(obj: dict[str, Any], key: str, loc: str) -> str:
    v = obj.get(key)
    if not isinstance(v, str) or not v.strip():
        raise ProtocolError("E_MISSING_FIELD", f"{loc}.{key} must be a non-empty string")
    return v


def _require_nonneg_int(obj: dict[str, Any], key: str, loc: str) -> int:
    v = obj.get(key)
    if isinstance(v, bool) or not isinstance(v, int) or v < 0:
        raise ProtocolError("E_INVALID_INT", f"{loc}.{key} must be a non-negative integer")
    return v


def _require_pos_finite(obj: dict[str, Any], key: str, loc: str) -> float:
    v = obj.get(key)
    if isinstance(v, bool) or not isinstance(v, (int, float)) or not math.isfinite(float(v)) or float(v) <= 0.0:
        raise ProtocolError("E_INVALID_FLOAT", f"{loc}.{key} must be a finite positive number")
    return float(v)


def validate_team_submission(record: dict[str, Any], idx: int = 0) -> dict[str, Any]:
    loc = f"submission[{idx}]"
    if not isinstance(record, dict):
        raise ProtocolError("E_INVALID_SUBMISSION", f"{loc} must be an object")
    scan_no_pii_or_host_paths(record, loc)
    team_id = _require_nonempty_str(record, "team_id", loc)
    if not TEAM_ID_RE.match(team_id):
        raise ProtocolError("E_BAD_TEAM_ID", f"{loc}.team_id must match {TEAM_ID_RE.pattern}")
    peer = record.get("peer")
    if peer not in REQUIRED_PEERS:
        raise ProtocolError("E_POOLED_OR_UNKNOWN_PEER", f"{loc}.peer must be one of {REQUIRED_PEERS}, got {peer!r}")
    _require_nonempty_str(record, "project_id", loc)
    _require_nonempty_str(record, "acceptance_set_sha256", loc)
    if not SHA256_RE.match(record["acceptance_set_sha256"]):
        raise ProtocolError("E_BAD_SHA256", f"{loc}.acceptance_set_sha256 must be 64 lowercase hex chars")
    for bkey in ("parity_exact", "upgrade_survived", "rollback_verified", "capabilities_matched"):
        if not isinstance(record.get(bkey), bool):
            raise ProtocolError("E_INVALID_BOOL", f"{loc}.{bkey} must be a boolean")
    correctness_failures = _require_nonneg_int(record, "correctness_failures", loc)
    for lkey in ("missing_capabilities", "unsupported_claims", "reasons_to_stay"):
        val = record.get(lkey)
        if not isinstance(val, list) or not all(isinstance(x, str) and x.strip() for x in val):
            raise ProtocolError("E_INVALID_LIST", f"{loc}.{lkey} must be a list of non-empty strings")
    if not record["reasons_to_stay"]:
        raise ProtocolError("E_EMPTY_STAY_REASONS", f"{loc}.reasons_to_stay must preserve at least one reason to stay with {peer}")
    losses = record.get("losses")
    if not isinstance(losses, list):
        raise ProtocolError("E_INVALID_LIST", f"{loc}.losses must be a list")
    for li, loss in enumerate(losses):
        validate_loss_entry(loss, expected_peer=peer, loc=f"{loc}.losses[{li}]")
    runtime_ratio = _require_pos_finite(record, "runtime_ratio_slime_over_peer", loc)
    workflow_ratio = _require_pos_finite(record, "workflow_ratio_slime_over_peer", loc)
    shipped_bytes_ratio = _require_pos_finite(record, "shipped_bytes_ratio_slime_over_peer", loc)
    return {
        "team_id": team_id,
        "peer": peer,
        "runtime_ratio": runtime_ratio,
        "workflow_ratio": workflow_ratio,
        "shipped_bytes_ratio": shipped_bytes_ratio,
        "correctness_failures": correctness_failures,
        "missing_capabilities": record["missing_capabilities"],
        "unsupported_claims": record["unsupported_claims"],
        "parity_exact": record["parity_exact"],
        "upgrade_survived": record["upgrade_survived"],
        "rollback_verified": record["rollback_verified"],
        "capabilities_matched": record["capabilities_matched"],
    }


def validate_loss_entry(loss: Any, *, expected_peer: str | None, loc: str) -> None:
    if not isinstance(loss, dict):
        raise ProtocolError("E_INVALID_LOSS", f"{loc} must be an object")
    for key in ("metric", "peer", "owner", "case_id", "detail"):
        _require_nonempty_str(loss, key, loc)
    if loss["peer"] not in REQUIRED_PEERS:
        raise ProtocolError("E_POOLED_OR_UNKNOWN_PEER", f"{loc}.peer must be in {REQUIRED_PEERS}")
    if expected_peer is not None and loss["peer"] != expected_peer:
        raise ProtocolError("E_LOSS_PEER_MISMATCH", f"{loc}.peer={loss['peer']!r} != {expected_peer!r}")
    _require_pos_finite(loss, "measured_ratio", loc)


def evaluate_peer_gate(
    peer: str,
    submissions: list[dict[str, Any]],
    *,
    external_teams_completed: int,
    upgrade_teams_completed: int,
) -> dict[str, Any]:
    if peer not in REQUIRED_PEERS:
        raise ProtocolError("E_POOLED_OR_UNKNOWN_PEER", f"peer must be in {REQUIRED_PEERS}, got {peer!r}")
    if (
        isinstance(external_teams_completed, bool)
        or not isinstance(external_teams_completed, int)
        or external_teams_completed < 0
        or isinstance(upgrade_teams_completed, bool)
        or not isinstance(upgrade_teams_completed, int)
        or upgrade_teams_completed < 0
    ):
        raise ProtocolError("E_INVALID_INT", "external team counts must be non-negative integers")
    peer_subs = [validate_team_submission(s, i) for i, s in enumerate(submissions) if isinstance(s, dict) and s.get("peer") == peer]
    blockers: list[str] = []
    if external_teams_completed == 0 or not peer_subs:
        blockers.append("missing_independent_external_team")
    if upgrade_teams_completed == 0:
        blockers.append("missing_external_upgrade_team")
    for s in peer_subs:
        if s["correctness_failures"] > 0:
            blockers.append(f"{s['team_id']}:correctness_failure({s['correctness_failures']})")
        if not s["parity_exact"]:
            blockers.append(f"{s['team_id']}:parity_mismatch")
        if not s["capabilities_matched"]:
            blockers.append(f"{s['team_id']}:capability_mismatch")
        if s["missing_capabilities"]:
            blockers.append(f"{s['team_id']}:missing_capabilities({len(s['missing_capabilities'])})")
        if s["unsupported_claims"]:
            blockers.append(f"{s['team_id']}:unsupported_claims({len(s['unsupported_claims'])})")
        if not s["upgrade_survived"]:
            blockers.append(f"{s['team_id']}:upgrade_not_survived")
        if not s["rollback_verified"]:
            blockers.append(f"{s['team_id']}:rollback_not_verified")
    # Per A25: >=20% improvement means ratio <= 0.80 against this peer separately.
    runtime_ok = bool(peer_subs) and all(s["runtime_ratio"] <= 0.80 for s in peer_subs)
    workflow_ok = bool(peer_subs) and all(s["workflow_ratio"] <= 0.80 for s in peer_subs)
    if peer_subs and not runtime_ok:
        blockers.append("runtime_gain_below_20pct_threshold")
    if peer_subs and not workflow_ok:
        blockers.append("workflow_gain_below_20pct_threshold")
    return {
        "peer": peer,
        "submissions_checked": len(peer_subs),
        "external_teams_completed": external_teams_completed,
        "upgrade_teams_completed": upgrade_teams_completed,
        "runtime_20pct_met": runtime_ok,
        "workflow_20pct_met": workflow_ok,
        "gate_passed": len(blockers) == 0,
        "blockers": blockers,
    }


def evaluate_report(report: dict[str, Any]) -> dict[str, Any]:
    if not isinstance(report, dict):
        raise ProtocolError("E_INVALID_REPORT", "report must be an object")
    scan_no_pii_or_host_paths(report)
    if report.get("schema") != "slime.y12.adoption-report.v1":
        raise ProtocolError("E_BAD_SCHEMA", f"unexpected schema {report.get('schema')!r}")
    peer_gates = report.get("per_peer_gates")
    if not isinstance(peer_gates, dict) or tuple(sorted(peer_gates.keys())) != tuple(sorted(REQUIRED_PEERS)):
        raise ProtocolError("E_POOLED_OR_MISSING_PEER_GATE", "per_peer_gates must contain exactly 'blood' and 'rust'")
    losses = report.get("losses")
    if not isinstance(losses, list) or not losses:
        raise ProtocolError("E_EMPTY_LOSSES", "losses must record real known losses honestly")
    for i, loss in enumerate(losses):
        validate_loss_entry(loss, expected_peer=None, loc=f"losses[{i}]")
    stay = report.get("reasons_to_stay")
    if not isinstance(stay, dict) or tuple(sorted(stay.keys())) != tuple(sorted(REQUIRED_PEERS)):
        raise ProtocolError("E_MISSING_STAY_REASONS", "reasons_to_stay must cover exactly 'blood' and 'rust'")
    for p in REQUIRED_PEERS:
        if not isinstance(stay[p], list) or not stay[p] or not all(isinstance(x, str) and x.strip() for x in stay[p]):
            raise ProtocolError("E_EMPTY_STAY_REASONS", f"reasons_to_stay[{p!r}] must be non-empty")

    ext_switch = _require_nonneg_int(report, "external_switch_teams_completed", "$")
    ext_upgrade = _require_nonneg_int(report, "external_upgrade_teams_completed", "$")
    if ext_switch == 0 and report.get("independent_switch_verified") is True:
        raise ProtocolError("E_FAKE_EXTERNAL_CLAIM", "cannot claim independent_switch_verified=true with 0 external teams")
    if (ext_switch == 0 or ext_upgrade == 0) and report.get("adoption_gate_passed") is True:
        raise ProtocolError("E_FAKE_EXTERNAL_CLAIM", "cannot claim adoption_gate_passed=true with missing external teams")
    for p in REQUIRED_PEERS:
        pg = peer_gates[p]
        if not isinstance(pg, dict):
            raise ProtocolError("E_INVALID_PEER_GATE", f"per_peer_gates.{p} must be an object")
        if (ext_switch == 0 or ext_upgrade == 0) and pg.get("gate_passed") is True:
            raise ProtocolError("E_FAKE_EXTERNAL_CLAIM", f"cannot pass {p} gate with missing external switch/upgrade teams")
    return {
        "blood_passed": bool(peer_gates["blood"].get("gate_passed")),
        "rust_passed": bool(peer_gates["rust"].get("gate_passed")),
        "adoption_gate_passed": bool(report.get("adoption_gate_passed")),
        "loss_count": len(losses),
    }


def list_regular_files(base: Path, *, exclude: set[str] | None = None) -> list[str]:
    exclude = exclude or set()
    found: list[str] = []

    def walk(cur: Path) -> None:
        for entry in sorted(cur.iterdir(), key=lambda p: p.name):
            rel = entry.relative_to(base).as_posix()
            if rel in exclude:
                continue
            st = os.lstat(entry)
            if os.path.islink(entry):
                raise ProtocolError("E_SYMLINK_REJECTED", f"symlink rejected: {rel}")
            if os.path.isdir(entry):
                if entry.name == "__pycache__":
                    continue
                walk(entry)
            elif os.path.isfile(entry):
                found.append(rel)
            else:
                raise ProtocolError("E_NON_REGULAR_FILE", f"non-regular file rejected: {rel}")

    walk(base)
    return sorted(found)


def verify_manifest(base: Path, manifest_name: str = "manifest.json") -> dict[str, Any]:
    mpath = base / manifest_name
    if os.path.islink(mpath):
        raise ProtocolError("E_SYMLINK_REJECTED", f"{manifest_name} must be a regular non-symlink file")
    if not mpath.is_file():
        raise ProtocolError("E_MISSING_FILE", f"{manifest_name} not found")
    manifest = loads_strict_json(mpath.read_text(encoding="utf-8"))
    if not isinstance(manifest, dict) or manifest.get("schema") != "slime.y12.manifest.v1":
        raise ProtocolError("E_BAD_SCHEMA", "invalid manifest schema")
    files = manifest.get("files")
    if not isinstance(files, dict):
        raise ProtocolError("E_INVALID_MANIFEST", "manifest.files must be an object")
    expected = sorted(files.keys())
    for rel in expected:
        if (
            not isinstance(rel, str)
            or rel.startswith("/")
            or "\\" in rel
            or ".." in rel.split("/")
            or rel == manifest_name
        ):
            raise ProtocolError("E_INVALID_PATH", f"unsafe manifest path: {rel!r}")
    actual = list_regular_files(base, exclude={manifest_name})
    if actual != expected:
        raise ProtocolError("E_MANIFEST_FILE_SET", f"manifest file set mismatch: actual={actual} expected={expected}")
    for rel, exp_sha in files.items():
        if not isinstance(exp_sha, str) or not SHA256_RE.match(exp_sha):
            raise ProtocolError("E_BAD_SHA256", f"invalid sha256 for {rel}")
        target = base / rel
        if os.path.islink(target) or not target.is_file():
            raise ProtocolError("E_SYMLINK_REJECTED", f"symlink or non-regular file: {rel}")
        got_sha = sha256_file(target)
        if got_sha != exp_sha:
            raise ProtocolError("E_MANIFEST_SHA256", f"sha256 mismatch for {rel}")
    return {"files_verified": len(expected)}
