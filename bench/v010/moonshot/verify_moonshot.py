#!/usr/bin/env python3
"""Independent fail-closed verifier for Z06 Moonshot column deliverables."""

from __future__ import annotations

import hashlib
import json
import subprocess
import sys
from pathlib import Path

from protocol import HEX64_RE, ProtocolError, loads_strict_json, validate_report

HERE = Path(__file__).resolve().parent
REPO_ROOT = HERE.parents[2]


def _sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def _verify_git_commit(sha: str, where: str, repo_root: Path) -> None:
    rc = subprocess.run(
        ["git", "cat-file", "-e", f"{sha}^{{commit}}"],
        cwd=repo_root,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    ).returncode
    if rc != 0:
        raise ProtocolError(f"commit does not exist in git at {where}: {sha}")


def _verify_repo_file(rel: str, where: str, repo_root: Path) -> None:
    p = repo_root / rel
    if p.is_symlink() or not p.is_file():
        raise ProtocolError(f"evidence file missing or symlink at {where}: {rel}")
    if not p.resolve().is_relative_to(repo_root.resolve()):
        raise ProtocolError(f"evidence file escapes repository root at {where}: {rel}")


def verify_directory(target_dir: Path, repo_root: Path, check_git: bool = True) -> dict[str, object]:
    manifest_path = target_dir / "manifest.json"
    if manifest_path.is_symlink() or not manifest_path.is_file():
        raise ProtocolError("missing manifest.json")
    manifest = loads_strict_json(manifest_path.read_text(encoding="utf-8"))
    if not isinstance(manifest, dict) or manifest.get("schema") != "slime.moonshot.manifest.v1":
        raise ProtocolError("invalid manifest schema")
    files = manifest.get("files")
    if not isinstance(files, dict) or not files:
        raise ProtocolError("manifest.files must be non-empty object")

    actual_names: set[str] = set()
    for p in target_dir.iterdir():
        if p.is_symlink():
            raise ProtocolError(f"symlink rejected inside moonshot dir: {p.name}")
        if p.name in ("manifest.json", "__pycache__") or p.name.endswith(".pyc"):
            continue
        actual_names.add(p.name)
    required_files = {
        "protocol.py",
        "build_moonshot_report.py",
        "verify_moonshot.py",
        "test_moonshot.py",
        "results-macos-arm64.json",
        "OWNER-DECISION-DOSSIER.md",
    }
    if not required_files.issubset(files.keys()):
        raise ProtocolError(f"manifest missing required files: {sorted(required_files - set(files.keys()))}")
    if set(files.keys()) != actual_names:
        raise ProtocolError(
            f"manifest file set mismatch: expected={sorted(files.keys())} actual={sorted(actual_names)}"
        )
    for name, expected_sha in files.items():
        if "/" in name or "\\" in name or name in (".", ".."):
            raise ProtocolError(f"unsafe manifest filename: {name!r}")
        if not isinstance(expected_sha, str) or not HEX64_RE.match(expected_sha):
            raise ProtocolError(f"invalid sha256 in manifest for {name}")
        p = target_dir / name
        if p.is_symlink() or not p.is_file():
            raise ProtocolError(f"manifest entry missing or symlink: {name}")
        got_sha = _sha256_file(p)
        if got_sha != expected_sha:
            raise ProtocolError(f"manifest sha256 mismatch for {name}: got={got_sha} exp={expected_sha}")

    plan = loads_strict_json((repo_root / "docs/v0.1.0/plan.json").read_text(encoding="utf-8"))
    report = loads_strict_json((target_dir / "results-macos-arm64.json").read_text(encoding="utf-8"))
    counts = validate_report(report, plan["gates"])

    # Verify every cited evidence path and git commit actually exists.
    seen_commits: set[str] = set()
    for row in report["rows"]:
        gid = row["id"]
        for j, ep in enumerate(row["evidence_paths"]):
            _verify_repo_file(ep, f"{gid}.evidence_paths[{j}]", repo_root)
        mc = row["measured_commit"]
        if check_git and mc not in seen_commits:
            _verify_git_commit(mc, f"{gid}.measured_commit", repo_root)
            seen_commits.add(mc)
        for j, att in enumerate(row["attempts"]):
            _verify_repo_file(att["evidence_path"], f"{gid}.attempts[{j}].evidence_path", repo_root)
            cc = att["code_change_commit"]
            if check_git and cc not in seen_commits:
                _verify_git_commit(cc, f"{gid}.attempts[{j}].code_change_commit", repo_root)
                seen_commits.add(cc)

    dossier_path = target_dir / "OWNER-DECISION-DOSSIER.md"
    dossier = dossier_path.read_text(encoding="utf-8")
    if "`overall_moonshot_column_passed`:** `false`" not in dossier:
        raise ProtocolError("OWNER-DECISION-DOSSIER.md must keep overall_moonshot_column_passed=false")
    if "`owner_decision_approved`:** `false`" not in dossier:
        raise ProtocolError("OWNER-DECISION-DOSSIER.md must keep owner_decision_approved=false")
    row_by_id = {r["id"]: r for r in report["rows"]}
    seen_dossier: set[str] = set()
    for line in dossier.splitlines():
        if not line.startswith("| A"):
            continue
        cols = [c.strip() for c in line.split("|")]
        if len(cols) < 9:
            raise ProtocolError(f"malformed dossier table row: {line!r}")
        gid = cols[1]
        if gid not in row_by_id:
            raise ProtocolError(f"unknown dossier row: {gid!r}")
        if gid in seen_dossier:
            raise ProtocolError(f"duplicate dossier row: {gid}")
        seen_dossier.add(gid)
        r = row_by_id[gid]
        exp_metric = r["metric"]
        exp_status = f"`{r['status']}`"
        exp_ap = f"{r['accepted_order_count']}/{r['provisional_order_count']}"
        exp_agents = str(r["distinct_attempt_agents"])
        exp_commit = f"`{r['measured_commit'][:8]}`"
        if (
            cols[2] != exp_metric
            or cols[3] != exp_status
            or cols[4] != exp_ap
            or cols[5] != exp_agents
            or cols[6] != exp_commit
        ):
            raise ProtocolError(
                f"dossier row {gid} drifted from results-macos-arm64.json: got={cols[2:7]}"
            )
    if seen_dossier != set(row_by_id.keys()):
        missing = sorted(set(row_by_id.keys()) - seen_dossier)
        raise ProtocolError(f"OWNER-DECISION-DOSSIER.md missing rows: {missing}")

    return {
        "files_verified": len(files),
        "commits_verified": len(seen_commits),
        **counts,
        "overall_moonshot_column_passed": report["overall_moonshot_column_passed"],
        "owner_decision_approved": report["owner_decision_approved"],
    }


def main() -> int:
    try:
        res = verify_directory(HERE, REPO_ROOT, check_git=True)
    except ProtocolError as exc:
        print(f"Z06_VERIFY_FAILED: {exc}", file=sys.stderr)
        return 1
    print(f"Z06_VERIFIED {json.dumps(res, sort_keys=True)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
