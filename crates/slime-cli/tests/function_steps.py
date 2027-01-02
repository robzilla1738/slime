"""Function bounds charge nested calls and reset on each invocation."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

PROGRAM = """
fn sum(n: i32) -> i32 {
    let mut total = 0i32
    for i in 0i32..n { total += i }
    total
}
@budget(steps <= 8)
fn tiny(n: i32) -> i32 { sum(n) }
@budget(steps <= 300)
fn medium(n: i32) -> i32 { sum(n) }
@budget(steps <= 40)
fn recurse(n: i32) -> i32 {
    if n == 0i32 { return 0i32 }
    recurse(n-1i32) + 1i32
}
@budget(steps <= 0)
fn zero() -> i32 { 1i32 }
test "nested" { assert tiny(400i32) == 79800i32 }
test "recursive" { assert recurse(50i32) == 50i32 }
test "no fuel" { assert zero() == 1i32 }
test "reset" {
    for i in 0i32..100i32 { assert medium(4i32) == 6i32 }
    assert sum(400i32) == 79800i32
}
"""


class FunctionSteps(unittest.TestCase):
    def test_scopes(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "steps.slime"
            path.write_text(PROGRAM)
            for backend, options in [("vm", []), ("jit", ["--jobs", "2"]),
                                     ("jit", ["--jit-verify"])]:
                with self.subTest(backend=backend, options=options):
                    result = subprocess.run(
                        [os.environ.get("SLIME_BIN", "slime"), "test", path,
                         "--backend", backend, "--no-record", "--json", *options],
                        text=True, capture_output=True, timeout=30)
                    report = json.loads(result.stdout)
                    self.assertEqual(report["executed"], 4)
                    errors = {t["name"]: t["error"] for t in report["tests"]}
                    self.assertIsNone(errors["reset"])
                    for case in ("nested", "recursive", "no fuel"):
                        self.assertIn("step limit exceeded", errors[case] or "", case)


if __name__ == "__main__":
    unittest.main()
