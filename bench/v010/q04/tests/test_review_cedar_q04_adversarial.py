#!/usr/bin/env python3
"""Blind adversarial tests for Q04 receipt, inventory, and fail-closed checks."""

from __future__ import annotations

import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

Q04_DIR = Path(__file__).resolve().parents[1]
REPO_ROOT = Q04_DIR.parents[2]
sys.path.insert(0, str(Q04_DIR))
sys.path.insert(0, str(REPO_ROOT / "tools/dist"))

from inventory import canonical_sha256, redact_text, scan_for_leaks
from receipts import make_receipt, seal_receipt, validate_receipt, verify_receipt_bundle


def _sample_target(tid: str = "macos-arm64", triple: str = "aarch64-apple-darwin") -> dict:
    return {
        "id": tid,
        "tier": 1,
        "triple": triple,
        "os": "macos",
        "arch": "arm64",
    }


def _write_bundle(base: Path, targets: list[dict], *, host_id: str = "macos-arm64") -> tuple[Path, dict, dict]:
    (base / "receipts").mkdir(parents=True, exist_ok=True)
    inv = {"schema": "slime.q04.inventory.v1", "os": {"system": "Darwin"}}
    inv_sha = canonical_sha256(inv)
    (base / "inventory.json").write_text(json.dumps(inv, indent=2) + "\n", encoding="utf-8")
    shas: dict[str, str] = {}
    for t in targets:
        status = "passed_on_hardware" if t["id"] == host_id else "cross_compiled_only"
        cmds = ["true"] if status == "passed_on_hardware" else []
        rec = make_receipt(
            target=t,
            status=status,
            selected_path="native-test",
            fallback_semantics="none",
            feature_constraints=[],
            git_commit="0" * 40,
            slime_sha256="1" * 64,
            inventory_sha256=inv_sha,
            evidence_commands=cmds,
            observed_summary="ok",
        )
        (base / "receipts" / f"{t['id']}.json").write_text(json.dumps(rec, indent=2) + "\n", encoding="utf-8")
        shas[t["id"]] = rec["receipt_sha256"]
    summary = {"inventory_sha256": inv_sha, "receipt_sha256": shas}
    (base / "summary.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    return base, inv, summary


class Q04BlindAdversarialTests(unittest.TestCase):
    def test_valid_control_and_core_rejections(self) -> None:
        t_host = _sample_target("macos-arm64", "aarch64-apple-darwin")
        t_other = _sample_target("linux-x86_64-gnu", "x86_64-unknown-linux-gnu")

        with tempfile.TemporaryDirectory(prefix="q04-blind-") as td:
            bundle, _inv, _summary = _write_bundle(Path(td), [t_host, t_other])
            counts = verify_receipt_bundle(
                bundle,
                expected_target_ids=["macos-arm64", "linux-x86_64-gnu"],
                allowed_hardware_ids=frozenset({"macos-arm64"}),
            )
            self.assertEqual(counts, {"passed_on_hardware": 1, "cross_compiled_only": 1})

            # 1-bit SHA tamper on receipt.
            rpath = bundle / "receipts/macos-arm64.json"
            rec = json.loads(rpath.read_text(encoding="utf-8"))
            rec["observed_summary"] = "tampered"
            with self.assertRaises(ValueError):
                validate_receipt(rec, expected_platform_id="macos-arm64", allowed_hardware_ids=frozenset({"macos-arm64"}))

            # Spoofed passed_on_hardware on non-host target.
            spoof = make_receipt(
                target=t_other,
                status="passed_on_hardware",
                selected_path="native",
                fallback_semantics="none",
                feature_constraints=[],
                git_commit="0" * 40,
                slime_sha256="1" * 64,
                inventory_sha256="2" * 64,
                evidence_commands=["true"],
                observed_summary="spoof",
            )
            with self.assertRaises(ValueError):
                validate_receipt(spoof, expected_platform_id="linux-x86_64-gnu", allowed_hardware_ids=frozenset({"macos-arm64"}))

            # passed_on_hardware with empty evidence_commands.
            empty_hw = make_receipt(
                target=t_host,
                status="passed_on_hardware",
                selected_path="native",
                fallback_semantics="none",
                feature_constraints=[],
                git_commit="0" * 40,
                slime_sha256="1" * 64,
                inventory_sha256="2" * 64,
                evidence_commands=[],
                observed_summary="empty",
            )
            with self.assertRaises(ValueError):
                validate_receipt(empty_hw, expected_platform_id="macos-arm64", allowed_hardware_ids=frozenset({"macos-arm64"}))

            # Duplicate JSON key in summary.json rejected.
            orig_summary = (bundle / "summary.json").read_text(encoding="utf-8")
            (bundle / "summary.json").write_text('{"a": 1, "a": 2}', encoding="utf-8")
            with self.assertRaises(ValueError):
                verify_receipt_bundle(
                    bundle,
                    expected_target_ids=["macos-arm64", "linux-x86_64-gnu"],
                    allowed_hardware_ids=frozenset({"macos-arm64"}),
                )
            (bundle / "summary.json").write_text(orig_summary, encoding="utf-8")

            # Missing receipt fails bijection.
            saved = rpath.read_text(encoding="utf-8")
            rpath.unlink()
            with self.assertRaises(ValueError):
                verify_receipt_bundle(
                    bundle,
                    expected_target_ids=["macos-arm64", "linux-x86_64-gnu"],
                    allowed_hardware_ids=frozenset({"macos-arm64"}),
                )
            rpath.write_text(saved, encoding="utf-8")

            # Extra receipt fails bijection.
            extra = bundle / "receipts/phantom.json"
            extra.write_text(saved, encoding="utf-8")
            with self.assertRaises(ValueError):
                verify_receipt_bundle(
                    bundle,
                    expected_target_ids=["macos-arm64", "linux-x86_64-gnu"],
                    allowed_hardware_ids=frozenset({"macos-arm64"}),
                )
            extra.unlink()

    def test_leaks_and_redaction_including_keys(self) -> None:
        self.assertTrue(scan_for_leaks({"a": "/Users/alice/secret"}))
        self.assertTrue(scan_for_leaks({"a": "/home/bob/secret"}))
        self.assertTrue(scan_for_leaks({"a": "/private/var/folders/xx/yy"}))
        self.assertTrue(scan_for_leaks({"a": r"C:\Users\bob\secret"}))
        self.assertTrue(scan_for_leaks({"/Users/alice/k": "ok"}))
        self.assertEqual(scan_for_leaks({"a": "<HOME>/proj/file"}), [])
        redacted = redact_text("err /Users/alice/proj/a.slime")
        self.assertNotIn("/Users/alice", redacted)

    def test_whitespace_emulator_rejected(self) -> None:
        t_emu = _sample_target("riscv32-none-elf", "riscv32-unknown-none-elf")
        bad_emu = make_receipt(
            target=t_emu,
            status="passed_in_emulator",
            selected_path="qemu",
            fallback_semantics="none",
            feature_constraints=[],
            git_commit="0" * 40,
            slime_sha256="1" * 64,
            inventory_sha256="2" * 64,
            evidence_commands=["qemu-system-riscv32"],
            observed_summary="ran",
            emulator="   ",
        )
        with self.assertRaises(ValueError):
            validate_receipt(bad_emu, expected_platform_id="riscv32-none-elf")

    def test_symlink_receipt_rejected(self) -> None:
        t_host = _sample_target("macos-arm64", "aarch64-apple-darwin")
        with tempfile.TemporaryDirectory(prefix="q04-sym-") as td:
            bundle, _inv, _summary = _write_bundle(Path(td) / "b", [t_host])
            outside = Path(td) / "outside.json"
            rpath = bundle / "receipts/macos-arm64.json"
            shutil.copyfile(rpath, outside)
            rpath.unlink()
            rpath.symlink_to(outside)
            with self.assertRaises(ValueError):
                verify_receipt_bundle(
                    bundle,
                    expected_target_ids=["macos-arm64"],
                    allowed_hardware_ids=frozenset({"macos-arm64"}),
                )

    def test_inventory_sha_mismatch_rejected(self) -> None:
        t_host = _sample_target("macos-arm64", "aarch64-apple-darwin")
        with tempfile.TemporaryDirectory(prefix="q04-inv-") as td:
            bundle, inv, _summary = _write_bundle(Path(td), [t_host])
            inv["os"]["system"] = "TamperedOS"
            (bundle / "inventory.json").write_text(json.dumps(inv, indent=2) + "\n", encoding="utf-8")
            with self.assertRaises(ValueError):
                verify_receipt_bundle(
                    bundle,
                    expected_target_ids=["macos-arm64"],
                    allowed_hardware_ids=frozenset({"macos-arm64"}),
                )


if __name__ == "__main__":
    unittest.main()
