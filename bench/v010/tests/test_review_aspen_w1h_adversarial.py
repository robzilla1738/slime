#!/usr/bin/env python3
"""Blind adversarial review tests for Wave 1H PR #574 (X03, Q08, Z04, Q05, X08)."""
from __future__ import annotations

import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[3]


def _load_module(name: str, path: Path):
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


class TestReviewAspenW1H(unittest.TestCase):
    def test_q08_parse_peak_rss_bytes(self) -> None:
        run_q08 = _load_module("w1h_run_q08", ROOT / "bench/v010/q08/run_q08.py")
        if sys.platform == "darwin":
            self.assertEqual(
                run_q08._parse_peak_rss_bytes("  3162112  maximum resident set size\n"),
                3162112,
            )
            self.assertIsNone(run_q08._parse_peak_rss_bytes("Maximum resident set size (kbytes): 100\n"))
        else:
            self.assertEqual(
                run_q08._parse_peak_rss_bytes("\tMaximum resident set size (kbytes): 4096\n"),
                4096 * 1024,
            )
        self.assertIsNone(run_q08._parse_peak_rss_bytes(""))
        self.assertIsNone(run_q08._parse_peak_rss_bytes("maximum resident set size: notanumber\n"))
        rc, out, _err, ms, rss = run_q08.run_timed(
            [sys.executable, "-c", "print('ok')"], ROOT, {"PATH": "/usr/bin:/bin"}
        )
        self.assertEqual(rc, 0)
        self.assertEqual(out.strip(), "ok")
        self.assertGreater(ms, 0.0)
        self.assertGreater(rss, 0)

    def test_q08_verify_dev_watch_must_fail_on_broken_slime(self) -> None:
        with tempfile.TemporaryDirectory(prefix="w1h_fake_watch_") as td:
            fake = Path(td) / "fake_slime"
            fake.write_text("#!/bin/sh\necho 'error: watch failed immediately'\nexit 2\n", encoding="utf-8")
            fake.chmod(0o755)
            proc = subprocess.run(
                [sys.executable, "-B", str(ROOT / "bench/v010/q08/verify_dev_watch.py"), "--slime", str(fake)],
                capture_output=True,
                text=True,
                timeout=20,
            )
            self.assertNotEqual(
                proc.returncode,
                0,
                f"verify_dev_watch.py falsely succeeded on failing slime binary: stdout={proc.stdout!r} stderr={proc.stderr!r}",
            )
            # Also reject a binary that exits 0 with bogus non-JSON output (never reloads).
            fake_noop = Path(td) / "fake_noop"
            fake_noop.write_text("#!/bin/sh\necho 'watch ok'\nsleep 2\nexit 0\n", encoding="utf-8")
            fake_noop.chmod(0o755)
            proc2 = subprocess.run(
                [sys.executable, "-B", str(ROOT / "bench/v010/q08/verify_dev_watch.py"), "--slime", str(fake_noop)],
                capture_output=True,
                text=True,
                timeout=20,
            )
            self.assertNotEqual(proc2.returncode, 0, f"verify_dev_watch.py falsely passed without reload events: {proc2.stdout!r}")

    def test_x03_rehearse_linux_deb_upgrade_modes(self) -> None:
        import io
        import tarfile

        di = _load_module("w1h_di", ROOT / "tools/dist/desktop_installers.py")

        def _ar_entry(name: str, data: bytes) -> bytes:
            hdr = f"{name:<16}{0:<12}{0:<6}{0:<6}{'100644':<8}{len(data):<10}`\n".encode("ascii")
            return hdr + data + (b"\n" if len(data) % 2 else b"")

        def _make_deb(path: Path, version: str, app_slug: str, script: bytes, extra_member: str | None = None) -> None:
            ctrl_buf = io.BytesIO()
            with tarfile.open(fileobj=ctrl_buf, mode="w:gz") as tf:
                body = f"Package: {app_slug}\nVersion: {version}\nArchitecture: amd64\n".encode("utf-8")
                ti = tarfile.TarInfo("control")
                ti.size = len(body)
                tf.addfile(ti, io.BytesIO(body))
            data_buf = io.BytesIO()
            with tarfile.open(fileobj=data_buf, mode="w:gz") as tf:
                ti = tarfile.TarInfo(f"usr/lib/{app_slug}/{app_slug}")
                ti.size = len(script)
                ti.mode = 0o755
                tf.addfile(ti, io.BytesIO(script))
                if extra_member is not None:
                    eb = b"escape"
                    eti = tarfile.TarInfo(extra_member)
                    eti.size = len(eb)
                    tf.addfile(eti, io.BytesIO(eb))
            raw = (
                b"!<arch>\n"
                + _ar_entry("debian-binary", b"2.0\n")
                + _ar_entry("control.tar.gz", ctrl_buf.getvalue())
                + _ar_entry("data.tar.gz", data_buf.getvalue())
            )
            path.write_bytes(raw)

        with tempfile.TemporaryDirectory(prefix="w1h_x03_") as td:
            root = Path(td)
            ok_exe = b"#!/bin/sh\nif [ \"$SLIME_GRANT_DESKTOP\" = \"0\" ]; then echo 'permission denied' >&2; exit 1; fi\nexit 0\n"
            deb_v1 = root / "sampleapp_0.1.0_amd64.deb"
            _make_deb(deb_v1, "0.1.0", "sampleapp", ok_exe)
            spec = di.AppSpec(
                key="sampleapp",
                source_rel="apps/sampleapp",
                name="Sample App",
                app_id="dev.slime.sampleapp",
                slug="sampleapp",
                categories="Utility;",
            )

            # Unsupplied upgrade_deb_path reports None (explicitly skipped, never silently copied).
            res_skip = di._rehearse_linux_deb(spec, deb_v1, root / "out_skip", upgrade_deb_path=None)
            self.assertIsNone(res_skip["upgrade_ok"], f"unsupplied upgrade deb should report None: {res_skip}")

            # Supplied missing upgrade_deb_path fails closed.
            res_missing = di._rehearse_linux_deb(
                spec, deb_v1, root / "out_missing", upgrade_deb_path=root / "missing_0.1.1.deb"
            )
            self.assertIs(res_missing["upgrade_ok"], False, f"missing supplied upgrade deb must fail: {res_missing}")

            # Supplied corrupt upgrade_deb_path fails closed.
            bad_deb = root / "corrupt_0.1.1.deb"
            bad_deb.write_bytes(b"not a valid ar archive")
            res_bad = di._rehearse_linux_deb(spec, deb_v1, root / "out_bad", upgrade_deb_path=bad_deb)
            self.assertIs(res_bad["upgrade_ok"], False, f"corrupt upgrade deb must fail: {res_bad}")

            # Path-traversal member inside upgrade .deb is rejected by tarfile filter="data".
            evil_deb = root / "evil_0.1.1.deb"
            _make_deb(evil_deb, "0.1.1", "sampleapp", ok_exe, extra_member="../escaped.txt")
            res_evil = di._rehearse_linux_deb(spec, deb_v1, root / "out_evil", upgrade_deb_path=evil_deb)
            self.assertIs(res_evil["upgrade_ok"], False, f"traversal upgrade deb must fail: {res_evil}")
            self.assertFalse((root / "out_evil/escaped.txt").exists())

            # Valid real 0.1.1 upgrade .deb passes.
            good_v2 = root / "sampleapp_0.1.1_amd64.deb"
            _make_deb(good_v2, "0.1.1", "sampleapp", ok_exe)
            res_ok = di._rehearse_linux_deb(spec, deb_v1, root / "out_ok", upgrade_deb_path=good_v2)
            self.assertIs(res_ok["upgrade_ok"], True, f"valid upgrade deb should pass: {res_ok}")

            src = (ROOT / "tools/dist/desktop_installers.py").read_text(encoding="utf-8")
            self.assertIn('p.name.endswith(".so") or ".so." in p.name', src)
            self.assertIn("--upgrade-deb", src)

    def test_q05_ci_yml_untouched_and_offline_help_reproducible(self) -> None:
        diff = subprocess.run(
            ["git", "diff", "origin/v0.1.0/integration...HEAD", "--", ".github/workflows/ci.yml"],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=True,
        )
        self.assertEqual(diff.stdout.strip(), "", ".github/workflows/ci.yml must stay untouched")
        help_chk = subprocess.run(
            [sys.executable, "-B", str(ROOT / "tools/q05/build_offline_help.py"), "--check"],
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=30,
        )
        self.assertEqual(help_chk.returncode, 0, help_chk.stdout + help_chk.stderr)
        self.assertIn("build_offline_help.py --check", (ROOT / "tools/ci.sh").read_text(encoding="utf-8"))

    def test_x08_tls_flag_fails_closed(self) -> None:
        main_src = (ROOT / "apps/slime_shop/product/src/main.slime").read_text(encoding="utf-8")
        self.assertIn('flag == "--tls"', main_src)
        self.assertIn("cfg.bad_arg = true", main_src)
        import os
        slime_env = os.environ.get("SLIME_BIN") or os.environ.get("SLIME")
        slime_bin = Path(slime_env) if slime_env else ROOT / "target/debug/slime"
        if not slime_bin.is_file():
            self.skipTest("slime binary missing")
        chk = subprocess.run(
            [str(slime_bin), "check", "--offline", str(ROOT / "apps/slime_shop/product")],
            cwd=ROOT / "apps/slime_shop/product",
            capture_output=True,
            text=True,
            timeout=60,
        )
        self.assertEqual(chk.returncode, 0, chk.stdout + chk.stderr)


if __name__ == "__main__":
    unittest.main()
