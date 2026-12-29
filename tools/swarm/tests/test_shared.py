"""Tests for deterministic shared module-list and lock-file writing."""

from __future__ import annotations

import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import support  # noqa: E402

from shared_files import SharedFileError, SharedFileWriter  # noqa: E402


class SharedWriterTests(unittest.TestCase):
    def test_add_mod_sorted_idempotent_and_visibility_conflict(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "src").mkdir()
            (root / "src" / "a.rs").write_text("")
            (root / "src" / "z.rs").write_text("")
            (root / "src" / "m.rs").write_text("")
            original = (
                "//! crate docs\n"
                "#![allow(missing_docs)]\n"
                "\n"
                "pub mod a;\n"
                "pub mod z;\n"
                "\n"
                "pub use a::thing;\n"
            )
            (root / "src" / "lib.rs").write_text(original)
            writer = SharedFileWriter()
            request = [
                {"op": "add_mod", "file": "src/lib.rs", "name": "m", "visibility": "pub"}
            ]
            changed = writer.apply(root, request)
            self.assertEqual(changed, ["src/lib.rs"])
            expected = original.replace("pub mod a;\n", "pub mod a;\npub mod m;\n")
            self.assertEqual((root / "src" / "lib.rs").read_text(), expected)
            self.assertEqual(writer.apply(root, request), [])
            with self.assertRaises(SharedFileError):
                writer.apply(
                    root,
                    [
                        {
                            "op": "add_mod",
                            "file": "src/lib.rs",
                            "name": "m",
                            "visibility": "",
                        }
                    ],
                )
            self.assertEqual((root / "src" / "lib.rs").read_text(), expected)
            removed = writer.apply(
                root,
                [{"op": "remove_mod", "file": "src/lib.rs", "name": "m"}],
            )
            self.assertEqual(removed, ["src/lib.rs"])
            self.assertEqual((root / "src" / "lib.rs").read_text(), original)
            self.assertEqual(
                writer.apply(
                    root, [{"op": "remove_mod", "file": "src/lib.rs", "name": "m"}]
                ),
                [],
            )

    def test_add_mod_keeps_attributes_attached_to_existing_modules(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "src").mkdir()
            for name in ("a", "m", "z"):
                (root / "src" / f"{name}.rs").write_text("")
            (root / "src" / "lib.rs").write_text(
                "pub mod a;\n/// docs for z\n#[cfg(unix)]\npub mod z;\n"
            )
            changed = SharedFileWriter().apply(
                root,
                [
                    {
                        "op": "add_mod",
                        "file": "src/lib.rs",
                        "name": "m",
                        "visibility": "pub(crate)",
                    }
                ],
            )
            self.assertEqual(changed, ["src/lib.rs"])
            self.assertEqual(
                (root / "src" / "lib.rs").read_text(),
                "pub mod a;\npub(crate) mod m;\n/// docs for z\n#[cfg(unix)]\npub mod z;\n",
            )

    def test_add_mod_refuses_missing_source_or_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "lib.rs").write_text("pub mod a;\n")
            (root / "a.rs").write_text("")
            writer = SharedFileWriter()
            with self.assertRaises(SharedFileError):
                writer.apply(
                    root,
                    [{"op": "add_mod", "file": "lib.rs", "name": "missing"}],
                )
            with self.assertRaises(SharedFileError):
                writer.apply(
                    root, [{"op": "add_mod", "file": "nope.rs", "name": "missing"}]
                )
            self.assertEqual((root / "lib.rs").read_text(), "pub mod a;\n")

    def test_real_repo_module_list_format(self):
        source = support.REPO_ROOT / "crates" / "slime-check" / "src" / "lib.rs"
        real_text = source.read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "crates" / "slime-check" / "src"
            root.mkdir(parents=True)
            (root / "lib.rs").write_text(real_text)
            for name in ("checker", "exhaust", "gpu_exclusivity", "new_section"):
                (root / f"{name}.rs").write_text("")
            (root / "ty").mkdir()
            (root / "ty" / "mod.rs").write_text("")
            changed = SharedFileWriter().apply(
                root,
                [
                    {
                        "op": "add_mod",
                        "file": "lib.rs",
                        "name": "new_section",
                        "visibility": "pub",
                    }
                ],
            )
            self.assertEqual(changed, ["lib.rs"])
            text = (root / "lib.rs").read_text()
            self.assertIn("pub mod ty;\n", text)
            mod_lines = [
                line
                for line in text.splitlines()
                if line.startswith("mod ") or line.startswith("pub mod ")
            ]
            self.assertEqual(
                mod_lines,
                [
                    "mod checker;",
                    "mod exhaust;",
                    "mod gpu_exclusivity;",
                    "pub mod new_section;",
                    "pub mod ty;",
                ],
            )
            self.assertTrue(text.startswith(real_text.splitlines()[0]))
            self.assertIn("pub use checker::{", text)

    def test_workspace_members_and_real_cargo_lock_refresh(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            repo = support.init_repo(
                root,
                files={
                    "Cargo.toml": (
                        "[workspace]\n"
                        'resolver = "2"\n'
                        "members = [\n"
                        '    "a",\n'
                        "]\n"
                    ),
                    "a/Cargo.toml": (
                        "[package]\n"
                        'name = "a"\n'
                        'version = "0.1.0"\n'
                        'edition = "2021"\n'
                    ),
                    "a/src/lib.rs": "pub fn hello() {}\n",
                },
            )
            (repo / "b" / "src").mkdir(parents=True)
            (repo / "b" / "Cargo.toml").write_text(
                "[package]\n"
                'name = "b"\n'
                'version = "0.1.0"\n'
                'edition = "2021"\n'
                "[dependencies]\n"
                'a = { path = "../a" }\n'
            )
            (repo / "b" / "src" / "lib.rs").write_text(
                "pub fn use_a() { a::hello(); }\n"
            )
            writer = SharedFileWriter()
            request = [
                {
                    "op": "add_workspace_member",
                    "manifest": "Cargo.toml",
                    "member": "b",
                },
                {"op": "refresh_cargo_lock", "manifest": "Cargo.toml"},
            ]
            changed = writer.apply(repo, request)
            self.assertEqual(changed, ["Cargo.lock", "Cargo.toml"])
            manifest = (repo / "Cargo.toml").read_text()
            self.assertIn('    "a",\n    "b",\n]', manifest)
            lock = (repo / "Cargo.lock").read_text()
            self.assertIn('name = "a"', lock)
            self.assertIn('name = "b"', lock)
            locked = support.run(
                ["cargo", "metadata", "--format-version", "1", "--locked"],
                cwd=repo,
                env=dict(os.environ),
            )
            self.assertIn('"name":"b"', locked.stdout)
            lock_before = (repo / "Cargo.lock").read_bytes()
            self.assertEqual(writer.apply(repo, request), [])
            self.assertEqual((repo / "Cargo.lock").read_bytes(), lock_before)
            with self.assertRaises(SharedFileError):
                writer.apply(
                    repo,
                    [
                        {
                            "op": "add_workspace_member",
                            "manifest": "Cargo.toml",
                            "member": "missing",
                        }
                    ],
                )
            self.assertEqual((repo / "Cargo.toml").read_text(), manifest)

    def test_single_line_workspace_members_style(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "a").mkdir()
            (root / "b").mkdir()
            for name in ("a", "b"):
                (root / name / "Cargo.toml").write_text(
                    f'[package]\nname = "{name}"\nversion = "0.1.0"\nedition = "2021"\n'
                )
            (root / "Cargo.toml").write_text(
                '[workspace]\nresolver = "2"\nmembers = ["a"]\n'
            )
            changed = SharedFileWriter().apply(
                root,
                [{"op": "add_workspace_member", "member": "b"}],
            )
            self.assertEqual(changed, ["Cargo.toml"])
            self.assertIn('members = ["a", "b"]', (root / "Cargo.toml").read_text())

    def test_invalid_requests_are_transactional(self):
        with tempfile.TemporaryDirectory() as tmp:
            json_path = Path(tmp)
            root = json_path / "repo"
            root.mkdir()
            (root / "lib.rs").write_text("pub mod a;\n")
            for name in ("a", "m"):
                (root / f"{name}.rs").write_text("")
            (root / "Cargo.toml").write_text(
                '[workspace]\nresolver = "2"\nmembers = ["a"]\n'
            )
            (root / "a").mkdir()
            (root / "a" / "Cargo.toml").write_text(
                '[package]\nname = "a"\nversion = "0.1.0"\nedition = "2021"\n'
            )
            writer = SharedFileWriter()
            with self.assertRaises(SharedFileError):
                writer.apply(
                    root,
                    [
                        {"op": "add_mod", "file": "lib.rs", "name": "m"},
                        {"op": "add_workspace_member", "member": "../escape"},
                    ],
                )
            self.assertEqual((root / "lib.rs").read_text(), "pub mod a;\n")
            self.assertEqual(
                (root / "Cargo.toml").read_text(),
                '[workspace]\nresolver = "2"\nmembers = ["a"]\n',
            )
            with self.assertRaises(SharedFileError):
                writer.apply(root, [{"op": "unknown"}])
            with self.assertRaises(SharedFileError):
                writer.apply(root, {"nope": []})

    def test_slime_lock_request_validation(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "pkg" / "src").mkdir(parents=True)
            (root / "pkg" / "slime.toml").write_text(
                '[package]\nname = "pkg"\nversion = "0.1.0"\nedition = "2026"\n'
            )
            (root / "pkg" / "slime.lock").write_text("stale\n")
            writer = SharedFileWriter(slime="/nonexistent/slime-binary")
            with self.assertRaises(SharedFileError) as ctx:
                writer.apply(
                    root, [{"op": "refresh_slime_lock", "package": "pkg"}]
                )
            self.assertIn("not installed", str(ctx.exception))
            self.assertEqual((root / "pkg" / "slime.lock").read_text(), "stale\n")
            with self.assertRaises(SharedFileError):
                writer.apply(
                    root, [{"op": "refresh_slime_lock", "package": "missing"}]
                )

    def test_cli_apply_and_commit(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(
                tmp,
                files={
                    "lib.rs": "pub mod a;\n",
                    "a.rs": "",
                    "m.rs": "",
                },
            )
            request = Path(tmp) / "request.json"
            request.write_text(
                json.dumps(
                    {
                        "order": "TEST",
                        "ops": [
                            {
                                "op": "add_mod",
                                "file": "lib.rs",
                                "name": "m",
                                "visibility": "pub",
                            }
                        ],
                    }
                )
            )
            script = support.SWARM_DIR / "shared_files.py"
            result = support.run(
                [
                    sys.executable,
                    str(script),
                    "apply",
                    "--worktree",
                    str(repo),
                    "--request",
                    str(request),
                    "--commit",
                    "register module m",
                ]
            )
            payload = json.loads(result.stdout)
            self.assertEqual(payload["changed"], ["lib.rs"])
            self.assertTrue(payload["commit"])
            self.assertEqual(
                support.git(repo, "show", "HEAD:lib.rs").stdout,
                "pub mod a;\npub mod m;\n",
            )
            self.assertEqual(
                support.git(repo, "log", "-1", "--format=%s").stdout.strip(),
                "register module m",
            )
            bad = Path(tmp) / "bad.json"
            bad.write_text(json.dumps([{"op": "add_mod", "file": "lib.rs", "name": "missing"}]))
            failed = support.run(
                [
                    sys.executable,
                    str(script),
                    "apply",
                    "--worktree",
                    str(repo),
                    "--request",
                    str(bad),
                ],
                check=False,
            )
            self.assertEqual(failed.returncode, 2)
            self.assertIn("cannot declare module", failed.stderr)
            self.assertEqual(
                support.git(repo, "show", "HEAD:lib.rs").stdout,
                "pub mod a;\npub mod m;\n",
            )


if __name__ == "__main__":
    unittest.main()
