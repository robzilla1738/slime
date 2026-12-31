#!/usr/bin/env python3
"""Independent blind adversarial tests for X03 R2 (`tools/dist/desktop_installers.py`)."""

from __future__ import annotations

import os
import plistlib
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

DIST_DIR = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(DIST_DIR))

import desktop_installers as di  # noqa: E402
import test_x03_desktop_installers as tx  # noqa: E402


def _make_minimal_elf_with_debug() -> bytes:
    """Builds a minimal valid 64-bit LE ELF header carrying a `.debug_info` section name."""
    ehdr = bytearray(64)
    ehdr[0:4] = b"\x7fELF"
    ehdr[4] = 2  # ELFCLASS64
    ehdr[5] = 1  # ELFDATA2LSB
    ehdr[40:48] = (64).to_bytes(8, "little")  # e_shoff
    ehdr[58:60] = (64).to_bytes(2, "little")  # e_shentsize
    ehdr[60:62] = (2).to_bytes(2, "little")  # e_shnum
    ehdr[62:64] = (1).to_bytes(2, "little")  # e_shstrndx
    shstrtab = b"\x00.debug_info\x00.shstrtab\x00"
    shstr_off = 64 + 128
    sh0 = bytearray(64)
    sh0[0:4] = (1).to_bytes(4, "little")  # .debug_info
    sh1 = bytearray(64)
    sh1[0:4] = (13).to_bytes(4, "little")  # .shstrtab
    sh1[24:32] = shstr_off.to_bytes(8, "little")
    sh1[32:40] = len(shstrtab).to_bytes(8, "little")
    return bytes(ehdr + sh0 + sh1 + shstrtab)


