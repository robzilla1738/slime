"""Verify Linux CI failure propagation with real Cargo binaries and doctests."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


TOOLS = Path(__file__).resolve().parents[1]


class WorkspaceScheduling(unittest.TestCase):
    def test_binary_and_doc_failures_are_independent(self):
        with tempfile.TemporaryDirectory(prefix="workspace test ") as tmp:
            root = Path(tmp)
            (root / "tools").mkdir()
            (root / "src").mkdir()
            (root / "tests").mkdir()
            for script in ("ci_linux_workspace.sh", "run_cargo_tests_parallel.py"):
                shutil.copyfile(TOOLS / script, root / "tools" / script)
            (root / "Cargo.toml").write_text(
                '[package]\nname = "example"\nversion = "0.1.0"\nedition = "2021"\n'
            )
            (root / "src/lib.rs").write_text(
                '/// ```\n/// assert_ne!(std::env::var("FAILURE").unwrap(), "doc");\n/// ```\n'
                'pub fn example() {}\n'
            )
            for name in ("first", "second"):
                (root / f"tests/{name}.rs").write_text(
                    f'#[test] fn {name}() {{ assert_ne!(std::env::var("FAILURE").unwrap(), "{name}"); }}\n'
                )
            env = dict(os.environ, CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(root / "target"))
            subprocess.run(["cargo", "generate-lockfile"], cwd=root, env=env, check=True)
            for failure in ("none", "first", "doc"):
                with self.subTest(failure=failure):
                    run = subprocess.run(
                        ["bash", "tools/ci_linux_workspace.sh"], cwd=root,
                        env=dict(env, FAILURE=failure), capture_output=True, text=True, timeout=90,
                    )
                    log = run.stdout + run.stderr
                    self.assertEqual(run.returncode, int(failure != "none"), log)
                    for name in ("first", "second"):
                        result = "FAILED" if failure == name else "ok"
                        self.assertEqual(log.count(f"test {name} ... {result}"), 1, log)
                    result = "FAILED" if failure == "doc" else "ok"
                    self.assertRegex(log, rf"test src/lib.rs .* \.\.\. {result}", log)


if __name__ == "__main__":
    unittest.main()
