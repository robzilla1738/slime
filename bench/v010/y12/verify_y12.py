"""Independent verifier for the Y12 switching report and manifest."""
from __future__ import annotations

import argparse
import hashlib
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import protocol  # noqa: E402

ROOT = Path(__file__).resolve().parents[3]
Y12_DIR = Path(__file__).resolve().parent


def verify_report_file(report_path: Path, *, check_manifest: bool = True) -> dict[str, object]:
    if check_manifest:
        mres = protocol.verify_manifest(Y12_DIR)
    else:
        mres = {"files_verified": 0}

    report = protocol.loads_strict_json(report_path.read_text(encoding="utf-8"))
    summary = protocol.evaluate_report(report)

    sw = report["switching_experiment"]
    if sw.get("parity_exact") is not True:
        raise protocol.ProtocolError("E_PARITY_MISMATCH", "switching experiment parity_exact must be true")
    stdouts = {k: v["stdout"] for k, v in sw["peers"].items()}
    if set(stdouts.keys()) != {"slime", "rust", "blood"} or len(set(stdouts.values())) != 1:
        raise protocol.ProtocolError("E_PARITY_MISMATCH", "slime/rust/blood stdout must match exactly")
    exp_sha = hashlib.sha256(sw["expected_stdout"].encode("utf-8")).hexdigest()
    if sw.get("expected_stdout_sha256") != exp_sha:
        raise protocol.ProtocolError("E_BAD_SHA256", "expected_stdout_sha256 mismatch")
    for k, v in sw["peers"].items():
        if v.get("mutation_caught_by_test") is not True or v.get("rollback_restored_green") is not True:
            raise protocol.ProtocolError("E_RECOVERY_MISSING", f"{k} mutation/rollback check failed")

    up = report["upgrade_survival"]
    if not (up.get("plan_non_mutating") and up.get("rollback_exact_bytes") and up.get("post_upgrade_tests_passed") == 4):
        raise protocol.ProtocolError("E_UPGRADE_SURVIVAL", "upgrade survival check incomplete")

    audit = report["audit"]
    if len(audit["prerequisites"]) != 18:
        raise protocol.ProtocolError("E_PREREQ_COUNT", f"expected 18 prereqs, got {len(audit['prerequisites'])}")
    for oid, info in audit["prerequisites"].items():
        p = ROOT / info["path"]
        if not p.is_file():
            raise protocol.ProtocolError("E_MISSING_FILE", f"missing prereq {oid}: {info['path']}")
        if protocol.sha256_file(p) != info["sha256"]:
            raise protocol.ProtocolError("E_PREREQ_SHA256", f"prereq evidence sha256 mismatch for {oid}")
    if len(audit["journeys"]) != 12:
        raise protocol.ProtocolError("E_JOURNEY_COUNT", f"expected 12 journey artifacts, got {len(audit['journeys'])}")
    for name, info in audit["journeys"].items():
        p = ROOT / info["path"]
        if not p.is_file():
            raise protocol.ProtocolError("E_MISSING_FILE", f"missing journey {name}: {info['path']}")
        if protocol.sha256_file(p) != info["sha256"]:
            raise protocol.ProtocolError("E_JOURNEY_SHA256", f"journey artifact sha256 mismatch for {name}")

    # Honest blood skew verification.
    pin = str(report["tools"]["blood_register_pin"])
    expected_skew = pin not in str(report["tools"]["blood_version"])
    if report["tools"].get("blood_version_skew") is not expected_skew:
        raise protocol.ProtocolError("E_SKEW_MISREPORTED", "blood_version_skew flag inconsistent with version string")

    return {
        "status": "Y12_VERIFIED",
        **mres,
        **summary,
        "prerequisites_checked": len(audit["prerequisites"]),
        "journeys_checked": len(audit["journeys"]),
        "blood_version_skew": expected_skew,
    }


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--report", default=str(Y12_DIR / "results-macos-arm64.json"))
    ap.add_argument("--skip-manifest", action="store_true")
    args = ap.parse_args()
    out = verify_report_file(Path(args.report), check_manifest=not args.skip_manifest)
    print(json.dumps(out, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
