#!/usr/bin/env python3
"""Reconcile Slime's pinned inherited obligations against a candidate and ledger.

Keeps catalog.py's 2,015 pinned obligations unchanged (verified by exact digest),
adds a separate 95-item supplemental boundary inventory from 0.0.10/R19/issue #6,
detects source/control blob drift at the candidate commit, binds every owning
order to its live ledger record without granting blanket passes, and validates
per-item receipts with strict anti-waiver and host-prerequisite checks.
"""
import argparse
import collections
from datetime import datetime
import json
from pathlib import Path
import re
import subprocess
import sys

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import catalog  # noqa: E402

BASE_CATALOG_COUNT = 2015
BASE_CATALOG_SHA256 = "a9bf08f3acc8d54f7eca91e543fb3940fd54503f59a3e494b8534eab895f6bde"
EXPECTED_ISSUE_COUNT = 6
EXPECTED_ISSUE_CLAIMS = 73
EXPECTED_SUPPLEMENTAL_COUNT = 95

Q07_GATES = (
    "A01", "A03", "A07", "A10", "A17", "A18",
    "A19", "A20", "A21", "A22", "A23", "A25", "A26",
)
PACKAGING_IDS = ("ticket/09", "order/B05", "order/P08", "order/Q09")
R19_CANDIDATE_NOTES = (
    "docs/v0.1.0/evidence/orders/R19/candidate-6-failures.md",
    "docs/v0.1.0/evidence/orders/R19/candidate-7-failures.md",
    "docs/v0.1.0/evidence/orders/R19/candidate-10-windows.md",
    "docs/v0.1.0/evidence/orders/R19/candidate-15-hosts.md",
)

EXTERNAL_INITIAL = frozenset({"needs-hardware", "needs-people", "needs-money"})
VALID_RECEIPT_STATUSES = frozenset({
    "passed", "failed", "declined", "inconclusive", "verified-unsupported",
})
SUPPORTED_PRIMARY_HOSTS = frozenset({
    "linux-x86_64", "linux-x86_64-gnu",
    "macos-arm64", "macos-x86_64",
    "windows-x86_64", "windows-x86_64-msvc",
})
HOST_EQUIV = {
    "linux-x86_64": frozenset({"linux-x86_64", "linux-x86_64-gnu"}),
    "linux-x86_64-gnu": frozenset({"linux-x86_64", "linux-x86_64-gnu"}),
    "windows-x86_64": frozenset({"windows-x86_64", "windows-x86_64-msvc"}),
    "windows-x86_64-msvc": frozenset({"windows-x86_64", "windows-x86_64-msvc"}),
}
DEVICE_ONLY_MARKERS = ("ios-", "android-", "thumbv", "riscv32-none-elf", "xtensa-")
MOCK_HOST_TOKENS = ("mock", "fake", "stub")
NON_PHYSICAL_TOKENS = ("simulator", "emulator", "cpu-only", "headless", "software")
GPU_CAPABILITY_TOKENS = ("gpu", "metal", "vulkan", "d3d12", "webgpu", "webgl")
SHA40_RE = re.compile(r"^[0-9a-f]{40}$")
SHA64_RE = re.compile(r"^[0-9a-f]{64}$")
ISO_UTC_RE = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$")


class TraceabilityError(ValueError):
    """Structured error carrying a machine-readable code for tests and CI."""

    def __init__(self, code, message):
        self.code = code
        super().__init__(f"{code}: {message}")


def _fail(code, message):
    raise TraceabilityError(code, message)


def _check_iso_utc(value):
    if not isinstance(value, str) or not ISO_UTC_RE.match(value):
        return False
    try:
        datetime.strptime(value, "%Y-%m-%dT%H:%M:%SZ")
        return True
    except ValueError:
        return False


def _is_zero_int(value):
    return type(value) is int and value == 0


def canonical_report_sha256(report):
    """Hash report contents independent of transient live GitHub fetch metadata."""
    normalized = dict(report)
    audit = report.get("issues_audit")
    if isinstance(audit, dict):
        normalized["issues_audit"] = {
            k: v for k, v in audit.items() if k not in ("live_checked", "live")
        }
    return catalog.digest(catalog.encode(normalized))


def resolve_commit(ref):
    out = catalog.git("rev-parse", "--verify", f"{ref}^{{commit}}").decode().strip()
    if not SHA40_RE.match(out):
        _fail("ERR_INVALID_COMMIT", f"resolved {ref!r} to non-40-hex commit {out!r}")
    return out


def load_ledger(ledger_ref=None, ledger_file=None):
    if ledger_file:
        path = Path(ledger_file)
        data = json.loads(path.read_text(encoding="utf-8"))
        return str(path), catalog.digest(path.read_bytes()), data
    ref = ledger_ref or "origin/v0.1.0/ledger"
    commit = resolve_commit(ref)
    raw = catalog.git("show", f"{commit}:ledger.json")
    return ref, commit, json.loads(raw.decode("utf-8"))


def verify_catalog_baseline(rows):
    digest = catalog.digest(catalog.encode(rows))
    if len(rows) != BASE_CATALOG_COUNT:
        _fail("ERR_CATALOG_DRIFT", f"expected {BASE_CATALOG_COUNT} base obligations, got {len(rows)}")
    if digest != BASE_CATALOG_SHA256:
        _fail("ERR_CATALOG_DRIFT", f"expected catalog digest {BASE_CATALOG_SHA256}, got {digest}")
    for i in range(1, 29):
        if f"ticket/{i:02}" not in rows:
            _fail("ERR_CATALOG_DRIFT", f"missing ticket/{i:02}")
    if "distribution/public" not in rows:
        _fail("ERR_CATALOG_DRIFT", "missing distribution/public")
    if rows["distribution/public"]["initial"] != "unauthorized":
        _fail("ERR_CATALOG_DRIFT", "distribution/public must stay unauthorized")
    for gate in Q07_GATES:
        if f"gate/{gate}" not in rows:
            _fail("ERR_CATALOG_DRIFT", f"missing Q07 gate/{gate}")
    return digest


