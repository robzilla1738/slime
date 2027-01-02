#!/usr/bin/env python3
"""Unit and adversarial tests for X03 desktop installer tooling (`desktop_installers.py`)."""

from __future__ import annotations

import gzip
import hashlib
import io
import os
import plistlib
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from pathlib import Path

DIST_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(DIST_DIR))

import desktop_installers as di  # noqa: E402


def _ar_member(name: str, data: bytes) -> bytes:
    hdr = f"{name:<16}{0:<12}{0:<6}{0:<6}{100644:<8}{len(data):<10}`\n".encode("ascii")
    pad = b"\n" if len(data) % 2 else b""
    return hdr + data + pad


def _tar_gz(entries: list[tuple[str, bytes, int]]) -> bytes:
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w:") as tf:
        for name, data, mode in entries:
            info = tarfile.TarInfo(name=name)
            info.size = len(data)
            info.mode = mode
            tf.addfile(info, io.BytesIO(data))
    return gzip.compress(raw.getvalue(), mtime=0)


def _write_fake_deb(
    path: Path,
    slug: str = "notes",
    app_id: str = "dev.slime.notes",
    version: str = "0.1.0",
    extra_data: list[tuple[str, bytes, int]] | None = None,
    include_copyright: bool = True,
    include_harfbuzz: bool = True,
) -> None:
    ctrl = (
        f"Package: {slug}\n"
        f"Version: {version}\n"
        f"X-Slime-App-Id: {app_id}\n"
        "Architecture: amd64\n"
    ).encode("utf-8")
    desktop = (
        "[Desktop Entry]\n"
        "Type=Application\n"
        f"Exec=env SLIME_DESKTOP_PROMPT=1 SLIME_DESKTOP_APP_ID={di.sanitize_state_id(app_id)} /usr/bin/{slug}\n"
    ).encode("utf-8")
    data_entries = [
        (f"./usr/bin/{slug}", b"#!/bin/sh\nexit 0\n", 0o755),
        (f"./usr/lib/{slug}/libSDL3.so.0", b"sdl3", 0o644),
        (f"./usr/lib/{slug}/libSDL3_ttf.so.0", b"ttf", 0o644),
        (f"./usr/share/applications/{app_id}.desktop", desktop, 0o644),
        (f"./usr/share/icons/hicolor/256x256/apps/{slug}.png", b"\x89PNG\r\n\x1a\n", 0o644),
    ]
    if include_harfbuzz:
        data_entries.append((f"./usr/lib/{slug}/libharfbuzz.so.0", b"hb", 0o644))
    if include_copyright:
        data_entries.append((f"./usr/share/doc/{slug}/copyright", b"MIT License\n", 0o644))
    if extra_data:
        data_entries.extend(extra_data)
    deb = b"!<arch>\n" + _ar_member("debian-binary", b"2.0\n") + _ar_member(
        "control.tar.gz", _tar_gz([("./control", ctrl, 0o644)])
    ) + _ar_member("data.tar.gz", _tar_gz(data_entries))
    path.write_bytes(deb)


