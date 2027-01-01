#!/usr/bin/env python3
"""Fail-closed Q10 single-candidate audit and internal HOLD decision verifier."""

from __future__ import annotations

import argparse
import importlib.util
import json
import pathlib
import re
import subprocess
import sys
from typing import Any

CANDIDATE_BASE_SHA = "5e616e42c6c055b3935fbe04d47acdc96454a154"
LEDGER_SHA = "9ad5a5901fcc98af33c584079f48318067ae077a"
DEFAULT_LEDGER_REF = LEDGER_SHA
DEFAULT_EVIDENCE_REL = "docs/v0.1.0/evidence/orders/Q10/README.md"
DEFAULT_PLAN_REL = "docs/v0.1.0/plan.json"
DEFAULT_WORKFLOW_REL = ".github/workflows/release.yml"
BASELINE_REF = "cdc18ee3"

HEX40_RE = re.compile(r"^[0-9a-f]{40}$")
DECISION_LINE_RE = re.compile(r"(?im)^\s*-\s*\*\*Internal decision:\*\*\s*(.+?)\s*$")
GATE_ROW_RE = re.compile(r"(?m)^\|\s*`(A\d{2})`\s*\|")
PERSONAL_PATH_RE = re.compile(
    r"(?:/Users/[A-Za-z0-9._-]+|/home/[A-Za-z0-9._-]+|[A-Za-z]:\\Users\\[A-Za-z0-9._-]+|[A-Za-z]:/Users/[A-Za-z0-9._-]+)",
    re.IGNORECASE,
)
SECRET_RE = re.compile(
    r"(?:ghp_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{16,}|sk-[A-Za-z0-9_-]{16,}|AKIA[0-9A-Z]{16})"
)
RELEASE_CLAIM_RE = re.compile(
    r"(?i)\b(?:release|go|publish|ship|approved\s+for\s+release)\b"
)


