"""Exercise independent budgets within one compiled test batch."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

PROGRAM = """
fn count(n: i32) -> i32 {
    let mut sum = 0i32
    for i in 0i32..n { sum += i }
    return sum
}
@max_steps(5)
test "too small" { assert count(256i32) == 32640i32 }
@max_steps(50000)
test "enough" { assert count(256i32) == 32640i32 }
@max_steps(0)
test "unlimited" { assert count(256i32) == 32640i32 }
"""


class StepBudget(unittest.TestCase):
    def test_metered_calls(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "steps.slime"
            path.write_text(PROGRAM)
            for backend, options in [("vm", []), ("jit", ["--jobs", "2"]),
                                     ("jit", ["--jit-verify"])]:
                with self.subTest(backend=backend, options=options):
                    result = subprocess.run(
                        [os.environ.get("SLIME_BIN", "slime"), "test", path,
                         "--backend", backend, "--no-record", "--plan", "--json", *options],
                        env={**os.environ, "SLIME_CACHE_DIR": folder},
                        text=True, capture_output=True)
                    self.assertEqual(result.returncode, 1, result.stderr + result.stdout)
                    report = json.loads(result.stdout)
                    self.assertEqual(report["executed"], 3)
                    errors = {t["name"]: t["error"] for t in report["tests"]}
                    self.assertIsNone(errors["enough"])
                    self.assertIsNone(errors["unlimited"])
                    self.assertIn("step limit exceeded", errors["too small"])


if __name__ == "__main__":
    unittest.main()
