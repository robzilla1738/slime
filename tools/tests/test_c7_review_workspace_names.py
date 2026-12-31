"""Distinct packages may export test binaries with the same target name."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


class WorkspaceTargets(unittest.TestCase):
    def test_duplicate_names_keep_both_packages_and_later_doctests(self):
        tools = Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory(prefix="same target ") as tmp:
            root = Path(tmp)
            (root / "tools").mkdir()
            for name in ("ci_linux_workspace.sh", "run_cargo_tests_parallel.py"):
                shutil.copyfile(tools / name, root / "tools" / name)
            (root / "Cargo.toml").write_text(
                '[workspace]\nresolver="2"\nmembers=["north","south"]\n'
            )
            for package in ("north", "south"):
                member = root / package
                (member / "tests").mkdir(parents=True)
                (member / "src").mkdir()
                (member / "Cargo.toml").write_text(
                    f'[package]\nname="{package}"\nversion="0.1.0"\nedition="2021"\n'
                )
                (member / "src/lib.rs").write_text(
                    '/// ```\n/// assert_eq!(2 + 2, 4);\n/// ```\npub fn example() {}\n'
                )
                (member / "tests/shared.rs").write_text(
                    f'#[test]\nfn run_{package}() {{\n'
                    '    assert!(std::path::Path::new("src/lib.rs").is_file());\n'
                    '    assert_ne!(env!("CARGO_PKG_NAME"), "north");\n}\n'
                )
            env = dict(os.environ, CARGO_TARGET_DIR=str(root / "target"), CARGO_NET_OFFLINE="true")
            subprocess.run(["cargo", "generate-lockfile"], cwd=root, env=env, check=True)
            result = subprocess.run(
                ["bash", "tools/ci_linux_workspace.sh"],
                cwd=root, env=env, capture_output=True, text=True, timeout=60,
            )
            output = result.stdout + result.stderr
            self.assertNotEqual(result.returncode, 0, output)
            self.assertIn("test run_north ... FAILED", output)
            self.assertIn("test run_south ... ok", output)
            for package in ("north", "south"):
                self.assertIn(f"{package}/src/lib.rs - example (line 1) ... ok", output)


if __name__ == "__main__":
    unittest.main()
