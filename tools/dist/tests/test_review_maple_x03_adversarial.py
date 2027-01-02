"""Blind adversarial review tests for PR #522 (X03 desktop installers)."""
from __future__ import annotations

import importlib.util
import io
import os
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest

REPO_ROOT = Path(__file__).resolve().parents[3]
SCRIPT_PATH = REPO_ROOT / "tools" / "dist" / "desktop_installers.py"


def _load_mod():
    spec = importlib.util.spec_from_file_location("desktop_installers", SCRIPT_PATH)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)
    return mod


def _make_ar(path: Path, members: list[tuple[str, bytes]]) -> None:
    buf = bytearray(b"!<arch>\n")
    for name, data in members:
        header = f"{name:<16}{'0':<12}{'0':<6}{'0':<6}{'100644':<8}{len(data):<10}`\n"
        buf.extend(header.encode("ascii"))
        buf.extend(data)
        if len(data) % 2 == 1:
            buf.extend(b"\n")
    path.write_bytes(bytes(buf))


def _make_tar_gz(files: list[tuple[str, bytes, int]]) -> bytes:
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode="w:gz") as tf:
        for name, data, mode in files:
            info = tarfile.TarInfo(name=name)
            info.size = len(data)
            info.mode = mode
            tf.addfile(info, io.BytesIO(data))
    return out.getvalue()


def _build_synthetic_deb(
    path: Path,
    app_id: str,
    slug: str,
    version: str,
    desktop_body: str,
    launcher_body: bytes | None = None,
) -> None:
    control = (
        f"Package: {slug}\n"
        f"Version: {version}\n"
        "Architecture: amd64\n"
        f"X-Slime-App-Id: {app_id}\n"
        "Maintainer: test <t@example.com>\n"
        "Description: synthetic deb\n"
    ).encode("utf-8")
    control_tar = _make_tar_gz([("./control", control, 0o644)])
    exe_bytes = launcher_body if launcher_body is not None else b"\x7fELF" + b"\x00" * 60
    data_files = [
        (f"usr/bin/{slug}", exe_bytes, 0o755),
        (f"usr/share/applications/{app_id}.desktop", desktop_body.encode("utf-8"), 0o644),
        (f"usr/share/doc/{slug}/copyright", b"MIT\n", 0o644),
        (f"usr/share/icons/hicolor/256x256/apps/{slug}.png", b"\x89PNG\r\n\x1a\n", 0o644),
    ]
    data_tar = _make_tar_gz(data_files)
    _make_ar(
        path,
        [
            ("debian-binary", b"2.0\n"),
            ("control.tar.gz", control_tar),
            ("data.tar.gz", data_tar),
        ],
    )


