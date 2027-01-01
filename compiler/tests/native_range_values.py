"""Cross the u64 boundary and distinguish a checked invalid stride from any other error."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
import native_testing


class WideRanges(unittest.TestCase):
    def test_wide_stride(self):
        native_testing.NativeTesting.compare(self, """
            test "wide" {
                let mut seen = 0i32
                let start = 18446744073709551617u128
                for x in (start..=18446744073709551627u128).step_by(5u64).rev() {
                    if seen == 0i32 { assert x == 18446744073709551627u128 }
                    if seen == 1i32 { assert x == 18446744073709551622u128 }
                    if seen == 2i32 { assert x == start }
                    seen += 1i32
                }
                assert seen == 3i32
            }
        """)

    def test_refinement(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work)
            source = path / "bad.slime"
            source.write_text("""
                test "empty zero" { for _ in (0u32..0u32).step_by(0u32) {} }
                test "negative" { for _ in (1i32..9i32).step_by(-1i32) {} }
            """)
            for name in ("vm", "native"):
                args = [os.environ["Z03_SLIMEC"], "test", source, "--no-record", "--json", "--backend", name]
                if name == "native":
                    args += ["--rt", "compiler/rt/slime_selfhost_rt.c", "-o", path / "suite"]
                result = subprocess.run(args, text=True, capture_output=True, timeout=15)
                self.assertEqual(result.returncode, 1, (result.stdout, result.stderr))
                report = json.loads(result.stdout)
                self.assertEqual(report["failed"], 2)
                for row in report["tests"]:
                    self.assertIn("INVALID_REFINEMENT", row["error"])


if __name__ == "__main__":
    unittest.main()
