"""Keep compiler failures distinct from tests that report through stdout."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

import native_testing


class Diagnostics(unittest.TestCase):
    def compile(self, cc=None):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work)
            source = path / "main.slime"
            source.write_text('test "valid" { assert true }')
            env = os.environ.copy()
            if cc is not None:
                env["SLIMEC_CC"] = cc
            return subprocess.run(
                [env["Z03_SLIMEC"], "test", source, "--no-record", "--json",
                 "--backend", "native", "--rt", "compiler/rt/slime_selfhost_rt.c",
                 "-o", path / "suite"],
                env=env, text=True, capture_output=True, timeout=25,
            )

    def test_compiler_success(self):
        run = self.compile()
        self.assertEqual(run.returncode, 0, (run.stdout, run.stderr))
        self.assertEqual(json.loads(run.stdout)["passed"], 1)

    def test_silent_compiler_exit(self):
        command = shutil.which("false")
        self.assertIsNotNone(command)
        run = self.compile(command)
        self.assertEqual(run.returncode, 1)
        self.assertIn("C compiler exited with status 1", run.stderr)
        self.assertEqual(run.stdout, "")

    def test_report_on_failed_comparison(self):
        with self.assertRaisesRegex(AssertionError, "intentional trap"):
            native_testing.NativeTesting.compare(self, 'test "intentional trap" { assert false }')


if __name__ == "__main__":
    unittest.main()