class X03ReviewAdversarialTests(unittest.TestCase):
    def test_semver_ordering_and_anti_downgrade(self) -> None:
        self.assertEqual(di.compare_versions("1.0.0", "1.0.0-alpha"), 1)
        self.assertEqual(di.compare_versions("1.0.0", "1.0"), 0)
        self.assertEqual(di.compare_versions("1.0.0-alpha.1", "1.0.0-alpha.2"), -1)
        self.assertEqual(di.compare_versions("1.0.0-1", "1.0.0-alpha"), -1)
        self.assertEqual(di.compare_versions("1.0.0+build.1", "1.0.0+build.2"), 0)
        ok, msg = di.check_update_transition("dev.slime.notes", "1.0.0", "dev.slime.notes", "1.0.0-alpha")
        self.assertFalse(ok, msg)
        ok_eq, msg_eq = di.check_update_transition("dev.slime.notes", "1.0.0", "dev.slime.notes", "1.0")
        self.assertTrue(ok_eq, msg_eq)
        self.assertIn("reinstall", msg_eq)
        with self.assertRaises(ValueError):
            di.parse_semver("1.0.0-")

    def test_sanitize_state_id_collision_resistance(self) -> None:
        long_a = "dev.slime." + ("a" * 40) + ".notes"
        long_b = "dev.slime." + ("a" * 40) + ".dispatch"
        sa, sb = di.sanitize_state_id(long_a), di.sanitize_state_id(long_b)
        self.assertNotEqual(sa, sb)
        self.assertLessEqual(len(sa), 48)
        self.assertLessEqual(len(sb), 48)
        self.assertNotEqual(di.sanitize_state_id("dev slime notes"), di.sanitize_state_id("dev_slime_notes"))

    def test_write_sha256sums_rejects_outside_paths(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            out = root / "out"
            out.mkdir()
            ext = root / "outside.dmg"
            ext.write_bytes(b"outside")
            with self.assertRaises(ValueError):
                di.write_sha256sums(out, [ext])

    def test_host_path_scanner_flags_local_and_ignores_upstream_runner(self) -> None:
        self.assertEqual(di.ensure_no_host_paths_bytes(b"/Users/runner/.cargo/registry/accesskit"), [])
        for bad in (b"/Users/alice/dev", b"/home/bob/build", b"C:\\Users\\carol\\slime", b"/private/var/folders/x"):
            self.assertTrue(di.ensure_no_host_paths_bytes(bad), bad)

    def test_verify_deb_fails_closed_on_wrong_id_nonexec_dwarf_and_host_paths(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            desktop = b"[Desktop Entry]\nType=Application\nExec=env SLIME_DESKTOP_PROMPT=1 /usr/bin/notes\n"

            def build(ctrl: bytes, bin_bytes: bytes, bin_mode: int, extra_lib: bytes | None = None) -> Path:
                p = root / f"case_{abs(hash((ctrl, bin_mode, len(bin_bytes), bool(extra_lib))))}.deb"
                data = [
                    ("./usr/bin/notes", bin_bytes, bin_mode),
                    ("./usr/lib/notes/libSDL3_ttf.so.0", b"ttf", 0o644),
                    ("./usr/lib/notes/libharfbuzz.so.0", extra_lib if extra_lib is not None else b"hb", 0o644),
                    ("./usr/share/applications/dev.slime.notes.desktop", desktop, 0o644),
                    ("./usr/share/icons/hicolor/256x256/apps/notes.png", b"\x89PNG\r\n\x1a\n", 0o644),
                    ("./usr/share/doc/notes/copyright", b"MIT\n", 0o644),
                ]
                p.write_bytes(
                    b"!<arch>\n"
                    + tx._ar_member("debian-binary", b"2.0\n")
                    + tx._ar_member("control.tar.gz", tx._tar_gz([("./control", ctrl, 0o644)]))
                    + tx._ar_member("data.tar.gz", tx._tar_gz(data))
                )
                return p

            wrong_id = build(b"Package: notes\nVersion: 0.1.0\nX-Slime-App-Id: dev.slime.dispatch\n", b"#!/bin/sh\n", 0o755)
            r_id = di.verify_deb(wrong_id, "dev.slime.notes", "notes", "0.1.0")
            self.assertFalse(r_id["ok"], r_id)
            self.assertFalse(r_id["has_app_id_header"])

            non_exec = build(b"Package: notes\nVersion: 0.1.0\nX-Slime-App-Id: dev.slime.notes\n", b"#!/bin/sh\n", 0o644)
            r_mode = di.verify_deb(non_exec, "dev.slime.notes", "notes", "0.1.0")
            self.assertFalse(r_mode["ok"], r_mode)

            dwarf_deb = build(
                b"Package: notes\nVersion: 0.1.0\nX-Slime-App-Id: dev.slime.notes\n",
                b"#!/bin/sh\n",
                0o755,
                extra_lib=_make_minimal_elf_with_debug(),
            )
            r_dwarf = di.verify_deb(dwarf_deb, "dev.slime.notes", "notes", "0.1.0")
            self.assertFalse(r_dwarf["ok"], r_dwarf)
            self.assertTrue(any(".debug_" in e for e in r_dwarf["errors"]), r_dwarf)

            leak_deb = build(
                b"Package: notes\nVersion: 0.1.0\nX-Slime-App-Id: dev.slime.notes\n",
                b"#!/bin/sh\n# /Users/alice/secret\n",
                0o755,
            )
            r_leak = di.verify_deb(leak_deb, "dev.slime.notes", "notes", "0.1.0")
            self.assertFalse(r_leak["ok"], r_leak)
            self.assertTrue(any("host path leak" in e for e in r_leak["errors"]), r_leak)

    def test_verify_appdir_fails_closed_on_perms_identity_dwarf_and_needed_closure(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            ad = Path(td) / "notes.AppDir"
            (ad / "usr/bin").mkdir(parents=True)
            (ad / "usr/lib").mkdir(parents=True)
            (ad / "usr/share/doc/notes").mkdir(parents=True)
            (ad / "AppRun").write_text("#!/bin/sh\nSLIME_DESKTOP_PROMPT=1\n", encoding="utf-8")
            os.chmod(ad / "AppRun", 0o644)
            (ad / "dev.slime.notes.desktop").write_text("[Desktop Entry]\n", encoding="utf-8")
            (ad / "notes.png").write_bytes(b"\x89PNG\r\n\x1a\n")
            (ad / "usr/bin/notes").write_bytes(_make_minimal_elf_with_debug() + b"/home/bob/leak")
            os.chmod(ad / "usr/bin/notes", 0o644)
            (ad / "usr/share/doc/notes/copyright").write_text("MIT\n", encoding="utf-8")
            res = di.verify_appdir(ad, "dev.slime.notes", "notes")
            self.assertFalse(res["ok"], res)
            joined = "\n".join(res["errors"])
            for needle in ("AppRun is not executable", "SLIME_DESKTOP_APP_ID", "X-Slime-App-Id", "StartupWMClass", "not executable", ".debug_", "host path leak"):
                self.assertIn(needle, joined)

        issues = di.check_linux_dep_closure(
            {"libSDL3_ttf.so.0", "libharfbuzz.so.0"},
            {"libharfbuzz.so.0": ["libfreetype.so.6", "libc.so.6"]},
        )
        self.assertTrue(any("libfreetype.so.6" in i for i in issues), issues)

    def test_verify_macos_app_rejects_missing_state_id_and_empty_dsym(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            app = root / "Notes.app"
            (app / "Contents/MacOS").mkdir(parents=True)
            (app / "Contents/Resources").mkdir(parents=True)
            (app / "Contents/MacOS/notes").write_bytes(b"bin")
            with (app / "Contents/Info.plist").open("wb") as fh:
                plistlib.dump(
                    {
                        "CFBundleIdentifier": "dev.slime.notes",
                        "CFBundleExecutable": "notes",
                        "LSEnvironment": {"SLIME_DESKTOP_PROMPT": "1"},
                    },
                    fh,
                )
            empty_dsym = root / "notes.app.dSYM"
            (empty_dsym / "Contents/Resources/DWARF").mkdir(parents=True)
            res = di.verify_macos_app(app, "dev.slime.notes", "notes", empty_dsym)
            self.assertFalse(res["ok"], res)
            joined = "\n".join(res["errors"])
            self.assertIn("SLIME_DESKTOP_APP_ID", joined)
            self.assertIn("DWARF", joined)

    def test_cli_rejects_mutually_exclusive_symbol_flags(self) -> None:
        proc = subprocess.run(
            [
                sys.executable,
                "-B",
                str(DIST_DIR / "desktop_installers.py"),
                "package",
                "--slime",
                "slime",
                "--out",
                "/tmp/unused",
                "--debug-symbols",
                "--no-strip",
            ],
            capture_output=True,
            text=True,
        )
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn("not allowed with", proc.stderr)


if __name__ == "__main__":
    unittest.main()
