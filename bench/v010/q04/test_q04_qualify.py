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

import gui_walk  # noqa: E402
import inventory as inv_mod  # noqa: E402
import qualify  # noqa: E402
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

        # 5. passed_in_emulator without emulator field or whitespace-only must fail closed.
        for bad_emu in (None, "", "   "):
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
                emulator=bad_emu,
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

            # Duplicate JSON key, inventory tamper, symlink, and stray-file detection
            inv_obj = {"os": {"system": "Darwin"}}
            inv_sha = inv_mod.canonical_sha256(inv_obj)
            (bdir / "inventory.json").write_text(json.dumps(inv_obj), encoding="utf-8")
            for t in desc["targets"]:
                r = rec_mod.make_receipt(
                    target=t, status="not_run_on_host", selected_path="none", fallback_semantics="none",
                    feature_constraints=[], git_commit="a", slime_sha256="0" * 64,
                    inventory_sha256=inv_sha, evidence_commands=[], observed_summary="not run",
                )
                (bdir / "receipts" / f"{t['id']}.json").write_text(json.dumps(r), encoding="utf-8")
            summary = {
                "inventory_sha256": inv_sha,
                "receipt_sha256": {t["id"]: json.loads((bdir / "receipts" / f"{t['id']}.json").read_text())["receipt_sha256"] for t in desc["targets"]},
            }
            (bdir / "summary.json").write_text(json.dumps(summary), encoding="utf-8")
            counts = rec_mod.verify_receipt_bundle(bdir, expected_target_ids=tids, allowed_hardware_ids=frozenset({"macos-arm64"}))
            self.assertEqual(counts, {"not_run_on_host": 29})

            # Tampered inventory.json must fail closed.
            (bdir / "inventory.json").write_text(json.dumps({"os": {"system": "TamperedOS"}}), encoding="utf-8")
            with self.assertRaises(ValueError):
                rec_mod.verify_receipt_bundle(bdir, expected_target_ids=tids, allowed_hardware_ids=frozenset({"macos-arm64"}))
            (bdir / "inventory.json").write_text(json.dumps(inv_obj), encoding="utf-8")

            # Unexpected stray non-.json file in receipts/ must fail closed.
            stray = bdir / "receipts" / "stray.txt"
            stray.write_text("junk", encoding="utf-8")
            with self.assertRaises(ValueError):
                rec_mod.verify_receipt_bundle(bdir, expected_target_ids=tids, allowed_hardware_ids=frozenset({"macos-arm64"}))
            stray.unlink()

            # Symlinked receipt pointing outside receipts/ must fail closed.
            bad_path = bdir / "receipts" / f"{tids[0]}.json"
            orig_raw = bad_path.read_text(encoding="utf-8")
            outside = bdir / "outside.json"
            outside.write_text(orig_raw, encoding="utf-8")
            bad_path.unlink()
            bad_path.symlink_to(outside)
            with self.assertRaises(ValueError):
                rec_mod.verify_receipt_bundle(bdir, expected_target_ids=tids, allowed_hardware_ids=frozenset({"macos-arm64"}))
            bad_path.unlink()
            bad_path.write_text(orig_raw, encoding="utf-8")

            # Symlinked summary.json must fail closed.
            s_out = bdir / "summary_out.json"
            s_out.write_text(json.dumps(summary), encoding="utf-8")
            (bdir / "summary.json").unlink()
            (bdir / "summary.json").symlink_to(s_out)
            with self.assertRaises(ValueError):
                rec_mod.verify_receipt_bundle(bdir, expected_target_ids=tids, allowed_hardware_ids=frozenset({"macos-arm64"}))
            (bdir / "summary.json").unlink()
            (bdir / "summary.json").write_text(json.dumps(summary), encoding="utf-8")

            # Inject duplicate key into one receipt file.
            bad_path.write_text(orig_raw[:-1] + ', "status": "not_run_on_host"}', encoding="utf-8")
            with self.assertRaises(ValueError):
                rec_mod.verify_receipt_bundle(bdir, expected_target_ids=tids, allowed_hardware_ids=frozenset({"macos-arm64"}))

    def test_cross_os_host_metadata_and_lib_parsers(self) -> None:
        self.assertEqual(qualify._host_target_id("Darwin", "arm64"), "macos-arm64")
        self.assertEqual(qualify._host_target_id("Linux", "x86_64"), "linux-x86_64-gnu")
        self.assertEqual(qualify._host_target_id("Linux", "aarch64"), "linux-arm64-gnu")
        self.assertEqual(qualify._host_target_id("Windows", "AMD64"), "windows-x86_64-msvc")
        self.assertEqual(qualify._host_target_id("Windows", "ARM64"), "windows-arm64-msvc")

        checks = {
            "dist_unit_suite": {"ok": True},
            "failed_install_and_repair": {"ok": True},
            "disconnected_launch_hidden_libs": {"ok": True},
        }
        mac = qualify._host_receipt_metadata("macos-arm64", checks, True)
        self.assertEqual(mac["selected_path"], "native-macos-arm64 + CoreAudio/Metal/Chrome-WebGPU")
        lin = qualify._host_receipt_metadata("linux-x86_64-gnu", checks, True)
        self.assertIn("Vulkan", lin["selected_path"])
        self.assertEqual(lin["status"], "passed_on_hardware")
        win = qualify._host_receipt_metadata("windows-x86_64-msvc", checks, True)
        self.assertIn("D3D12", win["selected_path"])
        self.assertIn("WASAPI", win["selected_path"])

        _, lin_bad = qualify.parse_ldd_non_system(
            "linux-vdso.so.1 (0x1)\n"
            "\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x2)\n"
            "\tlibfoo.so => /opt/custom/libfoo.so (0x3)\n"
            "\tlibevil.so => /usr/lib/../opt/libevil.so (0x4)\n"
            "\tlibmissing.so => not found\n"
        )
        self.assertEqual(
            lin_bad,
            ["/opt/custom/libfoo.so", "/usr/lib/../opt/libevil.so (traversal)", "libmissing.so (not found)"],
        )

        _, win_bad = qualify.parse_windows_non_system_dlls(
            "    KERNEL32.dll\n"
            "    api-ms-win-crt-runtime-l1-1-0.dll\n"
            "    DLL Name: custom_extra.dll\n"
        )
        self.assertEqual(win_bad, ["custom_extra.dll"])

    def test_gui_walk_web_and_app_modes_and_negative_controls(self) -> None:
        # App mode: clean exit, clean terminate, missing binary, and crashing exit.
        ok_exit = gui_walk.run_app_walk(Path(sys.executable), args=["-c", "pass"], expect_exit=True)
        self.assertTrue(ok_exit["ok"], ok_exit)
        ok_hold = gui_walk.run_app_walk(Path(sys.executable), args=["-c", "import time; time.sleep(5)"], hold_ms=100)
        self.assertTrue(ok_hold["ok"], ok_hold)
        self.assertTrue(ok_hold["terminated_cleanly"])
        bad_exit = gui_walk.run_app_walk(Path(sys.executable), args=["-c", "raise SystemExit(3)"], expect_exit=True)
        self.assertFalse(bad_exit["ok"])
        missing = gui_walk.run_app_walk(Path("/nonexistent/slime_gui_missing"))
        self.assertFalse(missing["ok"])
        hung = gui_walk.run_app_walk(
            Path(sys.executable),
            args=["-c", "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(30)"],
            hold_ms=100,
        )
        self.assertFalse(hung["ok"])
        self.assertFalse(hung["terminated_cleanly"])

        # Web mode: live headless Chrome type/paste/save/close/reopen round-trip when Chrome is installed.
        if gui_walk.find_chrome():
            res = gui_walk.run_web_walk()
            self.assertTrue(res["ok"], res)
            self.assertEqual(res["steps"], ["type", "paste", "save", "close", "reopen"])
            self.assertEqual(res["runtime_errors"], [])
            self.assertEqual(res["external_requests"], [])
            self.assertEqual(inv_mod.scan_for_leaks(res), [])

    def test_skip_slow_and_missing_dep_inspector_fail_closed(self) -> None:
        from unittest import mock

        with tempfile.TemporaryDirectory(prefix="q04-skip-") as td:
            out = Path(td) / "out"
            fake_bin = Path(td) / "slime"
            fake_bin.write_text("#!/bin/sh\necho slime 0.0.10\n", encoding="utf-8")
            fake_bin.chmod(0o755)
            fake_ok = {"ok": True}
            fake_blocked = {"ok": True, "android_blocked": True, "ios_sim_blocked": True}
            fake_wasm = {
                "ok": True,
                "wasm_bytes": 100,
                "wasm_magic_ok": True,
                "docker_linux_arm64_offline_ok": False,
                "docker_linux_x86_64_offline_ok": False,
                "docker_note": "skipped",
            }
            with (
                mock.patch.object(qualify, "_check_dist_tests", return_value=fake_ok),
                mock.patch.object(qualify, "_check_failed_install_and_repair", return_value=fake_ok),
                mock.patch.object(qualify, "_check_disconnected_launch", return_value=fake_ok),
                mock.patch.object(qualify, "_check_missing_devices_blocked", return_value=fake_blocked),
                mock.patch.object(qualify, "_check_wasm_and_docker", return_value=fake_wasm),
                mock.patch.object(qualify, "_check_cross_clang_freestanding", return_value={}),
            ):
                summary = qualify.run_qualification(out, fake_bin, skip_slow=True)
            self.assertFalse(summary["core_checks_ok"], "skip_slow=True must not mark core_checks_ok=True")
            wasm_rec = json.loads((out / "receipts/wasm32-browser.json").read_text(encoding="utf-8"))
            self.assertEqual(wasm_rec["status"], "cross_compiled_only")
            host_rec = json.loads((out / f"receipts/{summary['host_target_id']}.json").read_text(encoding="utf-8"))
            self.assertNotEqual(host_rec["status"], "passed_on_hardware")

        # Missing dependency inspector must fail closed in _check_disconnected_launch.
        with tempfile.TemporaryDirectory(prefix="q04-nodep-") as td:
            fake_exe = Path(td) / "hello_q04"
            def fake_run(args, **kwargs):
                if len(args) > 1 and args[1] == "build":
                    out_dir = Path(args[args.index("--out") + 1])
                    p = out_dir / "hello_q04"
                    p.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
                    p.chmod(0o755)
                class R:
                    returncode = 0
                    stdout = ""
                    stderr = ""
                return R()
            with (
                mock.patch.object(qualify, "_run", side_effect=fake_run),
                mock.patch.object(qualify.shutil, "which", return_value=None),
            ):
                res = qualify._check_disconnected_launch(fake_exe)
            self.assertFalse(res["ok"])
            self.assertFalse(res["dep_tool_ok"])

        # Windows inventory reports ntdll.dll.
        with mock.patch.object(inv_mod.platform, "system", return_value="Windows"):
            win_inv = inv_mod.collect_inventory(repo_root=REPO)
        self.assertEqual(win_inv["loader"]["dynamic_loader"], "ntdll.dll")


if __name__ == "__main__":
    unittest.main()
