"""Independent verifier for the Y12 switching report and manifest."""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
import protocol  # noqa: E402

ROOT = Path(__file__).resolve().parents[3]
Y12_DIR = Path(__file__).resolve().parent

EXPECTED_PREREQS = {f"Y{i:02d}": f"docs/v0.1.0/evidence/orders/Y{i:02d}/README.md" for i in range(1, 12)} | {
    oid: f"docs/v0.1.0/evidence/orders/{oid}/README.md"
    for oid in ("F04", "Q03", "Q08", "T09", "W03", "W07", "Z01")
}
EXPECTED_JOURNEYS = {
    "Y01_first_project": "docs/v0.1.0/evidence/orders/Y01/README.md",
    "Y02_web_app": "apps/slime_shop/slime.toml",
    "Y03_shared_ui": "packages/ui_kit/slime.toml",
    "Y04_production_data_app": "apps/order_service/slime.toml",
    "Y05_resilient_service": "apps/relay/relay.slime",
    "Y06_data_exploration": "packages/dataframe/slime.toml",
    "Y07_games_and_tools": "packages/game_sdk/slime.toml",
    "Y08_scripting_automation": "docs/v0.1.0/evidence/orders/Y08/README.md",
    "Y09_large_codebase": "docs/v0.1.0/evidence/orders/Y09/README.md",
    "Y10_package_discovery": "apps/package_registry/slime.toml",
    "Y11_contributor_extensibility": "docs/v0.1.0/evidence/orders/Y11/README.md",
    "F04_repeatable_demo": "tools/demo/build_f04_kit.mjs",
}
RATIO_METRICS = ("binary_bytes", "binary_gzip_bytes", "compile_ms", "runtime_p50_ms")


def _pos_float(val: object, label: str) -> float:
    if isinstance(val, bool) or not isinstance(val, (int, float)) or not math.isfinite(float(val)) or float(val) <= 0.0:
        raise protocol.ProtocolError("E_INVALID_FLOAT", f"{label} must be a finite positive number")
    return float(val)


def _pos_int(val: object, label: str) -> int:
    if isinstance(val, bool) or not isinstance(val, int) or val <= 0:
        raise protocol.ProtocolError("E_INVALID_INT", f"{label} must be a positive integer")
    return val