def verify_issues_snapshot(plan, path=catalog.ISSUES, check_live=False):
    issues = json.loads(Path(path).read_text(encoding="utf-8"))
    if len(issues) != EXPECTED_ISSUE_COUNT:
        _fail("ERR_ISSUES_DRIFT", f"expected {EXPECTED_ISSUE_COUNT} issues, got {len(issues)}")
    orders = {o["id"] for o in plan["orders"]}
    gates = {g["id"] for g in plan["gates"]}
    seen_numbers = set()
    seen_claims = set()
    live_results = []
    for item in issues:
        num = item.get("number")
        if not isinstance(num, int) or num in seen_numbers:
            _fail("ERR_ISSUES_DRIFT", f"invalid or duplicate issue number {num!r}")
        seen_numbers.add(num)
        if not isinstance(item.get("body_sha256"), str) or not SHA64_RE.match(item["body_sha256"]):
            _fail("ERR_ISSUES_DRIFT", f"issue #{num} missing 64-hex body_sha256")
        if not _check_iso_utc(item.get("updated_at")):
            _fail("ERR_ISSUES_DRIFT", f"issue #{num} invalid updated_at {item.get('updated_at')!r}")
        if not item.get("claims"):
            _fail("ERR_ISSUES_DRIFT", f"issue #{num} has no routed claims")
        for claim in item["claims"]:
            if " | " not in claim:
                _fail("ERR_ISSUES_DRIFT", f"issue #{num} malformed claim {claim!r}")
            routing, _ = claim.split(" | ", 1)
            case, owners_raw = routing.split(" ", 1)
            key = f"issue/{num}/{case}"
            if key in seen_claims:
                _fail("ERR_ISSUES_DRIFT", f"duplicate issue claim {key}")
            seen_claims.add(key)
            for owner in owners_raw.split(","):
                if owner not in orders and owner not in gates:
                    _fail("ERR_ISSUES_DRIFT", f"{key} references unknown owner {owner!r}")
        if check_live:
            raw = subprocess.check_output([
                "gh", "api", f"repos/robzilla1738/slime/issues/{num}",
                "--jq", "{state, updated_at, body}",
            ])
            live = json.loads(raw.decode("utf-8"))
            live_hash = catalog.digest((live["body"] or "").encode("utf-8"))
            matched = (
                live_hash == item["body_sha256"]
                and live["updated_at"] == item["updated_at"]
                and live["state"] == item["state"]
            )
            live_results.append({
                "number": num,
                "matched": matched,
                "state": live["state"],
                "updated_at": live["updated_at"],
                "body_sha256": live_hash,
            })
            if not matched:
                _fail("ERR_ISSUES_DRIFT", f"live GitHub issue #{num} drifted from snapshot")
    if len(seen_claims) != EXPECTED_ISSUE_CLAIMS:
        _fail("ERR_ISSUES_DRIFT", f"expected {EXPECTED_ISSUE_CLAIMS} issue claims, got {len(seen_claims)}")
    return {"issues": len(issues), "claims": len(seen_claims), "live_checked": check_live, "live": live_results}


def supplemental(base_tree):
    """Extra 0.0.10/R19/issue #6 items audited outside the immutable 2,015 base."""
    out = {}

    def add_supp(key, owners, title, source_path, line_no, required, initial, prior=""):
        if key in out:
            _fail("ERR_CATALOG_DRIFT", f"duplicate supplemental obligation {key}")
        is_external = source_path.startswith("https://")
        row = {
            "id": key,
            "owners": owners,
            "title": title,
            "source": source_path if is_external else f"{source_path}#L{line_no}",
            "required": required,
            "initial": initial,
            "supplemental": True,
        }
        if not is_external:
            row["source_oid"] = base_tree[source_path]
        if prior:
            row["historical"] = prior
        out[key] = row

    imports_path = f"{catalog.AUDIT}/imports.txt"
    for n, line in enumerate(catalog.git("show", f"{catalog.BASE}:{imports_path}").decode().splitlines(), 1):
        parts = line.split(" ", 3)
        mod, old_rc, new_rc = parts[0], int(parts[1]), int(parts[2])
        detail = parts[3].strip() if len(parts) > 3 else ""
        owners = ["R06", "S05"] if mod == "http" else (["L09", "X02"] if mod == "a11y" else ["R06", "L09"])
        add_supp(
            f"supp/import/{mod}", owners, f"std import check: {mod}", imports_path, n,
            "Verify explicit import contract and runtime methods on candidate.",
            "historical-failure" if new_rc != 0 else "unmeasured",
            {"old_exit": old_rc, "new_exit": new_rc, "detail": detail},
        )

    projects_path = f"{catalog.AUDIT}/projects.txt"
    for n, line in enumerate(catalog.git("show", f"{catalog.BASE}:{projects_path}").decode().splitlines(), 1):
        parts = line.split(" ", 3)
        rc, proj = int(parts[0]), parts[1]
        mode = parts[2].strip() if len(parts) > 2 else ""
        detail = parts[3].strip() if len(parts) > 3 else ""
        add_supp(
            f"supp/project/{proj}", ["R15", "P01"], f"offline source project check: {proj}", projects_path, n,
            "Verify offline check (with lock enforcement when slime.lock is present).",
            "historical-failure" if rc != 0 else "unmeasured",
            {"exit": rc, "mode": mode, "detail": detail},
        )

    r19_path = f"{catalog.EVIDENCE}/orders/R19/README.md"
    r19_lines = catalog.git("show", f"{catalog.BASE}:{r19_path}").decode().splitlines()
    add_supp(
        "supp/windows-omission/linked_dynamic_symbols_survive_stripping_without_duplicate_charges",
        ["R19"],
        r19_lines[490].strip(),
        r19_path, 491,
        "Document #[cfg(unix)] omission on Windows because ld.lld is absent; keep Linux and macOS runs active.",
        "ignored",
        "cfg(unix) test not compiled on Windows",
    )
    issues_data = json.loads(catalog.ISSUES.read_text(encoding="utf-8"))
    issue6 = next(item for item in issues_data if item["number"] == 6)
    add_supp(
        "supp/issue-note/6/idle-cpu",
        ["X02", "X03"],
        "Issue #6 unfixed note: desktop template redraws at ~40% of one core when minimized",
        issue6["source"], 0,
        "Verify event-waiting template loop keeps idle CPU near zero when minimized.",
        "historical-gap",
        {k: v for k, v in issue6.items() if k != "claims"},
    )

    if len(out) != EXPECTED_SUPPLEMENTAL_COUNT:
        _fail("ERR_CATALOG_DRIFT", f"expected {EXPECTED_SUPPLEMENTAL_COUNT} supplemental items, got {len(out)}")
    return out