class TestX03ReviewMapleAdversarial(unittest.TestCase):
    def setUp(self) -> None:
        self.mod = _load_mod()

    def test_sanitize_state_id_collision_resistance(self) -> None:
        fn = self.mod.sanitize_state_id
        self.assertEqual(fn("dev.slime.notes"), "dev-slime-notes")
        distinct = [
            "dev.slime.notes",
            "dev-slime-notes",
            "dev.slime-notes",
            "dev-slime.notes",
            "dev_slime_notes",
            "../dev/slime/notes",
            "DEV.SLIME.NOTES",
            "dev..slime.notes",
            ".dev.slime.notes",
            "dev.slime.notes.",
        ]
        seen: dict[str, str] = {}
        for app_id in distinct:
            sid = fn(app_id)
            self.assertNotIn(
                sid,
                seen,
                f"sanitize_state_id collision: {app_id!r} and {seen.get(sid)!r} both mapped to {sid!r}",
            )
            seen[sid] = app_id
        with self.assertRaises(ValueError):
            fn("")

    def test_verify_deb_rejects_missing_and_mismatched_app_id(self) -> None:
        app_id = "dev.slime.notes"
        state_id = self.mod.sanitize_state_id(app_id)
        with tempfile.TemporaryDirectory(prefix="x03-deb-") as td:
            # Control: valid desktop entry passes.
            good_deb = Path(td) / "good.deb"
            _build_synthetic_deb(
                good_deb,
                app_id,
                "notes",
                "0.1.0",
                f"[Desktop Entry]\nName=Notes\nExec=env SLIME_DESKTOP_PROMPT=1 SLIME_DESKTOP_APP_ID={state_id} /usr/bin/notes\n",
            )
            res_good = self.mod.verify_deb(good_deb, app_id, "notes", "0.1.0")
            self.assertTrue(res_good["ok"], res_good)

            # Missing SLIME_DESKTOP_APP_ID must fail.
            missing_deb = Path(td) / "missing.deb"
            _build_synthetic_deb(
                missing_deb,
                app_id,
                "notes",
                "0.1.0",
                "[Desktop Entry]\nName=Notes\nExec=env SLIME_DESKTOP_PROMPT=1 /usr/bin/notes\n",
            )
            res_missing = self.mod.verify_deb(missing_deb, app_id, "notes", "0.1.0")
            self.assertFalse(res_missing["ok"], f"missing SLIME_DESKTOP_APP_ID accepted: {res_missing}")

            # Prefix/suffix hijack (`dev-slime-notes-evil`) must fail!
            hijack_deb = Path(td) / "hijack.deb"
            _build_synthetic_deb(
                hijack_deb,
                app_id,
                "notes",
                "0.1.0",
                f"[Desktop Entry]\nName=Notes\nExec=env SLIME_DESKTOP_PROMPT=1 SLIME_DESKTOP_APP_ID={state_id}-evil /usr/bin/notes\n",
            )
            res_hijack = self.mod.verify_deb(hijack_deb, app_id, "notes", "0.1.0")
            self.assertFalse(res_hijack["ok"], f"hijacked suffix SLIME_DESKTOP_APP_ID accepted: {res_hijack}")

            # Launcher script carrying exact SLIME_DESKTOP_APP_ID must pass.
            launcher_deb = Path(td) / "launcher.deb"
            _build_synthetic_deb(
                launcher_deb,
                app_id,
                "notes",
                "0.1.0",
                "[Desktop Entry]\nName=Notes\nExec=env SLIME_DESKTOP_PROMPT=1 /usr/bin/notes\n",
                launcher_body=f'#!/bin/sh\nexport SLIME_DESKTOP_APP_ID="{state_id}"\nexec /usr/lib/notes/notes "$@"\n'.encode(),
            )
            res_launcher = self.mod.verify_deb(launcher_deb, app_id, "notes", "0.1.0")
            self.assertTrue(res_launcher["ok"], res_launcher)

    def test_linux_dep_closure_and_update_transitions(self) -> None:
        self.assertEqual(
            self.mod.check_linux_dep_closure(
                {"libSDL3_ttf.so.0", "libharfbuzz.so.0"},
                {"libSDL3_ttf.so.0": ["libharfbuzz.so.0", "libc.so.6", "libnss_files.so.2"]},
            ),
            [],
        )
        issues = self.mod.check_linux_dep_closure(
            {"libSDL3_ttf.so.0"},
            {"libSDL3_ttf.so.0": ["libharfbuzz.so.0"]},
        )
        self.assertTrue(any("libharfbuzz" in i for i in issues), issues)
        issues2 = self.mod.check_linux_dep_closure(
            {"libSDL3_ttf.so.0", "libharfbuzz.so.0"},
            {"libSDL3_ttf.so.0": ["libcustom_missing.so.1"]},
        )
        self.assertTrue(any("libcustom_missing.so.1" in i for i in issues2), issues2)
        self.assertTrue(self.mod.check_update_transition("a.b", "0.1.0", "a.b", "0.1.1", allow_rollback=False)[0])
        self.assertFalse(self.mod.check_update_transition("a.b", "0.1.1", "a.b", "0.1.0", allow_rollback=False)[0])
        self.assertTrue(self.mod.check_update_transition("a.b", "0.1.1", "a.b", "0.1.0", allow_rollback=True)[0])

    def test_release_build_sanitizes_trap_paths_guard_and_win_advapi(self) -> None:
        build_rs = (REPO_ROOT / "crates/slime-cli/src/commands/build/mod.rs").read_text(encoding="utf-8")
        self.assertIn("if req.debug && !req.release", build_rs)
        self.assertIn("-ladvapi32", build_rs)
        inc = (REPO_ROOT / "runtime/slime-rt-desktop/parts/slime_desktop_v1/08_picker_files.inc").read_text(
            encoding="utf-8"
        )
        self.assertIn("Software\\\\Slime\\\\Apps", inc)
        self.assertIn("StateId", inc)


if __name__ == "__main__":
    unittest.main()
