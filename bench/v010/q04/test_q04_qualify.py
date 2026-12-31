#!/usr/bin/env python3
"""Unit and fail-closed negative-control tests for Q04 qualification suite."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(REPO / "tools/dist"))

import inventory as inv_mod  # noqa: E402
import receipts as rec_mod  # noqa: E402
import target_descriptors as td  # noqa: E402


def _sample_target(tid: str = "macos-arm64", tier: str = "tier1") -> dict:
    return {
        "id": tid,
        "tier": tier,
        "triple": "arm64-apple-darwin",
        "os": "macos",
        "arch": "aarch64",
    }


class Q04QualificationTests(unittest.TestCase):
    def test_inventory_has_all_required_sections_and_no_leaks(self) -> None:
        inv = inv_mod.collect_inventory(repo_root=REPO)
        for sec in inv_mod.REQUIRED_SECTIONS:
            self.assertIn(sec, inv, f"missing inventory section: {sec}")
        self.assertEqual(inv_mod.scan_for_leaks(inv), [])

    def test_leak_scanner_rejects_personal_paths(self) -> None:
        bad_mac = "/" + "Users" + "/alice/secret/project"
        bad_lin = "/" + "home" + "/bob/file"
        bad_win = "C:\\" + "Users" + "\\carol\\AppData"
        for sample in (bad_mac, bad_lin, bad_win):
            self.assertTrue(inv_mod.scan_for_leaks({"note": sample}))

    def test_receipt_valid_and_negative_controls(self) -> None:
        t = _sample_target("macos-arm64")
        good = rec_mod.make_receipt(
            target=t,
            status="passed_on_hardware",
            selected_path="native-macos-arm64",
            fallback_semantics="explicit",
            feature_constraints=["tier=tier1"],
            git_commit="abc",
            slime_sha256="0" * 64,
            inventory_sha256="1" * 64,
            evidence_commands=["slime test"],
            observed_summary="1/1 passed",
        )
        rec_mod.validate_receipt(good, expected_platform_id="macos-arm64", allowed_hardware_ids=frozenset({"macos-arm64"}))

        # 1. Tampered field without resealing must fail SHA check.
        tampered = dict(good, observed_summary="spoofed")
        with self.assertRaises(ValueError):
            rec_mod.validate_receipt(tampered)

        # 2. Invalid status must fail even when freshly sealed.
        with self.assertRaises(ValueError):
            rec_mod.make_receipt(
                target=t, status="maybe_passed", selected_path="x", fallback_semantics="x",
                feature_constraints=[], git_commit="abc", slime_sha256="0" * 64,
                inventory_sha256="1" * 64, evidence_commands=["cmd"], observed_summary="ok",
            )

        # 3. Non-host target claiming passed_on_hardware must fail closed.
        spoofed_hw = rec_mod.make_receipt(
            target=_sample_target("windows-x86_64-msvc"),
            status="passed_on_hardware",
            selected_path="msvc",
            fallback_semantics="none",
            feature_constraints=[],
            git_commit="abc",
            slime_sha256="0" * 64,
            inventory_sha256="1" * 64,
            evidence_commands=["cmd"],
            observed_summary="fake pass",
        )
        with self.assertRaises(ValueError):
            rec_mod.validate_receipt(spoofed_hw, allowed_hardware_ids=frozenset({"macos-arm64"}))

        # 4. Leaked personal path in sealed receipt must fail closed.
        leaked = rec_mod.seal_receipt(dict(good, observed_summary="ran from /" + "Users" + "/alice/slime"))
        with self.assertRaises(ValueError):
            rec_mod.validate_receipt(leaked)

        # 5. passed_in_emulator without emulator field must fail closed.
        no_emu = rec_mod.make_receipt(
            target=_sample_target("linux-arm64-gnu"),
            status="passed_in_emulator",
            selected_path="container",
            fallback_semantics="none",
            feature_constraints=[],
            git_commit="abc",
            slime_sha256="0" * 64,
            inventory_sha256="1" * 64,
            evidence_commands=["docker run ..."],
            observed_summary="ok",
            emulator=None,
        )
        with self.assertRaises(ValueError):
            rec_mod.validate_receipt(no_emu)

    def test_bundle_rejects_missing_receipt_and_duplicate_keys(self) -> None:
        desc = td.load_descriptors_from_rust(REPO / "crates/slime-llvm/src/targets/mod.rs")
        tids = [t["id"] for t in desc["targets"]]
        self.assertEqual(len(tids), 29)
        with tempfile.TemporaryDirectory() as tmp:
            bdir = Path(tmp)
            (bdir / "receipts").mkdir()
            (bdir / "inventory.json").write_text("{}", encoding="utf-8")
            (bdir / "summary.json").write_text('{"receipt_sha256":{}}', encoding="utf-8")
            with self.assertRaises(ValueError):
                rec_mod.verify_receipt_bundle(bdir, expected_target_ids=tids, allowed_hardware_ids=frozenset({"macos-arm64"}))

            # Duplicate JSON key detection
            for t in desc["targets"]:
                r = rec_mod.make_receipt(
                    target=t, status="not_run_on_host", selected_path="none", fallback_semantics="none",
                    feature_constraints=[], git_commit="a", slime_sha256="0" * 64,
                    inventory_sha256="1" * 64, evidence_commands=[], observed_summary="not run",
                )
                (bdir / "receipts" / f"{t['id']}.json").write_text(json.dumps(r), encoding="utf-8")
            summary = {"receipt_sha256": {t["id"]: json.loads((bdir / "receipts" / f"{t['id']}.json").read_text())["receipt_sha256"] for t in desc["targets"]}}
            (bdir / "summary.json").write_text(json.dumps(summary), encoding="utf-8")
            counts = rec_mod.verify_receipt_bundle(bdir, expected_target_ids=tids, allowed_hardware_ids=frozenset({"macos-arm64"}))
            self.assertEqual(counts, {"not_run_on_host": 29})

            # Inject duplicate key into one receipt file
            bad_path = bdir / "receipts" / f"{tids[0]}.json"
            raw = bad_path.read_text(encoding="utf-8")
            bad_path.write_text(raw[:-1] + ', "status": "not_run_on_host"}', encoding="utf-8")
            with self.assertRaises(ValueError):
                rec_mod.verify_receipt_bundle(bdir, expected_target_ids=tids, allowed_hardware_ids=frozenset({"macos-arm64"}))


if __name__ == "__main__":
    unittest.main()