def host_profile(row):
    key = row["id"]
    if key == "distribution/public":
        return "owner-decision"
    if key.startswith("missing/"):
        return "owner-original-input"
    if key.startswith("external/"):
        return "owner-" + row["initial"].split("-", 1)[1]
    if key.startswith(("windows/", "supp/windows-omission/")):
        return "windows-x86_64"
    if key.startswith("linux/"):
        return "linux-x86_64"
    if key.startswith(("mac/", "mac-ignore/")):
        return "macos-arm64"
    if key.startswith("target/"):
        return key.split("/", 1)[1]
    if key.startswith("capability/"):
        return key.split("/", 2)[1]
    if key.startswith("trial/"):
        host = key.split("/", 2)[1]
        return host.removesuffix("-primary")
    if key.startswith("evaluation/hosts/"):
        return key.split("/", 2)[2].removesuffix("-primary")
    if key.startswith("host-job/"):
        job = key.split("/", 1)[1]
        if "windows" in job:
            return "windows-x86_64"
        if "macos-arm64" in job:
            return "macos-arm64"
        if "macos-intel" in job:
            return "macos-x86_64"
        if "linux" in job:
            return "linux-x86_64"
        if "wasm" in job:
            return "wasm32-browser"
        return "ci-runner"
    return "any-supported-host"


def host_satisfies(profile, actual_host, obligation_id=""):
    if not isinstance(actual_host, str) or not actual_host.strip():
        return False
    actual = actual_host.strip().casefold()
    if any(tok in actual for tok in MOCK_HOST_TOKENS):
        return False
    if profile.startswith("owner-"):
        return False
    is_non_physical = any(tok in actual for tok in NON_PHYSICAL_TOKENS)
    if any(marker in profile for marker in DEVICE_ONLY_MARKERS) and is_non_physical:
        return False
    if any(tok in obligation_id.casefold() for tok in GPU_CAPABILITY_TOKENS) and is_non_physical:
        return False
    if profile in ("any-supported-host", "ci-runner"):
        return actual in SUPPORTED_PRIMARY_HOSTS
    if profile in HOST_EQUIV:
        return actual in HOST_EQUIV[profile]
    return actual == profile


def _drift(path, base_oid, candidate_tree):
    if not path:
        return {"status": "none", "base_oid": None, "candidate_oid": None}
    if path.startswith("https://"):
        return {"status": "external", "base_oid": None, "candidate_oid": None}
    clean = path.split("#", 1)[0]
    cand_oid = candidate_tree.get(clean)
    if cand_oid is None:
        return {"status": "missing", "path": clean, "base_oid": base_oid, "candidate_oid": None}
    if base_oid and cand_oid != base_oid:
        return {"status": "modified", "path": clean, "base_oid": base_oid, "candidate_oid": cand_oid}
    return {"status": "unchanged", "path": clean, "base_oid": base_oid, "candidate_oid": cand_oid}


def _ledger_order_map(ledger):
    mapping = {}
    for table in ("accepted", "provisional", "review", "active", "held"):
        for oid, rec in ledger.get(table, {}).items():
            mapping[oid] = (table, rec)
    return mapping


def _make_git_probes(candidate):
    exists_cache = {}
    anc_cache = {}
    ev_cache = {}

    def commit_exists(sha):
        if sha not in exists_cache:
            rc = subprocess.run(
                ["git", "cat-file", "-e", f"{sha}^{{commit}}"],
                cwd=catalog.ROOT, capture_output=True,
            ).returncode
            exists_cache[sha] = rc == 0
        return exists_cache[sha]

    def is_ancestor(sha):
        if sha not in anc_cache:
            if not commit_exists(sha):
                anc_cache[sha] = False
            else:
                rc = subprocess.run(
                    ["git", "merge-base", "--is-ancestor", sha, candidate],
                    cwd=catalog.ROOT, capture_output=True,
                ).returncode
                anc_cache[sha] = rc == 0
        return anc_cache[sha]

    def evidence_exists(sha, path):
        key = (sha, path)
        if key not in ev_cache:
            if not sha or not path or not commit_exists(sha):
                ev_cache[key] = False
            else:
                rc = subprocess.run(
                    ["git", "cat-file", "-e", f"{sha}:{path}"],
                    cwd=catalog.ROOT, capture_output=True,
                ).returncode
                ev_cache[key] = rc == 0
        return ev_cache[key]

    return commit_exists, is_ancestor, evidence_exists


