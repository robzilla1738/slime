#!/usr/bin/env python3
"""Separate SHA-256-sealed per-platform receipts and fail-closed validator for Q04."""

from __future__ import annotations

import json
import stat
from pathlib import Path
from typing import Any

from inventory import canonical_sha256, scan_for_leaks

VALID_STATUSES = frozenset({
    "passed_on_hardware",
    "passed_in_emulator",
    "cross_compiled_only",
    "blocked_missing_toolchain",
    "not_run_on_host",
})

REQUIRED_RECEIPT_KEYS = (
    "schema",
    "platform_id",
    "tier",
    "triple",
    "os",
    "arch",
    "status",
    "selected_path",
    "fallback_semantics",
    "feature_constraints",
    "git_commit",
    "slime_sha256",
    "inventory_sha256",
    "evidence_commands",
    "observed_summary",
    "receipt_sha256",
)


def _unique_object(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for k, v in pairs:
        if k in out:
            raise ValueError(f"duplicate JSON key: {k!r}")
        out[k] = v
    return out


def seal_receipt(payload: dict[str, Any]) -> dict[str, Any]:
    body = {k: v for k, v in payload.items() if k != "receipt_sha256"}
    body["receipt_sha256"] = canonical_sha256(body)
    return body


def make_receipt(
    *,
    target: dict[str, Any],
    status: str,
    selected_path: str,
    fallback_semantics: str,
    feature_constraints: list[str],
    git_commit: str,
    slime_sha256: str,
    inventory_sha256: str,
    evidence_commands: list[str],
    observed_summary: str,
    emulator: str | None = None,
) -> dict[str, Any]:
    if status not in VALID_STATUSES:
        raise ValueError(f"invalid status: {status!r}")
    payload: dict[str, Any] = {
        "schema": "slime.q04.receipt.v1",
        "platform_id": target["id"],
        "tier": target["tier"],
        "triple": target["triple"],
        "os": target["os"],
        "arch": target["arch"],
        "status": status,
        "selected_path": selected_path,
        "fallback_semantics": fallback_semantics,
        "feature_constraints": list(feature_constraints),
        "git_commit": git_commit,
        "slime_sha256": slime_sha256,
        "inventory_sha256": inventory_sha256,
        "evidence_commands": list(evidence_commands),
        "observed_summary": observed_summary,
    }
    if emulator is not None:
        payload["emulator"] = emulator
    return seal_receipt(payload)


def validate_receipt(
    receipt: dict[str, Any],
    *,
    expected_platform_id: str | None = None,
    allowed_hardware_ids: frozenset[str] | None = None,
) -> None:
    for key in REQUIRED_RECEIPT_KEYS:
        if key not in receipt:
            raise ValueError(f"missing receipt field: {key}")
    if receipt["schema"] != "slime.q04.receipt.v1":
        raise ValueError(f"unexpected receipt schema: {receipt['schema']!r}")
    pid = receipt["platform_id"]
    if expected_platform_id is not None and pid != expected_platform_id:
        raise ValueError(f"platform_id mismatch: got {pid!r}, expected {expected_platform_id!r}")
    status = receipt["status"]
    if status not in VALID_STATUSES:
        raise ValueError(f"{pid}: invalid status {status!r}")
    body = {k: v for k, v in receipt.items() if k != "receipt_sha256"}
    want_sha = canonical_sha256(body)
    if receipt["receipt_sha256"] != want_sha:
        raise ValueError(f"{pid}: receipt_sha256 mismatch (got {receipt['receipt_sha256']}, want {want_sha})")
    leaks = scan_for_leaks(receipt)
    if leaks:
        raise ValueError(f"{pid}: personal path leak detected: {leaks}")
    if not isinstance(receipt["evidence_commands"], list):
        raise ValueError(f"{pid}: evidence_commands must be a list")
    if not isinstance(receipt["observed_summary"], str) or not receipt["observed_summary"].strip():
        raise ValueError(f"{pid}: observed_summary must be non-empty")
    if status == "passed_on_hardware":
        if not receipt["evidence_commands"]:
            raise ValueError(f"{pid}: passed_on_hardware requires non-empty evidence_commands")
        if allowed_hardware_ids is not None and pid not in allowed_hardware_ids:
            raise ValueError(f"{pid}: passed_on_hardware claimed for non-host platform (allowed={sorted(allowed_hardware_ids)})")
    if status == "passed_in_emulator":
        emu = receipt.get("emulator")
        if not isinstance(emu, str) or not emu.strip():
            raise ValueError(f"{pid}: passed_in_emulator requires non-empty emulator field")
        if not receipt["evidence_commands"]:
            raise ValueError(f"{pid}: passed_in_emulator requires non-empty evidence_commands")


def _read_regular_json(path: Path, label: str) -> dict[str, Any]:
    try:
        st = path.lstat()
    except OSError as exc:
        raise ValueError(f"missing {label}: {path}") from exc
    if stat.S_ISLNK(st.st_mode) or not stat.S_ISREG(st.st_mode):
        raise ValueError(f"{label} must be a regular non-symlink file: {path}")
    return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=_unique_object)