def _safe_repo_path(rel: object, expected_rel: str, label: str) -> Path:
    if not isinstance(rel, str) or rel.startswith("/") or "\\" in rel or ".." in rel.split("/"):
        raise protocol.ProtocolError("E_INVALID_PATH", f"unsafe path for {label}: {rel!r}")
    if rel != expected_rel:
        raise protocol.ProtocolError("E_INVALID_PATH", f"unexpected path for {label}: {rel!r} != {expected_rel!r}")
    p = ROOT / rel
    if os.path.islink(p) or not p.is_file():
        raise protocol.ProtocolError("E_SYMLINK_REJECTED" if os.path.islink(p) else "E_MISSING_FILE", f"invalid artifact {label}: {rel}")
    return p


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
    peers = sw["peers"]
    if set(peers.keys()) != {"slime", "rust", "blood"}:
        raise protocol.ProtocolError("E_PARITY_MISMATCH", "peers must be exactly slime, rust, blood")
    stdouts = {k: v["stdout"] for k, v in peers.items()}
    if not all(isinstance(s, str) and s for s in stdouts.values()) or len(set(stdouts.values())) != 1:
        raise protocol.ProtocolError("E_PARITY_MISMATCH", "slime/rust/blood stdout must match exactly")
    if sw.get("expected_stdout") != stdouts["slime"]:
        raise protocol.ProtocolError("E_PARITY_MISMATCH", "expected_stdout must match peer stdout")
    exp_sha = hashlib.sha256(sw["expected_stdout"].encode("utf-8")).hexdigest()
    if sw.get("expected_stdout_sha256") != exp_sha:
        raise protocol.ProtocolError("E_BAD_SHA256", "expected_stdout_sha256 mismatch")

    for k, v in peers.items():
        got_sha = hashlib.sha256(v["stdout"].encode("utf-8")).hexdigest()
        if v.get("stdout_sha256") != got_sha:
            raise protocol.ProtocolError("E_BAD_SHA256", f"{k}.stdout_sha256 mismatch")
        if v.get("mutation_caught_by_test") is not True or v.get("rollback_restored_green") is not True:
            raise protocol.ProtocolError("E_RECOVERY_MISSING", f"{k} mutation/rollback check failed")
        rmin = _pos_float(v.get("runtime_min_ms"), f"{k}.runtime_min_ms")
        rp50 = _pos_float(v.get("runtime_p50_ms"), f"{k}.runtime_p50_ms")
        rmax = _pos_float(v.get("runtime_max_ms"), f"{k}.runtime_max_ms")
        if not (rmin <= rp50 <= rmax):
            raise protocol.ProtocolError("E_INVALID_FLOAT", f"{k} runtime quantiles out of order")
        for fkey in ("check_ms", "test_ms", "compile_ms"):
            _pos_float(v.get(fkey), f"{k}.{fkey}")
        for ikey in ("binary_bytes", "binary_gzip_bytes", "runtime_runs"):
            _pos_int(v.get(ikey), f"{k}.{ikey}")

    ratios = sw.get("ratios_slime_over_peer")
    if not isinstance(ratios, dict) or set(ratios.keys()) != {"rust", "blood"}:
        raise protocol.ProtocolError("E_INVALID_RATIOS", "ratios_slime_over_peer must contain exactly rust and blood")
    for pkey in ("rust", "blood"):
        rmap = ratios[pkey]
        if not isinstance(rmap, dict) or set(rmap.keys()) != set(RATIO_METRICS):
            raise protocol.ProtocolError("E_INVALID_RATIOS", f"ratios_slime_over_peer.{pkey} keyset mismatch")
        for metric in RATIO_METRICS:
            got = _pos_float(rmap[metric], f"ratios_slime_over_peer.{pkey}.{metric}")
            expected = round(float(peers["slime"][metric]) / float(peers[pkey][metric]), 4)
            if abs(got - expected) > 1e-4:
                raise protocol.ProtocolError("E_RATIO_MISMATCH", f"ratios_slime_over_peer.{pkey}.{metric}={got} != {expected}")

    up = report["upgrade_survival"]
    if (
        up.get("plan_non_mutating") is not True
        or up.get("rollback_exact_bytes") is not True
        or type(up.get("baseline_tests_passed")) is not int
        or up.get("baseline_tests_passed") != 4
        or type(up.get("post_upgrade_tests_passed")) is not int
        or up.get("post_upgrade_tests_passed") != 4
    ):
        raise protocol.ProtocolError("E_UPGRADE_SURVIVAL", "upgrade survival check incomplete")
    _pos_int(up.get("replay_tests"), "upgrade_survival.replay_tests")

    audit = report["audit"]
    if set(audit["prerequisites"].keys()) != set(EXPECTED_PREREQS.keys()):
        raise protocol.ProtocolError("E_PREREQ_KEYSET", "prerequisites keyset mismatch")
    for oid, expected_rel in EXPECTED_PREREQS.items():
        info = audit["prerequisites"][oid]
        p = _safe_repo_path(info["path"], expected_rel, f"prereq:{oid}")
        if protocol.sha256_file(p) != info["sha256"]:
            raise protocol.ProtocolError("E_PREREQ_SHA256", f"prereq evidence sha256 mismatch for {oid}")
    if set(audit["journeys"].keys()) != set(EXPECTED_JOURNEYS.keys()):
        raise protocol.ProtocolError("E_JOURNEY_KEYSET", "journeys keyset mismatch")
    for name, expected_rel in EXPECTED_JOURNEYS.items():
        info = audit["journeys"][name]
        p = _safe_repo_path(info["path"], expected_rel, f"journey:{name}")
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