def _resolve_ledger_binding(row, order_map, order_ids, gate_ids, commit_exists, is_ancestor, evidence_exists):
    owners = []
    states = set()
    has_missed = False
    has_ext_open = False
    order_count = 0
    accepted_count = 0
    for owner in row["owners"]:
        if owner not in order_ids:
            owners.append({"owner": owner, "kind": "gate" if owner in gate_ids else "doc"})
            continue
        order_count += 1
        table, rec = order_map.get(owner, ("unclaimed", None))
        states.add(table)
        if table == "accepted":
            accepted_count += 1
        entry = {"owner": owner, "kind": "order", "table": table}
        if isinstance(rec, dict):
            commit = rec.get("commit")
            ev = rec.get("evidence")
            if commit:
                entry["commit"] = commit
                entry["commit_exists"] = commit_exists(commit)
                entry["commit_in_candidate"] = is_ancestor(commit)
            if ev:
                entry["evidence"] = ev
                entry["evidence_exists_at_commit"] = evidence_exists(commit, ev) if commit else False
            if rec.get("missed"):
                entry["missed"] = True
                has_missed = True
            if rec.get("open"):
                entry["open"] = rec["open"]
                if not rec.get("missed"):
                    has_ext_open = True
            for field in ("agent", "author", "reviewer", "second", "branch"):
                if rec.get(field):
                    entry[field] = rec[field]
        elif isinstance(rec, str):
            entry["agent"] = rec
        owners.append(entry)

    if order_count == 0:
        summary = "gate_or_doc_only"
    elif has_missed:
        summary = "provisional_missed"
    elif "provisional" in states or has_ext_open:
        summary = "provisional_external"
    elif "review" in states:
        summary = "in_review"
    elif "active" in states:
        summary = "in_progress"
    elif "unclaimed" in states:
        summary = "unclaimed"
    elif "held" in states:
        summary = "held"
    elif accepted_count == order_count:
        summary = "all_accepted"
    else:
        summary = "mixed"
    return {
        "summary": summary,
        "all_order_owners_accepted": order_count > 0 and accepted_count == order_count,
        "owners": owners,
    }


def _packaging_flag(obligation_id):
    if obligation_id == "distribution/public":
        return "publication-gate"
    if obligation_id in PACKAGING_IDS or obligation_id.startswith(("external/P08/", "external/B05/", "target/")):
        return "packaging-rehearsal"
    return None