def _load_check_release_workflow(repo: pathlib.Path):
    path = repo / "bench" / "v010" / "q09" / "rehearse_release.py"
    spec = importlib.util.spec_from_file_location("q09_rehearse_release", path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {path}")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod.check_release_workflow


def _no_dup_pairs(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for k, v in pairs:
        if k in out:
            raise ValueError(f"duplicate JSON key: {k!r}")
        out[k] = v
    return out


def _reject_constant(token: str) -> Any:
    raise ValueError(f"invalid JSON constant: {token}")


def loads_strict_json(text: str) -> Any:
    return json.loads(text, object_pairs_hook=_no_dup_pairs, parse_constant=_reject_constant)


def _is_safe_rel_path(rel: str) -> bool:
    if not rel or "\\" in rel or rel.startswith("/"):
        return False
    parts = rel.split("/")
    return all(part not in ("", ".", "..") for part in parts)


def _scan_text_for_leaks(text: str, label: str) -> list[str]:
    errors: list[str] = []
    if PERSONAL_PATH_RE.search(text):
        errors.append(f"personal host path detected in {label}")
    if SECRET_RE.search(text):
        errors.append(f"possible secret token detected in {label}")
    return errors


def _load_ledger(repo: pathlib.Path, ledger_ref: str) -> dict[str, Any]:
    raw = subprocess.check_output(
        ["git", "-C", str(repo), "show", f"{ledger_ref}:ledger.json"],
        text=True,
    )
    data = loads_strict_json(raw)
    if not isinstance(data, dict):
        raise ValueError("ledger.json root must be an object")
    return data


def _git(repo: pathlib.Path, *args: str) -> str:
    return subprocess.check_output(["git", "-C", str(repo), *args], text=True).strip()


def check_source(repo: pathlib.Path, candidate: str) -> list[str]:
    # The dossier and verification code can be added after the source is frozen.
    # Every other tracked file must still match the reviewed source.
    allowed = (
        "bench/v010/q10/", "docs/v0.1.0/evidence/orders/Q10/",
        "docs/v0.1.0/HANDOFF.md", "docs/v0.1.0/FEATURES.md",
        "docs/v0.1.0/QUALIFICATION-BACKLOG.md", "docs/v0.1.0/feature-evidence.json",
    )
    if _git(repo, "merge-base", candidate, "HEAD") != candidate:
        return ["candidate base is not an ancestor of HEAD"]
    paths = _git(repo, "diff", "--name-only", "--no-renames", candidate, "HEAD").splitlines()
    errors = [f"source changed after freeze: {path}" for path in paths
              if not any(path == a or (a.endswith("/") and path.startswith(a)) for a in allowed)]
    if _git(repo, "status", "--porcelain", "--untracked-files=normal"):
        errors.append("review checkout contains uncommitted changes")
    return errors


def _path_safe_and_exists(repo: pathlib.Path, rel: str) -> bool:
    if not _is_safe_rel_path(rel):
        return False
    repo_resolved = repo.resolve()
    cur = repo_resolved
    for part in rel.split("/"):
        cur = cur / part
        if cur.is_symlink():
            return False
    try:
        cur.resolve().relative_to(repo_resolved)
    except ValueError:
        return False
    return cur.is_file()


def check_plan(plan: dict[str, Any]) -> list[str]:
    errors: list[str] = []
    if plan.get("publication_authorized") is not False:
        errors.append("plan.json must keep publication_authorized == false")
    decision = str(plan.get("decision", "")).strip().lower()
    if decision not in ("q10", "hold"):
        errors.append(f"plan.json decision must remain 'Q10' or 'hold', got {decision!r}")
    gates = plan.get("gates", [])
    expected_ids = [f"A{i:02d}" for i in range(1, 46)]
    got_ids = [g.get("id") for g in gates if isinstance(g, dict)]
    if got_ids != expected_ids:
        errors.append(f"plan.json gates mismatch: got {len(got_ids)} entries")
    return errors


def check_ledger(
    repo: pathlib.Path,
    plan: dict[str, Any],
    ledger: dict[str, Any],
    *,
    verify_git: bool = True,
) -> tuple[list[str], dict[str, Any]]:
    errors: list[str] = []
    required_buckets = ("accepted", "provisional", "active", "review", "held")
    for name in required_buckets:
        if not isinstance(ledger.get(name), dict):
            errors.append(f"ledger bucket {name!r} missing or not an object")
    if errors:
        return errors, {}

    acc = ledger["accepted"]
    prov = ledger["provisional"]
    active = ledger["active"]
    review = ledger["review"]
    held = ledger["held"]

    plan_orders = {o["id"]: o for o in plan.get("orders", []) if isinstance(o, dict) and "id" in o}
    non_q10_ids = sorted(oid for oid in plan_orders if oid != "Q10")

    overlap = sorted(set(acc) & set(prov))
    if overlap:
        errors.append(f"ledger accepted/provisional overlap: {overlap}")

    unknown = sorted((set(acc) | set(prov) | set(active) | set(review) | set(held)) - set(plan_orders))
    if unknown:
        errors.append(f"ledger contains unknown order IDs: {unknown}")

    missing_prior = sorted(oid for oid in non_q10_ids if oid not in acc and oid not in prov)
    if missing_prior:
        errors.append(f"prior orders missing from accepted|provisional: {missing_prior}")

    if held:
        errors.append(f"ledger has held orders: {sorted(held)}")
    non_q10_review = sorted(k for k in review if k != "Q10")
    if non_q10_review:
        errors.append(f"ledger has non-Q10 orders in review: {non_q10_review}")
    non_q10_active = sorted(k for k in active if k != "Q10")
    if non_q10_active:
        errors.append(f"ledger has non-Q10 active orders: {non_q10_active}")

    missed_orders: list[str] = []
    open_orders: list[str] = []
    verified_commits = 0
    verified_evidence = 0

    evidence_objects: dict[str, str] = {}
    ancestors = set(_git(repo, "rev-list", CANDIDATE_BASE_SHA).splitlines()) if verify_git else set()
    for bucket_name, bucket in (("accepted", acc), ("provisional", prov)):
        for oid in sorted(bucket):
            rec = bucket[oid]
            if not isinstance(rec, dict):
                errors.append(f"ledger {bucket_name}[{oid}] is not an object")
                continue
            sha = rec.get("commit", "")
            if not isinstance(sha, str) or not HEX40_RE.match(sha):
                errors.append(f"ledger {bucket_name}[{oid}] has invalid commit SHA: {sha!r}")
            elif verify_git and sha not in ancestors:
                errors.append(f"ledger {bucket_name}[{oid}] commit outside candidate history: {sha}")
            else:
                verified_commits += 1

            author, reviewer = rec.get("author"), rec.get("reviewer")
            if not all(isinstance(v, str) and v.strip() for v in (author, reviewer)) or (
                author.casefold().strip() == reviewer.casefold().strip()
            ):
                errors.append(f"{oid} requires an independent reviewer")
            ev = rec.get("evidence", "")
            if ev != f"docs/v0.1.0/evidence/orders/{oid}/README.md" or not _path_safe_and_exists(repo, ev):
                errors.append(f"ledger {bucket_name}[{oid}] invalid or missing evidence path: {ev!r}")
            elif verify_git and isinstance(sha, str) and sha in ancestors:
                evidence_objects[oid] = f"{sha}:{ev}"
            elif not verify_git:
                verified_evidence += 1

            if rec.get("missed") is True:
                missed_orders.append(oid)
            if isinstance(rec.get("open"), str) and rec["open"].strip():
                open_orders.append(oid)

    if evidence_objects:
        results = subprocess.check_output(
            ["git", "-C", str(repo), "cat-file", "--batch-check=%(objecttype) %(objectsize)"],
            text=True, input="".join(f"{obj}\n" for obj in evidence_objects.values()),
        )
        for oid, result in zip(evidence_objects, results.splitlines(), strict=True):
            if not re.fullmatch(r"blob [1-9][0-9]*", result):
                errors.append(f"{oid} missing evidence in its recorded commit")
            else:
                verified_evidence += 1

    external_orders = sorted(o["id"] for o in plan_orders.values() if o.get("external"))
    has_blockers = bool(prov or missed_orders or open_orders or external_orders or held or active or review)

    gate_counts = {}
    for gate in plan["gates"]:
        gid = gate["id"]
        ids = {oid for oid in non_q10_ids if gid in plan_orders[oid]["review_gates"]}
        gate_counts[gid] = (
            f"{len(ids)} ({len(ids & acc.keys())}/{len(ids & prov.keys())}/{len(ids.intersection(missed_orders))})"
        )
    summary = {
        "gate_counts": gate_counts,
        "total_plan_orders": len(plan_orders),
        "prior_orders_covered": len(non_q10_ids) - len(missing_prior),
        "accepted_count": len(acc),
        "provisional_count": len(prov),
        "missed_count": len(missed_orders),
        "open_count": len(open_orders),
        "external_orders_count": len(external_orders),
        "active_orders": sorted(active),
        "review_orders": sorted(review),
        "held_orders": sorted(held),
        "verified_commits": verified_commits,
        "verified_evidence": verified_evidence,
        "requires_hold": has_blockers,
    }
    return errors, summary


def check_evidence_dossier(
    text: str,
    plan: dict[str, Any],
    summary: dict[str, Any],
    *,
    label: str = DEFAULT_EVIDENCE_REL,
) -> list[str]:
    errors = _scan_text_for_leaks(text, label)

    expected_gates = [g["id"] for g in plan.get("gates", []) if isinstance(g, dict) and "id" in g]
    found_gates = GATE_ROW_RE.findall(text)
    seen: dict[str, int] = {}
    for gid in found_gates:
        seen[gid] = seen.get(gid, 0) + 1
    missing = sorted(set(expected_gates) - set(seen))
    dups = sorted(gid for gid, cnt in seen.items() if cnt > 1)
    extra = sorted(set(seen) - set(expected_gates))
    if missing:
        errors.append(f"Q10 dossier missing scorecard rows: {missing}")
    if dups:
        errors.append(f"Q10 dossier duplicates scorecard rows: {dups}")
    if extra:
        errors.append(f"Q10 dossier contains unknown scorecard rows: {extra}")

    for gate in plan["gates"]:
        gid = gate["id"]
        counts = summary.get("gate_counts", {}).get(gid)
        if f"| `{gid}` | {gate['metric']} | {counts} |" not in text:
            errors.append(f"{gid} metric or counts do not match the plan and ledger")

    if len(DECISION_LINE_RE.findall(text)) != 1:
        errors.append("expected exactly one internal decision")
    m = DECISION_LINE_RE.search(text)
    if not m:
        errors.append("Q10 dossier missing `- **Internal decision:** ...` line")
    else:
        raw_decision = m.group(1)
        head = raw_decision.split("(", 1)[0].strip()
        head_clean = head.replace("`", "").replace("*", "").strip().upper()
        requires_hold = summary.get("requires_hold", True) or plan.get("publication_authorized") is not True
        if requires_hold:
            if head_clean != "HOLD":
                errors.append(
                    f"Q10 dossier MUST declare HOLD while open/missed/provisional/external checks remain, got {head!r}"
                )
            if RELEASE_CLAIM_RE.search(head):
                errors.append(f"Q10 dossier decision header falsely signals release: {head!r}")

    if f"- **Candidate base revision:** `{CANDIDATE_BASE_SHA}`" not in text:
        errors.append(f"Q10 dossier missing candidate base SHA {CANDIDATE_BASE_SHA}")
    if f"- **Ledger snapshot:** `{LEDGER_SHA}`" not in text:
        errors.append(f"Q10 dossier missing ledger snapshot {LEDGER_SHA}")
    return errors


def scan_q10_dirs_for_leaks(repo: pathlib.Path) -> list[str]:
    errors: list[str] = []
    for rel_dir in ("bench/v010/q10", "docs/v0.1.0/evidence/orders/Q10"):
        root = repo / rel_dir
        if not root.exists():
            continue
        for path in sorted(root.rglob("*")):
            if path.name == "__pycache__" or path.suffix == ".pyc":
                continue
            if path.is_symlink():
                errors.append(f"symlink forbidden in {rel_dir}: {path.name}")
                continue
            if not path.is_file():
                continue
            rel = path.relative_to(repo).as_posix()
            # Skip our own regex definition files that necessarily list path patterns as literals.
            if rel in (
                "bench/v010/q10/verify_candidate.py",
                "bench/v010/q10/tests/test_q10_candidate.py",
            ):
                continue
            text = path.read_text(encoding="utf-8")
            errors.extend(_scan_text_for_leaks(text, rel))
    return errors


def run_swarm_verify(repo: pathlib.Path, baseline_ref: str = BASELINE_REF) -> list[str]:
    proc = subprocess.run(
        [sys.executable, "-B", "docs/v0.1.0/swarm.py", "verify", "--against", baseline_ref],
        cwd=str(repo),
        capture_output=True,
        text=True,
    )
    if proc.returncode != 0:
        detail = (proc.stderr or proc.stdout).strip().splitlines()
        msg = detail[0] if detail else f"exit {proc.returncode}"
        return [f"swarm.py verify --against {baseline_ref} failed: {msg}"]
    return []


def verify_candidate(
    repo: pathlib.Path,
    *,
    ledger: dict[str, Any] | None = None,
    ledger_ref: str = DEFAULT_LEDGER_REF,
    evidence_text: str | None = None,
    workflow_text: str | None = None,
    plan: dict[str, Any] | None = None,
    verify_git: bool = True,
    verify_swarm: bool = True,
    scan_dirs: bool = True,
) -> tuple[dict[str, Any], int]:
    errors: list[str] = []
    if plan is None:
        plan = loads_strict_json((repo / DEFAULT_PLAN_REL).read_text(encoding="utf-8"))
    if ledger is None:
        ledger = _load_ledger(repo, ledger_ref)
    if workflow_text is None:
        workflow_text = (repo / DEFAULT_WORKFLOW_REL).read_text(encoding="utf-8")
    if evidence_text is None:
        evidence_text = (repo / DEFAULT_EVIDENCE_REL).read_text(encoding="utf-8")

    if verify_git:
        errors.extend(check_source(repo, CANDIDATE_BASE_SHA))
        if _git(repo, "rev-parse", ledger_ref) != LEDGER_SHA:
            errors.append("ledger revision differs from the reviewed snapshot")
    errors.extend(check_plan(plan))
    ledger_errors, summary = check_ledger(repo, plan, ledger, verify_git=verify_git)
    errors.extend(ledger_errors)

    check_wf = _load_check_release_workflow(repo)
    errors.extend(check_wf(workflow_text))

    errors.extend(check_evidence_dossier(evidence_text, plan, summary))

    if scan_dirs:
        errors.extend(scan_q10_dirs_for_leaks(repo))
    if verify_swarm:
        errors.extend(run_swarm_verify(repo, BASELINE_REF))

    # Each row is still open until the registered qualification has run on this source.
    unresolved = [g["id"] for g in plan["gates"] if re.search(
        rf"(?m)^\| `{g['id']}` \|[^\n]+\| OPEN \|$", evidence_text
    )]
    if len(unresolved) != len(plan["gates"]):
        errors.append("expected all 45 gates OPEN in the pre-qualification dossier")
    requires_hold = bool(errors or unresolved or summary.get("requires_hold", True))
    internal_decision = "hold" if requires_hold else "ready-for-owner"
    report = {
        "schema": "slime.q10.candidate_audit.v1",
        "candidate_base_sha": CANDIDATE_BASE_SHA,
        "review_commit": _git(repo, "rev-parse", "HEAD") if verify_git else None,
        "ledger_ref": ledger_ref,
        "internal_decision": internal_decision,
        "publication_authorized": False,
        "ok": len(errors) == 0,
        "summary": summary,
        "unqualified_gates": unresolved,
        "errors": errors,
    }
    return report, (0 if report["ok"] else 1)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", default=".", help="repository root")
    parser.add_argument("--ledger-ref", default=DEFAULT_LEDGER_REF, help="git ref for ledger.json")
    parser.add_argument("--json-out", help="optional path to write JSON report")
    args = parser.parse_args(argv)

    repo = pathlib.Path(args.repo).resolve()
    report, code = verify_candidate(repo, ledger_ref=args.ledger_ref)
    out = json.dumps(report, indent=2, sort_keys=True) + "\n"
    if args.json_out:
        out_path = pathlib.Path(args.json_out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(out, encoding="utf-8")
    sys.stdout.write(out)
    return code


if __name__ == "__main__":
    raise SystemExit(main())
