"""TDD regression proofs for X03/Q09 dist closures in tools/dist/desktop_installers.py."""

from __future__ import annotations

import gzip
import io
import lzma
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

DIST_DIR = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(DIST_DIR))
import desktop_installers as di  # noqa: E402


def _compress_tar(entries: list[tuple[str, bytes, int]], codec: str) -> bytes:
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w:") as tf:
        for name, payload, mode in entries:
            info = tarfile.TarInfo(name=name)
            info.size = len(payload)
            info.mode = mode
            info.mtime = 0
            info.uid = 0
            info.gid = 0
            tf.addfile(info, io.BytesIO(payload))
    data = raw.getvalue()
    if codec == "gz":
        return gzip.compress(data, mtime=0)
    if codec == "xz":
        return lzma.compress(data)
    if codec == "zst":
        try:
            from compression import zstd as _stdlib_zstd  # type: ignore[import-not-found]
        except ImportError:
            _stdlib_zstd = None
        if _stdlib_zstd is not None:
            return _stdlib_zstd.compress(data)
        if shutil.which("zstd"):
            return subprocess.run(["zstd", "-q", "-c"], input=data, capture_output=True, check=True).stdout
        raise unittest.SkipTest("zstd compressor unavailable")
    if codec == "bz2":
        import bz2
        return bz2.compress(data)
    raise ValueError(f"unknown codec: {codec}")


def _build_ar_deb(
    path: Path,
    control_text: str,
    data_entries: list[tuple[str, bytes, int]],
    codec: str = "gz",
) -> None:
    members = [
        (b"debian-binary", b"2.0\n"),
        (f"control.tar.{codec}".encode("ascii"), _compress_tar([("./control", control_text.encode("utf-8"), 0o644)], codec)),
        (f"data.tar.{codec}".encode("ascii"), _compress_tar(data_entries, codec)),
    ]
    out = io.BytesIO()
    out.write(b"!<arch>\n")
    for name, body in members:
        hdr = f"{name.decode():<16}{0:<12}{0:<6}{0:<6}{0o100644:<8o}{len(body):<10}`\n".encode("ascii")
        out.write(hdr)
        out.write(body)
        if len(body) % 2 == 1:
            out.write(b"\n")
    path.write_bytes(out.getvalue())