def validate_receipts(rows, candidate, candidate_tree, payload):
    """Validate per-item receipts against strict anti-blanket and drift rules."""
    if isinstance(payload, dict):
        expected_sha = payload.get("catalog_sha256")
        if expected_sha != BASE_CATALOG_SHA256:
            _fail(
                "ERR_CATALOG_DRIFT",
                f"receipt bundle catalog_sha256 {expected_sha!r} != {BASE_CATALOG_SHA256}",
            )
        items = payload.get("receipts")
        if not isinstance(items, list):
            _fail("ERR_INCOMPLETE_RECEIPT", "receipt bundle 'receipts' must be a list")
    elif isinstance(payload, list):
        items = payload
    else:
        _fail("ERR_INCOMPLETE_RECEIPT", "receipts payload must be a list or bundle object")

    bound = {}
    seen_receipt_ids = set()
    seen_suite_digests = {}
    for rec in items:
        if not isinstance(rec, dict):
            _fail("ERR_INCOMPLETE_RECEIPT", "each receipt must be a JSON object")
        if "obligation_ids" in rec:
            _fail("ERR_BLANKET_RECEIPT", "blanket obligation_ids list is forbidden; submit one receipt per obligation")
        if rec.get("waived"):
            _fail("ERR_SILENT_WAIVER", f"waived flag forbidden on receipt {rec.get('receipt_id')!r}")
        rid = rec.get("receipt_id")
        oid = rec.get("obligation_id")
        if not isinstance(rid, str) or not rid.strip():
            _fail("ERR_INCOMPLETE_RECEIPT", "receipt missing non-empty receipt_id")
        if rid in seen_receipt_ids:
            _fail("ERR_DUPLICATE_RECEIPT_ID", f"duplicate receipt_id {rid!r}")
        seen_receipt_ids.add(rid)
        if not isinstance(oid, str) or oid not in rows:
            _fail("ERR_UNKNOWN_OBLIGATION", f"receipt {rid!r} references unknown obligation {oid!r}")
        if oid in bound:
            _fail("ERR_DUPLICATE_OBLIGATION_RECEIPT", f"duplicate receipt for obligation {oid!r}")
        row = rows[oid]
        status = rec.get("status")
        if status not in VALID_RECEIPT_STATUSES:
            _fail("ERR_INVALID_STATUS", f"receipt {rid!r} has invalid status {status!r}")
        cand = rec.get("candidate")
        if not isinstance(cand, str) or not SHA40_RE.match(cand) or cand != candidate:
            _fail("ERR_WRONG_CANDIDATE", f"receipt {rid!r} targets {cand!r}, expected candidate {candidate}")
        if oid == "distribution/public" and rec.get("packaging_rehearsal"):
            _fail("ERR_PACKAGING_NOT_PUBLICATION", "packaging rehearsal cannot apply to distribution/public")

        if status == "declined":
            if not isinstance(rec.get("reason"), str) or not rec["reason"].strip():
                _fail("ERR_DECLINED_MISSING_REASON", f"declined receipt {rid!r} requires reason")
            if not isinstance(rec.get("decided_by"), str) or not rec["decided_by"].strip():
                _fail("ERR_DECLINED_MISSING_REASON", f"declined receipt {rid!r} requires decided_by")
            bound[oid] = rec
            continue

        for field in ("author", "command", "evidence_path", "host", "reviewer"):
            if not isinstance(rec.get(field), str) or not rec[field].strip():
                _fail("ERR_INCOMPLETE_RECEIPT", f"receipt {rid!r} missing non-empty {field}")
        if not isinstance(rec.get("log_sha256"), str) or not SHA64_RE.match(rec["log_sha256"]):
            _fail("ERR_INCOMPLETE_RECEIPT", f"receipt {rid!r} missing 64-hex log_sha256")
        if not _check_iso_utc(rec.get("timestamp")):
            _fail("ERR_INCOMPLETE_RECEIPT", f"receipt {rid!r} missing valid ISO-8601 UTC timestamp")
        if not isinstance(rec.get("prerequisites"), list):
            _fail("ERR_INCOMPLETE_RECEIPT", f"receipt {rid!r} missing prerequisites list")
        if rec["author"].strip().casefold() == rec["reviewer"].strip().casefold():
            _fail("ERR_SELF_REVIEW", f"receipt {rid!r} is self-reviewed by {rec['reviewer']!r}")
        if rec["evidence_path"] not in candidate_tree:
            _fail("ERR_MISSING_EVIDENCE", f"receipt {rid!r} cites missing evidence {rec['evidence_path']!r} at {candidate}")

        # Forbid reusing the same log digest across multiple passed obligations regardless of command label.
        if status == "passed":
            log_hash = rec["log_sha256"]
            if log_hash in seen_suite_digests:
                _fail(
                    "ERR_BLANKET_RECEIPT",
                    f"receipt {rid!r} reuses log_sha256 already bound to {seen_suite_digests[log_hash]!r}; supply per-item proof",
                )
            seen_suite_digests[log_hash] = oid

        if status == "verified-unsupported":
            if row["initial"] != "unsupported":
                _fail("ERR_INVALID_STATUS", f"verified-unsupported only allowed on unsupported obligations, got {oid}")
            if not isinstance(rec.get("reason"), str) or not rec["reason"].strip():
                _fail("ERR_INCOMPLETE_RECEIPT", f"verified-unsupported receipt {rid!r} requires reason")
            if not _is_zero_int(rec.get("exit_code")):
                _fail("ERR_NONZERO_EXIT", f"receipt {rid!r} must have integer exit_code == 0 for refusal proof")
            bound[oid] = rec
            continue

        if status in ("failed", "inconclusive"):
            if not isinstance(rec.get("reason"), str) or not rec["reason"].strip():
                _fail("ERR_INCOMPLETE_RECEIPT", f"{status} receipt {rid!r} requires reason")
            bound[oid] = rec
            continue

        # status == "passed"
        if row["initial"] == "missing-original":
            _fail("ERR_MISSING_ORIGINAL", f"cannot mark missing-original {oid} as passed")
        if oid == "distribution/public" or row["initial"] == "unauthorized":
            _fail("ERR_UNAUTHORIZED_PUBLICATION", f"cannot mark unauthorized {oid} as passed without owner authorization")
        if row["initial"] == "unsupported":
            _fail("ERR_UNSUPPORTED_AS_PASSED", f"cannot mark unsupported {oid} as passed; use verified-unsupported")
        if row["initial"] in EXTERNAL_INITIAL:
            closed_by = rec.get("external_closed_by")
            ext_ev = rec.get("external_evidence")
            if not isinstance(closed_by, str) or not closed_by.strip():
                _fail("ERR_EXTERNAL_NOT_CLOSED", f"external item {oid} requires external_closed_by to pass")
            if closed_by.strip().casefold() == rec["author"].strip().casefold():
                _fail("ERR_EXTERNAL_NOT_CLOSED", f"external item {oid} cannot be closed by its own author")
            if not isinstance(ext_ev, str) or ext_ev not in candidate_tree:
                _fail("ERR_EXTERNAL_NOT_CLOSED", f"external item {oid} requires existing external_evidence")
        if not _is_zero_int(rec.get("exit_code")):
            _fail("ERR_NONZERO_EXIT", f"passed receipt {rid!r} has exit_code {rec.get('exit_code')!r}")
        if rec.get("prerequisites_met") is not True:
            _fail("ERR_MISSING_PREREQUISITE", f"passed receipt {rid!r} requires prerequisites_met == true")
        eff_profile = "any-supported-host" if row["initial"] in EXTERNAL_INITIAL else host_profile(row)
        if row["initial"] == "needs-hardware" and any(tok in rec["host"].casefold() for tok in NON_PHYSICAL_TOKENS):
            _fail("ERR_UNSUPPORTED_HOST", f"non-physical host {rec['host']!r} cannot close hardware item {oid}")
        if not host_satisfies(eff_profile, rec["host"], oid):
            _fail(
                "ERR_UNSUPPORTED_HOST",
                f"host {rec['host']!r} cannot satisfy {oid} (required profile {host_profile(row)!r})",
            )
        if "control" in row:
            cand_ctrl = candidate_tree.get(row["control"])
            if cand_ctrl is None:
                _fail("ERR_CONTROL_DRIFT", f"control {row['control']!r} missing at {candidate}")
            if rec.get("control_oid") != cand_ctrl:
                _fail(
                    "ERR_CONTROL_DRIFT",
                    f"receipt {rid!r} control_oid {rec.get('control_oid')!r} != candidate {cand_ctrl!r}",
                )
            if cand_ctrl != row["control_oid"]:
                if rec.get("drift_attested") is not True or not str(rec.get("drift_reason", "")).strip():
                    _fail(
                        "ERR_CONTROL_DRIFT",
                        f"control {row['control']!r} drifted from {row['control_oid'][:12]} to {cand_ctrl[:12]}; "
                        "receipt requires drift_attested=true and drift_reason",
                    )
        if "source_oid" in row:
            src_path = row["source"].split("#", 1)[0]
            cand_src = candidate_tree.get(src_path)
            if cand_src is None:
                _fail("ERR_SOURCE_DRIFT", f"source {src_path!r} missing at {candidate}")
            if rec.get("source_oid") != cand_src:
                _fail(
                    "ERR_SOURCE_DRIFT",
                    f"receipt {rid!r} source_oid {rec.get('source_oid')!r} != candidate {cand_src!r}",
                )
            if cand_src != row["source_oid"]:
                if rec.get("drift_attested") is not True or not str(rec.get("drift_reason", "")).strip():
                    _fail(
                        "ERR_SOURCE_DRIFT",
                        f"source {src_path!r} drifted from {row['source_oid'][:12]} to {cand_src[:12]}; "
                        "receipt requires drift_attested=true and drift_reason",
                    )
        bound[oid] = rec
    return bound