def verify_receipt_bundle(
    bundle_dir: Path,
    *,
    expected_target_ids: list[str],
    allowed_hardware_ids: frozenset[str],
) -> dict[str, int]:
    receipts_dir = bundle_dir / "receipts"
    try:
        dir_st = receipts_dir.lstat()
    except OSError as exc:
        raise ValueError(f"missing receipts directory: {receipts_dir}") from exc
    if stat.S_ISLNK(dir_st.st_mode) or not stat.S_ISDIR(dir_st.st_mode):
        raise ValueError(f"receipts directory must be a non-symlink directory: {receipts_dir}")

    entries = sorted(receipts_dir.iterdir(), key=lambda p: p.name)
    for entry in entries:
        st = entry.lstat()
        if stat.S_ISLNK(st.st_mode) or not stat.S_ISREG(st.st_mode):
            raise ValueError(f"receipt entry must be a regular non-symlink file: {entry.name}")
    actual_files = [p.name for p in entries]
    expected_files = sorted(f"{tid}.json" for tid in expected_target_ids)
    if actual_files != expected_files:
        missing = sorted(set(expected_files) - set(actual_files))
        extra = sorted(set(actual_files) - set(expected_files))
        raise ValueError(f"receipt file bijection failed: missing={missing} extra={extra}")

    summary = _read_regular_json(bundle_dir / "summary.json", "summary.json")
    summary_leaks = scan_for_leaks(summary)
    if summary_leaks:
        raise ValueError(f"summary.json leaks personal paths: {summary_leaks}")
    inv = _read_regular_json(bundle_dir / "inventory.json", "inventory.json")
    inv_leaks = scan_for_leaks(inv)
    if inv_leaks:
        raise ValueError(f"inventory.json leaks personal paths: {inv_leaks}")

    inv_sha = canonical_sha256(inv)
    if summary.get("inventory_sha256") != inv_sha:
        raise ValueError(f"summary.json inventory_sha256 mismatch (got {summary.get('inventory_sha256')}, want {inv_sha})")
    summary_receipts = summary.get("receipt_sha256")
    if not isinstance(summary_receipts, dict) or sorted(summary_receipts.keys()) != sorted(expected_target_ids):
        raise ValueError("summary.json receipt_sha256 keys do not match expected target IDs")

    counts: dict[str, int] = {}
    for tid in expected_target_ids:
        rec = _read_regular_json(receipts_dir / f"{tid}.json", f"receipt {tid}.json")
        validate_receipt(rec, expected_platform_id=tid, allowed_hardware_ids=allowed_hardware_ids)
        if rec["inventory_sha256"] != inv_sha:
            raise ValueError(f"{tid}: receipt inventory_sha256 mismatch (got {rec['inventory_sha256']}, want {inv_sha})")
        if summary_receipts[tid] != rec["receipt_sha256"]:
            raise ValueError(f"summary.json SHA mismatch for {tid}")
        counts[rec["status"]] = counts.get(rec["status"], 0) + 1
    return counts