class TestHeliumDistClosures(unittest.TestCase):
    def test_rehearse_linux_deb_blocks_tar_path_traversal(self) -> None:
        with tempfile.TemporaryDirectory(prefix="slime_x03_trav_") as td:
            root = Path(td)
            deb = root / "evil_0.1.0_amd64.deb"
            escaped = root / "rehearse" / "escaped.txt"
            script = b"#!/bin/sh\nif [ \"$SLIME_GRANT_DESKTOP\" = \"0\" ]; then echo permission denied >&2; exit 1; fi\nexit 0\n"
            _build_ar_deb(
                deb,
                "Package: notes\nVersion: 0.1.0\nArchitecture: amd64\nX-Slime-App-Id: dev.slime.notes\n",
                [
                    ("./usr/bin/notes", script, 0o755),
                    ("./usr/lib/notes/notes", script, 0o755),
                    ("../escaped.txt", b"pwned", 0o644),
                ],
            )
            with self.assertRaises(Exception):
                di._rehearse_linux_deb(di.APPS["notes"], deb, root / "rehearse")
            self.assertFalse(escaped.exists(), "tar path traversal escaped install_root")

    def test_rehearse_linux_deb_upgrade_uses_new_lib_dir(self) -> None:
        if sys.platform != "linux":
            self.skipTest("Linux ELF DT_NEEDED upgrade probe runs on Linux")
        with tempfile.TemporaryDirectory(prefix="slime_x03_up_") as td:
            root = Path(td)
            src_c = root / "libver.c"
            main_c = root / "main.c"
            v1_lib = root / "v1" / "libver.so.1"
            v2_lib = root / "v2" / "libver.so.1"
            v1_lib.parent.mkdir()
            v2_lib.parent.mkdir()
            v1_bin = root / "v1" / "notes"
            v2_bin = root / "v2" / "notes"
            src_c.write_text("int slime_probe_ver(void) { return VER_NUM; }\n", encoding="utf-8")
            main_c.write_text(
                '#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n'
                'extern int slime_probe_ver(void);\n'
                'int main(void) {\n'
                '  const char *g = getenv("SLIME_GRANT_DESKTOP");\n'
                '  if (g && strcmp(g, "0") == 0) { fputs("permission denied\\n", stderr); return 1; }\n'
                '  return slime_probe_ver() == EXPECTED_VER ? 0 : 7;\n'
                '}\n',
                encoding="utf-8",
            )
            cc = "clang"
            subprocess.run([cc, "-shared", "-fPIC", "-Wl,-soname,libver.so.1", "-DVER_NUM=1", str(src_c), "-o", str(v1_lib)], check=True)
            subprocess.run([cc, "-shared", "-fPIC", "-Wl,-soname,libver.so.1", "-DVER_NUM=2", str(src_c), "-o", str(v2_lib)], check=True)
            subprocess.run([cc, "-DEXPECTED_VER=1", str(main_c), "-L", str(v1_lib.parent), str(v1_lib), "-o", str(v1_bin)], check=True)
            subprocess.run([cc, "-DEXPECTED_VER=2", str(main_c), "-L", str(v2_lib.parent), str(v2_lib), "-o", str(v2_bin)], check=True)
            deb1 = root / "notes_0.1.0_amd64.deb"
            deb2 = root / "notes_0.1.1_amd64.deb"
            _build_ar_deb(
                deb1,
                "Package: notes\nVersion: 0.1.0\nArchitecture: amd64\nX-Slime-App-Id: dev.slime.notes\n",
                [
                    ("./usr/lib/notes/notes", v1_bin.read_bytes(), 0o755),
                    ("./usr/lib/notes/libver.so.1", v1_lib.read_bytes(), 0o755),
                ],
            )
            _build_ar_deb(
                deb2,
                "Package: notes\nVersion: 0.1.1\nArchitecture: amd64\nX-Slime-App-Id: dev.slime.notes\n",
                [
                    ("./usr/lib/notes/notes", v2_bin.read_bytes(), 0o755),
                    ("./usr/lib/notes/libver.so.1", v2_lib.read_bytes(), 0o755),
                ],
            )
            res = di._rehearse_linux_deb(di.APPS["notes"], deb1, root / "rehearse", upgrade_deb_path=deb2)
            self.assertTrue(res["offline_restart_ok"], res)
            self.assertTrue(res["permission_revocation_ok"], res)
            self.assertTrue(res["upgrade_ok"], f"upgrade loaded stale 0.1.0 libver.so.1 instead of 0.1.1: {res}")
            self.assertTrue(res["rollback_ok"], res)
            self.assertTrue(res["uninstall_ok"], res)
            self.assertTrue(res["user_docs_intact"], res)

    def test_so_syms_archive_is_deterministic_helper_used(self) -> None:
        src = (DIST_DIR / "desktop_installers.py").read_text(encoding="utf-8")
        # Linux companion symbol archive must reuse deterministic tar/gzip packing instead of raw tarfile.open("w:gz").
        self.assertFalse(
            'tarfile.open(tar_out, "w:gz")' in src,
            "non-deterministic tarfile.open(tar_out, 'w:gz') found in desktop_installers.py",
        )
        self.assertIn(
            "dt.extractall(install_root, filter=\"data\")",
            src,
            "install_root tar extraction must explicitly pass filter='data' for Python <3.14",
        )

    def test_deterministic_tar_gz_matches_across_mtimes(self) -> None:
        with tempfile.TemporaryDirectory(prefix="slime_x03_det_") as td:
            d = Path(td)
            s = d / "syms"
            s.mkdir()
            f = s / "libdemo.debug"
            f.write_bytes(b"symbytes")
            os.utime(f, (1000, 1000))
            a1 = d / "a1.tar.gz"
            di._write_deterministic_tar_gz(s, a1)
            os.utime(f, (999999, 999999))
            a2 = d / "a2.tar.gz"
            di._write_deterministic_tar_gz(s, a2)
            self.assertEqual(a1.read_bytes(), a2.read_bytes())

    def test_verify_and_rehearse_deb_accept_xz_and_zst_and_reject_bz2(self) -> None:
        ctrl = (
            "Package: notes\nVersion: 0.1.0\nArchitecture: amd64\n"
            "X-Slime-App-Id: dev.slime.notes\n"
        )
        desktop = (
            "[Desktop Entry]\nName=Notes\n"
            "Exec=env SLIME_DESKTOP_PROMPT=1 SLIME_DESKTOP_APP_ID=dev-slime-notes /usr/bin/notes\n"
        ).encode("utf-8")
        script = (
            b"#!/bin/sh\n"
            b"if [ \"$SLIME_GRANT_DESKTOP\" = \"0\" ]; then echo permission denied >&2; exit 1; fi\n"
            b"exit 0\n"
        )
        entries = [
            ("./usr/bin/notes", script, 0o755),
            ("./usr/share/applications/dev.slime.notes.desktop", desktop, 0o644),
            ("./usr/share/doc/notes/copyright", b"MIT OR Apache-2.0\n", 0o644),
            ("./usr/share/icons/hicolor/256x256/apps/notes.png", b"\x89PNG\r\n\x1a\n", 0o644),
        ]
        with tempfile.TemporaryDirectory(prefix="slime_x03_codec_") as td:
            root = Path(td)
            codecs = ["xz"]
            has_zstd = shutil.which("zstd") is not None
            if not has_zstd:
                try:
                    import compression.zstd  # type: ignore[import-not-found]  # noqa: F401
                    has_zstd = True
                except ImportError:
                    pass
            if has_zstd:
                codecs.append("zst")
            for codec in codecs:
                deb = root / f"notes_0.1.0_{codec}.deb"
                _build_ar_deb(deb, ctrl, entries, codec=codec)
                res = di.verify_deb(deb, "dev.slime.notes", "notes", "0.1.0")
                self.assertTrue(res["ok"], f"{codec} verify_deb failed: {res}")
                reh = di._rehearse_linux_deb(di.APPS["notes"], deb, root / f"reh_{codec}")
                self.assertTrue(reh["offline_restart_ok"], reh)
                self.assertTrue(reh["permission_revocation_ok"], reh)
            bad = root / "notes_0.1.0_bz2.deb"
            _build_ar_deb(bad, ctrl, entries, codec="bz2")
            bad_res = di.verify_deb(bad, "dev.slime.notes", "notes", "0.1.0")
            self.assertFalse(bad_res["ok"], f"bz2 deb unexpectedly accepted: {bad_res}")
            self.assertTrue(any("unexpected ar members" in e for e in bad_res["errors"]), bad_res)


if __name__ == "__main__":
    unittest.main()