def _effective_status(row, ledger_binding, receipt):
    if receipt is not None:
        rs = receipt["status"]
        if rs == "verified-unsupported":
            return "unsupported-verified"
        return rs
    init = row["initial"]
    if init != "unmeasured":
        return init
    summary = ledger_binding["summary"]
    mapping = {
        "all_accepted": "ledger-accepted-needs-candidate-run",
        "provisional_missed": "provisional-missed",
        "provisional_external": "provisional-external",
        "in_review": "in-review",
        "in_progress": "in-progress",
        "unclaimed": "unclaimed",
        "held": "held",
    }
    return mapping.get(summary, "unmeasured")


def build_report(
    candidate,
    *,
    ledger_ref=None,
    ledger_commit=None,
    ledger=None,
    receipts_payload=None,
    check_live_issues=False,
):
    candidate_sha = resolve_commit(candidate) if not SHA40_RE.match(candidate) else candidate
    if resolve_commit(candidate_sha) != candidate_sha:
        _fail("ERR_INVALID_COMMIT", f"candidate {candidate_sha} not found")

    rows = catalog.build()
    cat_sha = verify_catalog_baseline(rows)
    base_tree = catalog.files(catalog.BASE)
    candidate_tree = catalog.files(candidate_sha)
    plan = json.loads(catalog.git("show", f"{catalog.BASE}:{catalog.DOCS}/plan.json").decode())
    order_ids = {o["id"] for o in plan["orders"]}
    gate_ids = {g["id"] for g in plan["gates"]}
    issues_audit = verify_issues_snapshot(plan, check_live=check_live_issues)
    supp_rows = supplemental(base_tree)

    if ledger is None:
        ledger_ref, ledger_commit, ledger = load_ledger(ledger_ref=ledger_ref)
    order_map = _ledger_order_map(ledger)
    commit_exists, is_ancestor, evidence_exists = _make_git_probes(candidate_sha)

    bound = {}
    if receipts_payload is not None:
        bound = validate_receipts(rows, candidate_sha, candidate_tree, receipts_payload)

    obligations = {}
    by_status = collections.Counter()
    by_prefix = collections.Counter()
    by_ledger = collections.Counter()
    ctrl_counts = collections.Counter()
    src_counts = collections.Counter()
    ctrl_drifts = []
    src_drift_files = collections.Counter()

    for key in sorted(rows):
        row = rows[key]
        lb = _resolve_ledger_binding(row, order_map, order_ids, gate_ids, commit_exists, is_ancestor, evidence_exists)
        ctrl_drift = _drift(row.get("control"), row.get("control_oid"), candidate_tree)
        src_drift = _drift(row.get("source"), row.get("source_oid"), candidate_tree)
        receipt = bound.get(key)
        status = _effective_status(row, lb, receipt)
        obligations[key] = {
            "id": key,
            "owners": row["owners"],
            "title": row["title"],
            "source": row["source"],
            "required": row["required"],
            "initial": row["initial"],
            "status": status,
            "host_profile": host_profile(row),
            "control": row.get("control"),
            "control_drift": ctrl_drift,
            "source_drift": src_drift,
            "ledger_binding": lb,
            "receipt": receipt,
        }
        pkg = _packaging_flag(key)
        if pkg:
            obligations[key]["scope"] = pkg
        if "historical" in row:
            obligations[key]["historical"] = row["historical"]

        by_status[status] += 1
        by_prefix[key.split("/", 1)[0]] += 1
        by_ledger[lb["summary"]] += 1
        ctrl_counts[ctrl_drift["status"]] += 1
        src_counts[src_drift["status"]] += 1
        if ctrl_drift["status"] in ("modified", "missing"):
            ctrl_drifts.append({"id": key, **ctrl_drift})
        if src_drift["status"] in ("modified", "missing"):
            src_drift_files[src_drift["path"]] += 1

    supp_out = {}
    supp_status = collections.Counter()
    for key in sorted(supp_rows):
        row = supp_rows[key]
        lb = _resolve_ledger_binding(row, order_map, order_ids, gate_ids, commit_exists, is_ancestor, evidence_exists)
        src_drift = _drift(row["source"], row.get("source_oid"), candidate_tree)
        status = _effective_status(row, lb, None)
        supp_out[key] = {
            **row,
            "status": status,
            "host_profile": host_profile(row),
            "source_drift": src_drift,
            "ledger_binding": lb,
        }
        supp_status[status] += 1

    tickets = [
        {
            "id": f"ticket/{i:02}",
            "title": obligations[f"ticket/{i:02}"]["title"],
            "owners": obligations[f"ticket/{i:02}"]["owners"],
            "control": obligations[f"ticket/{i:02}"]["control"],
            "control_drift": obligations[f"ticket/{i:02}"]["control_drift"]["status"],
            "ledger_summary": obligations[f"ticket/{i:02}"]["ledger_binding"]["summary"],
            "status": obligations[f"ticket/{i:02}"]["status"],
        }
        for i in range(1, 29)
    ]
    q07_gates = [
        {
            "id": f"gate/{g}",
            "metric": obligations[f"gate/{g}"]["title"],
            "required": obligations[f"gate/{g}"]["required"]["required"],
            "stretch": obligations[f"gate/{g}"]["required"]["stretch"],
            "status": obligations[f"gate/{g}"]["status"],
        }
        for g in Q07_GATES
    ]
    missing_originals = [
        {"id": k, "title": obligations[k]["title"], "owners": obligations[k]["owners"], "status": obligations[k]["status"]}
        for k in sorted(obligations) if obligations[k]["initial"] == "missing-original"
    ]
    r19_notes = {path: path in candidate_tree for path in R19_CANDIDATE_NOTES}
    unresolved = sum(1 for item in obligations.values() if item["status"] != "passed")
    return {
        "schema": "slime.q07.traceability.v1",
        "base_commit": catalog.BASE,
        "candidate_commit": candidate_sha,
        "catalog_sha256": cat_sha,
        "ledger_ref": ledger_ref,
        "ledger_commit": ledger_commit,
        "publication_authorized": False,
        "release_decision": "hold" if unresolved else "eligible-for-q10-review",
        "issues_audit": issues_audit,
        "summary": {
            "total_obligations": len(obligations),
            "supplemental_count": len(supp_out),
            "passed_count": by_status.get("passed", 0),
            "unresolved_count": unresolved,
            "by_status": dict(sorted(by_status.items())),
            "by_prefix": dict(sorted(by_prefix.items())),
            "by_ledger_state": dict(sorted(by_ledger.items())),
            "supplemental_by_status": dict(sorted(supp_status.items())),
            "control_drift": dict(sorted(ctrl_counts.items())),
            "source_drift": dict(sorted(src_counts.items())),
            "control_drifts": ctrl_drifts,
            "source_drift_files": dict(sorted(src_drift_files.items())),
            "q07_applicable_gates": q07_gates,
            "tickets": tickets,
            "missing_originals": missing_originals,
            "publication_gate": {
                "id": "distribution/public",
                "status": obligations["distribution/public"]["status"],
                "authorized": False,
            },
            "packaging_rehearsals": [
                {"id": oid, "status": obligations[oid]["status"], "ledger_summary": obligations[oid]["ledger_binding"]["summary"]}
                for oid in PACKAGING_IDS
            ],
            "candidate_r19_notes": r19_notes,
        },
        "obligations": obligations,
        "supplemental": supp_out,
    }


