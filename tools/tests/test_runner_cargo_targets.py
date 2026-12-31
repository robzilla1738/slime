"""Real Cargo discovery with multiple explicit targets and an inherited parent crate."""

from pathlib import Path
import os
import subprocess
import sys
import tempfile
import unittest

RUNNER = Path(__file__).resolve().parents[1] / "run_cargo_tests_parallel.py"


class CargoTargetSelection(unittest.TestCase):
    def test_selected_targets_run_once_in_their_crate(self):
        with tempfile.TemporaryDirectory(prefix="slime cargo targets ") as temp:
            package = Path(temp) / "child"
            tests = package / "tests"
            tests.mkdir(parents=True)
            (package / "Cargo.toml").write_text(
                '[package]\nname = "child"\nversion = "0.1.0"\nedition = "2021"\n',
                encoding="utf-8",
            )
            for name in ("alpha", "beta"):
                (tests / f"{name}.rs").write_text(
                    f"#[test] fn selected_{name}() {{\n"
                    '    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();\n'
                    '    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();\n'
                    '    assert_eq!(cwd, std::path::Path::new(&dir).canonicalize().unwrap());\n'
                    '    assert_eq!(cwd.file_name().unwrap(), "child");\n'
                    "}\n",
                    encoding="utf-8",
                )
            (tests / "excluded.rs").write_text(
                'compile_error!("Cargo compiled an unrequested target");\n', encoding="utf-8"
            )
            result = subprocess.run(
                [
                    sys.executable, "-B", str(RUNNER), "--jobs", "2", "--test-threads", "1",
                    "--offline", "--manifest-path", str(package / "Cargo.toml"),
                    "--test", "alpha", "--test=beta",
                ],
                cwd=temp,
                env={**os.environ, "CARGO_MANIFEST_DIR": temp},
                capture_output=True,
                text=True,
                timeout=90,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            for name in ("alpha", "beta"):
                self.assertEqual(result.stdout.count(f"test selected_{name} ... ok"), 1)


if __name__ == "__main__":
    unittest.main()
