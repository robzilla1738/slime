"""Blind adversarial review tests for Wave 2C B05 manifest & Q04 qualify/gui_walk
(PR #567, reviewer helium-birch).

Written strictly before reading apps/slime_asteroids/tests/test_manifest.py
or bench/v010/q04/test_q04_qualify.py.
"""
from __future__ import annotations

import json
from pathlib import Path
import shutil
import stat
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "apps/slime_asteroids"))
sys.path.insert(0, str(ROOT / "bench/v010/q04"))

import gui_walk  # noqa: E402
import qualify  # noqa: E402
import verify_manifest as vm  # noqa: E402


class Wave2CReviewBirchPythonAdversarial(unittest.TestCase):
    def _copy_app(self, td: str) -> tuple[Path, Path]:
        dst = Path(td) / "slime_asteroids"
        dst.mkdir()
        shutil.copytree(ROOT / "apps/slime_asteroids/assets", dst / "assets")
        mpath = dst / "manifest.download.json"
        shutil.copy2(ROOT / "apps/slime_asteroids/manifest.download.json", mpath)
        return dst, mpath

    def test_b05_manifest_baseline_and_all_tamper_modes_fail_closed(self) -> None:
        app = ROOT / "apps/slime_asteroids"
        base = vm.verify_manifest(app, app / "manifest.download.json")
        self.assertTrue(base["ok"])
        self.assertEqual(base["total_download_bytes"], 607)

        with tempfile.TemporaryDirectory() as td:
            dst, mpath = self._copy_app(td)
            self.assertTrue(vm.verify_manifest(dst, mpath)["ok"])

            # 1-byte asset tamper
            asset = dst / "assets/neon_theme.json"
            orig_bytes = asset.read_bytes()
            asset.write_bytes(orig_bytes[:-1] + b" ")
            with self.assertRaises(ValueError):
                vm.verify_manifest(dst, mpath)
            asset.write_bytes(orig_bytes)

            # Symlinked asset with identical content
            ext = Path(td) / "ext_theme.json"
            ext.write_bytes(orig_bytes)
            asset.unlink()
            asset.symlink_to(ext)
            with self.assertRaises(ValueError):
                vm.verify_manifest(dst, mpath)
            asset.unlink()
            asset.write_bytes(orig_bytes)

            # Stray unmanifested file under assets/
            stray = dst / "assets/extra.bin"
            stray.write_bytes(b"stray")
            with self.assertRaises(ValueError):
                vm.verify_manifest(dst, mpath)
            stray.unlink()

            # Missing asset
            asset.unlink()
            with self.assertRaises(ValueError):
                vm.verify_manifest(dst, mpath)
            asset.write_bytes(orig_bytes)

            # Duplicate JSON key
            raw_m = mpath.read_text(encoding="utf-8")
            dup_m = raw_m.replace('"total_download_bytes": 607,', '"total_download_bytes": 1,\n  "total_download_bytes": 607,', 1)
            mpath.write_text(dup_m, encoding="utf-8")
            with self.assertRaises(ValueError):
                vm.verify_manifest(dst, mpath)

            # Wrong total_download_bytes
            m = json.loads(raw_m)
            m["total_download_bytes"] = 608
            mpath.write_text(json.dumps(m), encoding="utf-8")
            with self.assertRaises(ValueError):
                vm.verify_manifest(dst, mpath)

            # bool-as-int in total_download_bytes / bytes
            m = json.loads(raw_m)
            m["total_download_bytes"] = True
            mpath.write_text(json.dumps(m), encoding="utf-8")
            with self.assertRaises(ValueError):
                vm.verify_manifest(dst, mpath)

            # ../ traversal in asset path
            m = json.loads(raw_m)
            m["first_run_downloads"][0]["path"] = "assets/../manifest.download.json"
            mpath.write_text(json.dumps(m), encoding="utf-8")
            with self.assertRaises(ValueError):
                vm.verify_manifest(dst, mpath)

    def test_q04_ldd_dll_parsers_and_host_metadata(self) -> None:
        ldd_out = "\n".join([
            "linux-vdso.so.1 (0x00007fff)",
            "libm.so.6 => /lib/x86_64-linux-gnu/libm.so.6 (0x00007f00)",
            "libc.so.6 => /usr/lib/x86_64-linux-gnu/libc.so.6 (0x00007f01)",
            "libfoo.so => /opt/custom/libfoo.so (0x00007f02)",
            "libmissing.so => not found",
            "/lib64/ld-linux-x86-64.so.2 (0x00007f03)",
        ])
        all_libs, non_sys = qualify.parse_ldd_non_system(ldd_out)
        self.assertEqual(len(all_libs), 5)
        self.assertIn("/opt/custom/libfoo.so", non_sys)
        self.assertIn("libmissing.so (not found)", non_sys)
        self.assertEqual(len(non_sys), 2)

        # Path traversal under /usr/lib/../opt/ must NOT be treated as a system library
        _, trav_non_sys = qualify.parse_ldd_non_system("libevil.so => /usr/lib/../opt/libevil.so (0x00007f04)\n")
        self.assertEqual(len(trav_non_sys), 1, f"traversal lib bypassed system filter: {trav_non_sys}")

        dll_out = "\n".join([
            "  DLL Name: KERNEL32.dll",
            "  DLL Name: api-ms-win-crt-runtime-l1-1-0.dll",
            "  DLL Name: custom_plugin.dll",
        ])
        all_dlls, non_sys_dlls = qualify.parse_windows_non_system_dlls(dll_out)
        self.assertEqual(all_dlls, ["KERNEL32.dll", "api-ms-win-crt-runtime-l1-1-0.dll", "custom_plugin.dll"])
        self.assertEqual(non_sys_dlls, ["custom_plugin.dll"])

        dummy_checks = {
            "dist_unit_suite": {"ok": True},
            "failed_install_and_repair": {"ok": True},
            "disconnected_launch_hidden_libs": {"ok": True},
        }
        mac = qualify._host_receipt_metadata("macos-arm64", dummy_checks, True)
        self.assertEqual(mac["selected_path"], "native-macos-arm64 + CoreAudio/Metal/Chrome-WebGPU")
        lin = qualify._host_receipt_metadata("linux-x86_64-gnu", dummy_checks, True)
        self.assertIn("Vulkan", lin["selected_path"])
        win = qualify._host_receipt_metadata("windows-x86_64-msvc", dummy_checks, True)
        self.assertIn("D3D12", win["selected_path"])

    def test_q04_gui_walk_fails_closed_on_missing_crash_and_sigkill(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            self.assertFalse(gui_walk.run_app_walk(tmp / "nonexistent")["ok"])
            self.assertFalse(gui_walk.run_web_walk(html_path=tmp / "missing.html")["ok"])

            # Non-zero exit app must fail closed
            crash_sh = tmp / "crash.sh"
            crash_sh.write_text("#!/bin/sh\nexit 7\n", encoding="utf-8")
            crash_sh.chmod(crash_sh.stat().st_mode | stat.S_IXUSR)
            res_crash = gui_walk.run_app_walk(crash_sh, expect_exit=True)
            self.assertFalse(res_crash["ok"])
            self.assertEqual(res_crash["exit_code"], 7)

            # JS exception inside HTML must fail closed
            bad_html = tmp / "boom.html"
            bad_html.write_text("<!doctype html><script>throw new Error('q04-boom')</script>", encoding="utf-8")
            res_js = gui_walk.run_web_walk(html_path=bad_html)
            self.assertFalse(res_js["ok"])

            # Builtin web walk should pass cleanly with type->paste->save->close->reopen
            res_ok = gui_walk.run_web_walk()
            self.assertTrue(res_ok["ok"], f"builtin gui walk failed: {res_ok}")
            self.assertEqual(res_ok["steps"], ["type", "paste", "save", "close", "reopen"])


if __name__ == "__main__":
    unittest.main()