def verify_against_snapshot(report, snapshot, candidate_tree=None):
    """Fail if any obligation or supplemental record was dropped, renamed, altered, or forged."""
    if report["catalog_sha256"] != snapshot["catalog_sha256"]:
        _fail("ERR_CATALOG_DRIFT", "catalog_sha256 changed relative to snapshot")
    old_obs = snapshot["obligations"]
    new_obs = report["obligations"]
    dropped = sorted(set(old_obs) - set(new_obs))
    added = sorted(set(new_obs) - set(old_obs))
    if dropped or added:
        _fail("ERR_CATALOG_DRIFT", f"obligation set changed (dropped={dropped[:5]}, added={added[:5]})")
    receipt_statuses = {"passed", "failed", "declined", "inconclusive", "unsupported-verified"}
    receipts_to_verify = []
    rows_for_verify = {}
    for oid, old_row in old_obs.items():
        new_row = new_obs[oid]
        for field in ("owners", "required", "initial", "source", "control"):
            if new_row.get(field) != old_row.get(field):
                _fail("ERR_CATALOG_DRIFT", f"{oid} field {field!r} mutated")
        if new_row.get("source_drift", {}).get("base_oid") != old_row.get("source_drift", {}).get("base_oid"):
            _fail("ERR_CATALOG_DRIFT", f"{oid} source base_oid mutated")
        if new_row.get("control_drift", {}).get("base_oid") != old_row.get("control_drift", {}).get("base_oid"):
            _fail("ERR_CATALOG_DRIFT", f"{oid} control base_oid mutated")
        rec = new_row.get("receipt")
        if new_row["status"] in receipt_statuses:
            if not isinstance(rec, dict):
                _fail("ERR_SILENT_WAIVER", f"{oid} transitioned to {new_row['status']!r} without a receipt")
            want_rs = "verified-unsupported" if new_row["status"] == "unsupported-verified" else new_row["status"]
            if rec.get("obligation_id") != oid or rec.get("status") != want_rs:
                _fail("ERR_SILENT_WAIVER", f"{oid} receipt does not match obligation or status {new_row['status']!r}")
            if rec.get("candidate") != report["candidate_commit"]:
                _fail("ERR_WRONG_CANDIDATE", f"{oid} receipt targets wrong candidate")
            if new_row["status"] == "passed":
                if old_row["initial"] == "missing-original":
                    _fail("ERR_MISSING_ORIGINAL", f"cannot mark missing-original {oid} as passed")
                if oid == "distribution/public" or old_row["initial"] == "unauthorized":
                    _fail("ERR_UNAUTHORIZED_PUBLICATION", f"cannot mark unauthorized {oid} as passed")
                if old_row["initial"] == "unsupported":
                    _fail("ERR_UNSUPPORTED_AS_PASSED", f"cannot mark unsupported {oid} as passed")
            receipts_to_verify.append(rec)
            row_copy = {
                "id": oid,
                "owners": old_row["owners"],
                "initial": old_row["initial"],
                "source": old_row["source"],
            }
            if old_row.get("control"):
                row_copy["control"] = old_row["control"]
                row_copy["control_oid"] = old_row["control_drift"]["base_oid"]
            if old_row.get("source_drift", {}).get("base_oid"):
                row_copy["source_oid"] = old_row["source_drift"]["base_oid"]
            rows_for_verify[oid] = row_copy
    if receipts_to_verify:
        tree = candidate_tree if candidate_tree is not None else catalog.files(report["candidate_commit"])
        validate_receipts(rows_for_verify, report["candidate_commit"], tree, receipts_to_verify)
    old_supp = snapshot.get("supplemental", {})
    new_supp = report.get("supplemental", {})
    dropped_supp = sorted(set(old_supp) - set(new_supp))
    added_supp = sorted(set(new_supp) - set(old_supp))
    if dropped_supp or added_supp:
        _fail("ERR_CATALOG_DRIFT", f"supplemental set changed (dropped={dropped_supp[:5]}, added={added_supp[:5]})")
    for sid, old_srow in old_supp.items():
        new_srow = new_supp[sid]
        for field in ("owners", "required", "initial", "source", "source_oid"):
            if new_srow.get(field) != old_srow.get(field):
                _fail("ERR_CATALOG_DRIFT", f"supplemental {sid} field {field!r} mutated")
    if report["obligations"]["distribution/public"]["status"] == "passed" and not report.get("publication_authorized"):
        _fail("ERR_UNAUTHORIZED_PUBLICATION", "distribution/public cannot pass while publication_authorized is false")