class X03DesktopInstallersTests(unittest.TestCase):
    def test_state_id_keeps_notes_and_dispatch_isolated(self) -> None:
        notes_id = di.sanitize_state_id("dev.slime.notes")
        dispatch_id = di.sanitize_state_id("dev.slime.dispatch")
        self.assertEqual(notes_id, "dev-slime-notes")
        self.assertEqual(dispatch_id, "dev-slime-dispatch")
        self.assertNotEqual(notes_id, dispatch_id)
        self.assertNotEqual(notes_id, di.sanitize_state_id("dev-slime-notes"))
        self.assertNotEqual(notes_id, di.sanitize_state_id("dev.slime-notes"))
        long_a = f"dev.slime.{'a' * 40}.notes"
        long_b = f"dev.slime.{'a' * 40}.dispatch"
        sa, sb = di.sanitize_state_id(long_a), di.sanitize_state_id(long_b)
        self.assertNotEqual(sa, sb)
        self.assertLessEqual(len(sa), 48)
        self.assertLessEqual(len(sb), 48)

    def test_deb_verifier_accepts_complete_and_rejects_missing_harfbuzz_debug_and_notice(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            good = root / "notes_0.1.0_amd64.deb"
            _write_fake_deb(good)
            res = di.verify_deb(good, "dev.slime.notes", "notes", "0.1.0")
            self.assertTrue(res["ok"], res)
            self.assertTrue(res["has_app_id_header"])

            no_hb = root / "no_hb.deb"
            _write_fake_deb(no_hb, include_harfbuzz=False)
            res_hb = di.verify_deb(no_hb, "dev.slime.notes", "notes", "0.1.0")
            self.assertFalse(res_hb["ok"])
            self.assertTrue(any("libharfbuzz" in e for e in res_hb["errors"]), res_hb)

            leaked = root / "leaked.deb"
            _write_fake_deb(leaked, extra_data=[("./usr/lib/notes/notes.debug", b"DWARF", 0o644)])
            res_dbg = di.verify_deb(leaked, "dev.slime.notes", "notes", "0.1.0")
            self.assertFalse(res_dbg["ok"])
            self.assertTrue(any("debug payload leaked" in e for e in res_dbg["errors"]), res_dbg)

            no_lic = root / "no_lic.deb"
            _write_fake_deb(no_lic, include_copyright=False)
            res_lic = di.verify_deb(no_lic, "dev.slime.notes", "notes", "0.1.0")
            self.assertFalse(res_lic["ok"])
            self.assertTrue(any("copyright" in e for e in res_lic["errors"]), res_lic)

            wrong_id = root / "wrong_id.deb"
            _write_fake_deb(wrong_id, app_id="dev.slime.dispatch")
            res_id = di.verify_deb(wrong_id, "dev.slime.notes", "notes", "0.1.0")
            self.assertFalse(res_id["ok"])
            self.assertTrue(any("X-Slime-App-Id" in e for e in res_id["errors"]), res_id)

            bad_mode = root / "non_exec.deb"
            _write_fake_deb(bad_mode)
            members = di.parse_ar_members(bad_mode)
            raw_data = io.BytesIO()
            with tarfile.open(fileobj=io.BytesIO(gzip.decompress(members[2][1])), mode="r:") as old_dt:
                with tarfile.open(fileobj=raw_data, mode="w:") as new_dt:
                    for info in old_dt.getmembers():
                        payload = old_dt.extractfile(info).read() if info.isfile() else b""
                        if info.name.lstrip("./") == "usr/bin/notes":
                            info.mode = 0o644
                        new_dt.addfile(info, io.BytesIO(payload))
            bad_mode.write_bytes(
                b"!<arch>\n"
                + _ar_member("debian-binary", members[0][1])
                + _ar_member("control.tar.gz", members[1][1])
                + _ar_member("data.tar.gz", gzip.compress(raw_data.getvalue(), mtime=0))
            )
            res_mode = di.verify_deb(bad_mode, "dev.slime.notes", "notes", "0.1.0")
            self.assertFalse(res_mode["ok"])
            self.assertTrue(any("not executable" in e for e in res_mode["errors"]), res_mode)

            # Reject .deb whose .desktop file omits SLIME_DESKTOP_APP_ID.
            no_app_id = root / "no_app_id.deb"
            ctrl_ok = b"Package: notes\nVersion: 0.1.0\nX-Slime-App-Id: dev.slime.notes\nArchitecture: amd64\n"
            dt_no_id = b"[Desktop Entry]\nType=Application\nExec=env SLIME_DESKTOP_PROMPT=1 /usr/bin/notes\n"
            no_app_id.write_bytes(
                b"!<arch>\n"
                + _ar_member("debian-binary", b"2.0\n")
                + _ar_member("control.tar.gz", _tar_gz([("./control", ctrl_ok, 0o644)]))
                + _ar_member("data.tar.gz", _tar_gz([
                    ("./usr/bin/notes", b"#!/bin/sh\nexit 0\n", 0o755),
                    ("./usr/lib/notes/libSDL3_ttf.so.0", b"ttf", 0o644),
                    ("./usr/lib/notes/libharfbuzz.so.0", b"hb", 0o644),
                    ("./usr/share/applications/dev.slime.notes.desktop", dt_no_id, 0o644),
                    ("./usr/share/icons/hicolor/256x256/apps/notes.png", b"\x89PNG\r\n\x1a\n", 0o644),
                    ("./usr/share/doc/notes/copyright", b"MIT\n", 0o644),
                ]))
            )
            res_noid = di.verify_deb(no_app_id, "dev.slime.notes", "notes", "0.1.0")
            self.assertFalse(res_noid["ok"])
            self.assertTrue(any("SLIME_DESKTOP_APP_ID" in e for e in res_noid["errors"]), res_noid)

            # System lib prefix parity accepts standard Linux system libs while still failing missing HarfBuzz.
            self.assertEqual(
                di.check_linux_dep_closure(
                    {"libSDL3_ttf.so.0", "libharfbuzz.so.0"},
                    {"notes": ["ld-musl-x86_64.so.1", "libresolv.so.2", "libXrender.so.1", "libsystemd.so.0"]},
                ),
                [],
            )

    def test_upgrade_anti_downgrade_and_identity_guards(self) -> None:
        ok, msg = di.check_update_transition("dev.slime.notes", "0.1.0", "dev.slime.notes", "0.1.1")
        self.assertTrue(ok)
        self.assertIn("upgrade", msg)

        ok_down, msg_down = di.check_update_transition("dev.slime.notes", "0.1.1", "dev.slime.notes", "0.1.0")
        self.assertFalse(ok_down)
        self.assertIn("downgrade", msg_down)

        ok_rb, msg_rb = di.check_update_transition(
            "dev.slime.notes", "0.1.1", "dev.slime.notes", "0.1.0", allow_rollback=True
        )
        self.assertTrue(ok_rb)
        self.assertIn("rollback", msg_rb)

        ok_id, msg_id = di.check_update_transition("dev.slime.notes", "0.1.0", "dev.slime.dispatch", "0.1.1")
        self.assertFalse(ok_id)
        self.assertIn("identity mismatch", msg_id)

        ok_pre, msg_pre = di.check_update_transition("dev.slime.notes", "1.0.0", "dev.slime.notes", "1.0.0-alpha")
        self.assertFalse(ok_pre)
        self.assertIn("downgrade", msg_pre)

        ok_eq, msg_eq = di.check_update_transition("dev.slime.notes", "1.0.0", "dev.slime.notes", "1.0")
        self.assertTrue(ok_eq)
        self.assertIn("reinstall", msg_eq)

        ok_alpha, msg_alpha = di.check_update_transition("dev.slime.notes", "1.0.0-alpha.1", "dev.slime.notes", "1.0.0-alpha.2")
        self.assertTrue(ok_alpha)
        self.assertIn("upgrade", msg_alpha)

    def test_byte_breakdown_conservation_and_sha256_tamper_detection(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            app = root / "Notes.app"
            (app / "Contents/MacOS").mkdir(parents=True)
            (app / "Contents/Frameworks").mkdir(parents=True)
            (app / "Contents/Resources").mkdir(parents=True)
            (app / "Contents/MacOS/notes").write_bytes(b"A" * 1000)
            (app / "Contents/Frameworks/libSDL3.0.dylib").write_bytes(b"B" * 2000)
            (app / "Contents/Resources/notes.icns").write_bytes(b"C" * 500)
            (app / "Contents/Info.plist").write_bytes(b"D" * 250)
            parts = di.classify_installed_tree(app, "notes")
            rep = di.make_byte_report(parts, compressed_bytes=1200, debug_bytes=4000)
            self.assertEqual(rep["app_binary_bytes"], 1000)
            self.assertEqual(rep["library_bytes"], 2000)
            self.assertEqual(rep["resource_bytes"], 500)
            self.assertEqual(rep["metadata_bytes"], 250)
            self.assertEqual(rep["installed_bytes"], 3750)
            self.assertEqual(rep["debug_bytes"], 4000)
            self.assertTrue(rep["under_5mb_installed"])

            art_dir = root / "notes"
            art_dir.mkdir()
            art = art_dir / "notes-0.1.0.dmg"
            art.write_bytes(b"payload")
            sums = di.write_sha256sums(root, [art])
            self.assertIn("  notes/notes-0.1.0.dmg\n", sums.read_text(encoding="utf-8"))
            self.assertEqual(di.verify_sha256sums(sums), [])
            art.write_bytes(b"tampered")
            errs = di.verify_sha256sums(sums)
            self.assertTrue(any("SHA-256 mismatch" in e for e in errs), errs)

            bad_sums = root / "BAD_SUMS"
            bad_sums.write_text("0" * 64 + "  ../escape.dmg\n" + "0" * 64 + "  /etc/passwd\n", encoding="utf-8")
            bad_errs = di.verify_sha256sums(bad_sums)
            self.assertEqual(len(bad_errs), 2, bad_errs)

            outside = root / "outside.dmg"
            outside.write_bytes(b"outside")
            with self.assertRaises(ValueError):
                di.write_sha256sums(art_dir, [outside])

    def test_appdir_checks_missing_harfbuzz_and_notices(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            ad = Path(td) / "notes.AppDir"
            (ad / "usr/bin").mkdir(parents=True)
            (ad / "usr/lib").mkdir(parents=True)
            (ad / "usr/share/doc/notes").mkdir(parents=True)
            (ad / "AppRun").write_text('#!/bin/sh\nexport SLIME_DESKTOP_PROMPT=1\nexport SLIME_DESKTOP_APP_ID="dev-slime-notes"\n', encoding="utf-8")
            os.chmod(ad / "AppRun", 0o755)
            (ad / "dev.slime.notes.desktop").write_text("[Desktop Entry]\nX-Slime-App-Id=dev.slime.notes\nStartupWMClass=notes\n", encoding="utf-8")
            (ad / "notes.png").write_bytes(b"\x89PNG\r\n\x1a\n")
            (ad / "usr/bin/notes").write_bytes(b"bin")
            os.chmod(ad / "usr/bin/notes", 0o755)
            (ad / "usr/lib/libSDL3_ttf.so.0").write_bytes(b"ttf")
            (ad / "usr/share/doc/notes/copyright").write_text("MIT\n", encoding="utf-8")
            bad = di.verify_appdir(ad, "dev.slime.notes", "notes")
            self.assertFalse(bad["ok"])
            self.assertTrue(any("libharfbuzz" in e for e in bad["errors"]), bad)

            (ad / "usr/lib/libharfbuzz.so.0").write_bytes(b"hb")
            good = di.verify_appdir(ad, "dev.slime.notes", "notes")
            self.assertTrue(good["ok"], good)

            # Fail closed on non-exec AppRun and local host path leak.
            os.chmod(ad / "AppRun", 0o644)
            bad_exec = di.verify_appdir(ad, "dev.slime.notes", "notes")
            self.assertFalse(bad_exec["ok"])
            self.assertTrue(any("AppRun is not executable" in e for e in bad_exec["errors"]), bad_exec)
            os.chmod(ad / "AppRun", 0o755)
            (ad / "usr/bin/notes").write_bytes(b"bin /Users/alice/secret")
            bad_leak = di.verify_appdir(ad, "dev.slime.notes", "notes")
            self.assertFalse(bad_leak["ok"])
            self.assertTrue(any("host path leak" in e for e in bad_leak["errors"]), bad_leak)

    def test_deterministic_symbols_archive_and_optional_ed25519(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            sym = root / "notes.app.dSYM"
            (sym / "Contents/Resources/DWARF").mkdir(parents=True)
            (sym / "Contents/Resources/DWARF/notes").write_bytes(b"DWARF" * 100)
            a1 = root / "s1.tar.gz"
            a2 = root / "s2.tar.gz"
            sz1, sha1 = di._write_deterministic_tar_gz(sym, a1)
            sz2, _ = di._write_deterministic_tar_gz(sym, a2)
            self.assertEqual(sz1, sz2)
            self.assertEqual(a1.read_bytes(), a2.read_bytes())
            self.assertTrue(sha1.read_text(encoding="utf-8").startswith(hashlib.sha256(a1.read_bytes()).hexdigest()))

            if shutil.which("openssl"):
                key = root / "ed25519.pem"
                gen = subprocess.run(
                    ["openssl", "genpkey", "-algorithm", "ED25519", "-out", str(key)],
                    capture_output=True,
                )
                if gen.returncode == 0:
                    manifest = root / "manifest.json"
                    manifest.write_text('{"version":"0.1.0"}\n', encoding="utf-8")
                    sig, ok = di._openssl_sign_and_verify_ed25519(manifest, key)
                    self.assertTrue(ok)
                    pub = Path(f"{manifest}.pub.pem")
                    manifest.write_text('{"version":"0.1.1"}\n', encoding="utf-8")
                    self.assertFalse(di.verify_ed25519_detached(manifest, sig, pub))

    def test_macos_rehearsal_walk_with_mock_bundle(self) -> None:
        if sys.platform != "darwin" or not shutil.which("codesign"):
            self.skipTest("macOS codesign required for mock .app rehearsal")
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            app = root / "Notes.app"
            (app / "Contents/MacOS").mkdir(parents=True)
            (app / "Contents/Resources").mkdir(parents=True)
            exe = app / "Contents/MacOS/notes"
            exe.write_text(
                "#!/bin/sh\n"
                'if [ "${SLIME_GRANT_DESKTOP:-}" = "0" ]; then echo "ERROR: Desktop permission denied"; exit 1; fi\n'
                'test -n "$SLIME_DESKTOP_STATE_DIR" || exit 2\n'
                'echo "PASS notes desktop window draw/a11y/menu/close"\n',
                encoding="utf-8",
            )
            os.chmod(exe, 0o755)
            with (app / "Contents/Info.plist").open("wb") as fh:
                plistlib.dump(
                    {
                        "CFBundleIdentifier": "dev.slime.notes",
                        "CFBundleExecutable": "notes",
                        "CFBundleName": "Notes",
                        "CFBundleShortVersionString": "0.1.0",
                        "CFBundleVersion": "0.1.0",
                        "LSEnvironment": {
                            "SLIME_DESKTOP_PROMPT": "1",
                            "SLIME_DESKTOP_APP_ID": "dev-slime-notes",
                        },
                    },
                    fh,
                )
            subprocess.run(["codesign", "--force", "--deep", "--sign", "-", str(app)], check=True, capture_output=True)
            res = di._rehearse_macos_app(di.APPS["notes"], app, None, root / "sandbox")
            for key in (
                "offline_restart_ok",
                "permission_revocation_ok",
                "upgrade_ok",
                "anti_downgrade_rejected",
                "rollback_ok",
                "uninstall_ok",
                "user_docs_intact",
            ):
                self.assertTrue(res[key], (key, res))

    def test_sanitize_state_id_and_verify_deb_exact_env(self) -> None:
        base = di.sanitize_state_id("dev.slime.notes")
        self.assertEqual(base, "dev-slime-notes")
        for variant in (".dev.slime.notes", "dev..slime.notes", "dev.slime.notes.", "dev-slime.notes"):
            s = di.sanitize_state_id(variant)
            self.assertNotEqual(s, base, (variant, s))
            self.assertRegex(s, r"^dev-slime-notes-[0-9a-f]{8}$")
        self.assertEqual(di.sanitize_state_id("dev..slime.notes"), di.sanitize_state_id("dev..slime.notes"))

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            evil_deb = root / "evil.deb"
            comment_deb = root / "comment.deb"
            good_launcher_deb = root / "launcher.deb"
            slug = "notes"
            app_id = "dev.slime.notes"
            ctrl = f"Package: {slug}\nVersion: 0.1.0\nX-Slime-App-Id: {app_id}\nArchitecture: amd64\n".encode("utf-8")
            base_entries = [
                (f"./usr/share/doc/{slug}/copyright", b"License\n", 0o644),
                (f"./usr/share/icons/hicolor/256x256/apps/{slug}.png", b"\x89PNG", 0o644),
            ]
            for path, desktop_body, launcher_body, want_ok in [
                (
                    evil_deb,
                    f"[Desktop Entry]\nExec=env SLIME_DESKTOP_PROMPT=1 SLIME_DESKTOP_APP_ID={base}-evil /usr/bin/{slug}\n",
                    "#!/bin/sh\n",
                    False,
                ),
                (
                    comment_deb,
                    f"[Desktop Entry]\nExec=env SLIME_DESKTOP_PROMPT=1 /usr/bin/{slug}\n# SLIME_DESKTOP_APP_ID={base}\n",
                    f"#!/bin/sh\n# SLIME_DESKTOP_APP_ID={base}\n",
                    False,
                ),
                (
                    good_launcher_deb,
                    f"[Desktop Entry]\nExec=env SLIME_DESKTOP_PROMPT=1 /usr/bin/{slug}\n",
                    f'#!/bin/sh\nexport SLIME_DESKTOP_APP_ID="{base}"\n',
                    True,
                ),
            ]:
                entries = [
                    (f"./usr/share/applications/{app_id}.desktop", desktop_body.encode("utf-8"), 0o644),
                    (f"./usr/bin/{slug}", launcher_body.encode("utf-8"), 0o755),
                    *base_entries,
                ]
                ar = b"!<arch>\n" + _ar_member("debian-binary", b"2.0\n") + _ar_member("control.tar.gz", _tar_gz([("./control", ctrl, 0o644)])) + _ar_member("data.tar.gz", _tar_gz(entries))
                path.write_bytes(ar)
                res = di.verify_deb(path, app_id, slug, "0.1.0")
                self.assertEqual(res["ok"], want_ok, (path.name, res))

    def test_verify_nsis_script_passes_and_rejects_defects(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            stage = root / ".nsis-notes"
            stage.mkdir()
            nsi = stage / "notes.nsi"
            good_script = "\n".join(
                [
                    "Unicode True",
                    '!include "MUI2.nsh"',
                    "RequestExecutionLevel user",
                    'VIProductVersion "0.1.0.0"',
                    'InstallDirRegKey HKCU "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\dev.slime.notes" "InstallLocation"',
                    'ReadRegStr $0 HKCU "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\dev.slime.notes" "DisplayVersion"',
                    'WriteRegStr HKCU "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\dev.slime.notes" "PreviousVersion" "$0"',
                    'WriteRegStr HKCU "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\dev.slime.notes" "DisplayVersion" "0.1.0-rc.1"',
                    'File "notes.exe"',
                    'CreateShortcut "$SMPROGRAMS\\Notes\\Notes.lnk" "$INSTDIR\\notes.exe"',
                    'WriteUninstaller "$INSTDIR\\Uninstall.exe"',
                    'RMDir "$INSTDIR"',
                ]
            )
            nsi.write_text(good_script, encoding="utf-8")
            res = di.verify_nsis_script(nsi, "dev.slime.notes", "notes", "0.1.0-rc.1")
            self.assertTrue(res["ok"], res)
            self.assertIsNone(res["installer_ok"])
            self.assertTrue(res["warnings"])

            bad_rmdir = good_script.replace('RMDir "$INSTDIR"', 'rmdir /r "$INSTDIR"')
            nsi.write_text(bad_rmdir, encoding="utf-8")
            self.assertFalse(di.verify_nsis_script(nsi, "dev.slime.notes", "notes", "0.1.0-rc.1")["ok"])

            bad_unicode = good_script.replace("Unicode True\n", "")
            nsi.write_text(bad_unicode, encoding="utf-8")
            self.assertFalse(di.verify_nsis_script(nsi, "dev.slime.notes", "notes", "0.1.0-rc.1")["ok"])

            bad_ver = good_script.replace('"DisplayVersion" "0.1.0-rc.1"', '"DisplayVersion" "0.0.9"')
            nsi.write_text(bad_ver, encoding="utf-8")
            self.assertFalse(di.verify_nsis_script(nsi, "dev.slime.notes", "notes", "0.1.0-rc.1")["ok"])

            bad_vi = good_script.replace('VIProductVersion "0.1.0.0"', 'VIProductVersion "9.9.9.9"')
            nsi.write_text(bad_vi, encoding="utf-8")
            self.assertFalse(di.verify_nsis_script(nsi, "dev.slime.notes", "notes", "0.1.0-rc.1")["ok"])

            bad_leak = good_script + "\n; built from /home/dev/slime\n"
            nsi.write_text(bad_leak, encoding="utf-8")
            self.assertFalse(di.verify_nsis_script(nsi, "dev.slime.notes", "notes", "0.1.0-rc.1")["ok"])

            bad_pe = root / "notes-0.1.0-rc.1-x86_64-setup.exe"
            bad_pe.write_bytes(b"NOTAPE")
            nsi.write_text(good_script, encoding="utf-8")
            pe_res = di.verify_nsis_script(nsi, "dev.slime.notes", "notes", "0.1.0-rc.1")
            self.assertFalse(pe_res["ok"], pe_res)
            self.assertFalse(pe_res["installer_ok"])

            bad_pe.write_bytes(b"MZ" + b"\x00" * 62)
            good_pe_res = di.verify_nsis_script(nsi, "dev.slime.notes", "notes", "0.1.0-rc.1")
            self.assertTrue(good_pe_res["ok"], good_pe_res)
            self.assertTrue(good_pe_res["installer_ok"])


if __name__ == "__main__":
    unittest.main()