def format_summary(report):
    s = report["summary"]
    lines = [
        f"candidate: {report['candidate_commit']}",
        f"base:      {report['base_commit']}",
        f"ledger:    {report['ledger_ref']} @ {report['ledger_commit']}",
        f"catalog:   {s['total_obligations']} obligations (sha256={report['catalog_sha256']})",
        f"supp:      {s['supplemental_count']} supplemental boundary records",
        f"status:    passed={s['passed_count']} unresolved={s['unresolved_count']} decision={report['release_decision']}",
        f"control:   {s['control_drift']}",
        f"source:    {s['source_drift']}",
        "by_status:",
    ]
    for k, v in s["by_status"].items():
        lines.append(f"  {k}: {v}")
    lines.append("by_ledger_state:")
    for k, v in s["by_ledger_state"].items():
        lines.append(f"  {k}: {v}")
    if s["control_drifts"]:
        lines.append("control_drifts:")
        for item in s["control_drifts"]:
            lines.append(f"  {item['id']}: {item['status']} {item['path']}")
    return "\n".join(lines)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--candidate", required=True, help="Candidate commit SHA or Git ref")
    parser.add_argument("--strict-sha", action="store_true", help="Require a full 40-hex commit SHA")
    parser.add_argument("--ledger-ref", default="origin/v0.1.0/ledger")
    parser.add_argument("--ledger-file", type=Path)
    parser.add_argument("--receipts", type=Path)
    parser.add_argument("--check-live-issues", action="store_true")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--summary-out", type=Path, help="Write compact summary-only JSON (without full 2,015 rows)")
    parser.add_argument("--summary", action="store_true")
    parser.add_argument("--verify-against", type=Path)
    args = parser.parse_args()

    if args.strict_sha and not SHA40_RE.match(args.candidate):
        _fail("ERR_INVALID_COMMIT", f"--strict-sha requires full 40-hex SHA, got {args.candidate!r}")
    ledger_ref, ledger_commit, ledger = load_ledger(args.ledger_ref, args.ledger_file)
    receipts_payload = json.loads(args.receipts.read_text(encoding="utf-8")) if args.receipts else None
    report = build_report(
        args.candidate,
        ledger_ref=ledger_ref,
        ledger_commit=ledger_commit,
        ledger=ledger,
        receipts_payload=receipts_payload,
        check_live_issues=args.check_live_issues,
    )
    if args.verify_against:
        snapshot = json.loads(args.verify_against.read_text(encoding="utf-8"))
        verify_against_snapshot(report, snapshot)
    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        canon = canonical_report_sha256(report)
        args.out.write_bytes(json.dumps(report, indent=1, sort_keys=True, ensure_ascii=False).encode("utf-8") + b"\n")
        print(f"wrote {args.out} canonical_sha256={canon}")
    if args.summary_out:
        args.summary_out.parent.mkdir(parents=True, exist_ok=True)
        slim = {k: v for k, v in report.items() if k not in ("obligations", "supplemental")}
        slim["canonical_report_sha256"] = canonical_report_sha256(report)
        args.summary_out.write_text(json.dumps(slim, indent=2, sort_keys=True, ensure_ascii=False) + "\n", encoding="utf-8")
        print(f"wrote {args.summary_out}")
    if args.summary or (not args.out and not args.summary_out):
        print(format_summary(report))


if __name__ == "__main__":
    try:
        main()
    except (TraceabilityError, ValueError, KeyError, OSError, subprocess.CalledProcessError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        sys.exit(2)
