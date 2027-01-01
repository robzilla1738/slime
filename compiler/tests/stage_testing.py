"""Tests execute as isolated VM calls, identified by item rather than display name."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class TestExecution(unittest.TestCase):
    def run_suite(self, source, *flags, modules=None, failed=False):
        results = []
        with tempfile.TemporaryDirectory(dir=".") as work:
            root = Path(work)
            path = root / "main.slime"
            path.write_text(source)
            if modules:
                for name, body in modules.items():
                    (root / f"{name}.slime").write_text(body)
                (root / "slime.toml").write_text("""
                    [package]
                    name = "suite"
                    version = "0.1.0"
                    edition = "0.5"
                    [[bin]]
                    name = "main"
                    path = "main.slime"
                """)
            for compiler in ("SLIME", "Z03_SLIMEC"):
                run = subprocess.run([os.environ[compiler], "test", path, "--json", "--no-record", *flags],
                                     capture_output=True, text=True, timeout=15)
                self.assertEqual(run.returncode, int(failed), run.stderr)
                report = json.loads(run.stdout)
                self.assertEqual(report["backend"], "vm")
                self.assertEqual(report["passed"] + report["failed"], report["executed"])
                self.assertEqual(report["executed"], len(report["tests"]))
                self.assertEqual(report["failed"] > 0, failed)
                for test in report["tests"]:
                    self.assertEqual(bool(test["error"]), not test["passed"])
                results.append(report)
            self.assertEqual(self.outcomes(results[0]), self.outcomes(results[1]))
            return results

    @staticmethod
    def outcomes(report):
        return [(item["name"], item["passed"], item.get("cases")) for item in report["tests"]]

    def test_ordinary_main_control(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            path.write_text('pub fn main() { println(19i32) }\ntest "trap" { assert(false) }')
            for compiler in ("SLIME", "Z03_SLIMEC"):
                result = subprocess.run([os.environ[compiler], "run", path],
                                        capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout, "19\n")

    def test_duplicate_names_and_continuation(self):
        _, report = self.run_suite("""
            pub fn main() { assert(false) }
            test "same" { assert(false) }
            test "same" { println(2i32); assert(true) }
            test "continued" { assert(true) }
        """, failed=True)
        self.assertEqual(self.outcomes(report), [
            ("same", False, None), ("same", True, None), ("continued", True, None),
        ])

    def test_result_and_option_propagation(self):
        _, report = self.run_suite("""
            fn identity<T>(x: T) -> T { x }
            test "err" { let r: Result<i32, str> = Err("stop"); let _ = r? }
            test "none" { let x: Option<i32> = None; let _ = x? }
            test "success" { let x: Option<i32> = Some(7i32); assert(identity(x?) == 7i32) }
        """, failed=True)
        self.assertEqual((report["passed"], report["failed"]), (1, 2))

    def test_module_resolution_and_filter(self):
        _, report = self.run_suite("""
            mod child
            fn local() -> i32 { 2i32 }
            pub fn main() { assert(false) }
            test "root" { assert(local() == 2i32) }
            test "unselected" { assert(false) }
        """, "--filter", "roo", "--filter", "hil", modules={
            "child": 'fn local() -> i32 { 7i32 }\ntest "child" { assert(local() == 7i32) }',
        })
        self.assertEqual(self.outcomes(report), [("child", True, None), ("root", True, None)])

    def test_zero_tests(self):
        _, report = self.run_suite('pub fn main() { assert(false) }')
        self.assertEqual(report["executed"], 0)

    def test_property_seed_and_counterexample(self):
        seed, stage = self.run_suite("""
            test "generated" (forall n: u8, active: bool) { if active { assert(n <= 255u8) } }
            test "first failure" (forall n: i32, b: bool) { assert(false) }
        """, "--seed", "17", "--fuzz-cases", "5", failed=True)
        self.assertEqual(self.outcomes(stage), [("generated", True, 5), ("first failure", False, 1)])
        for field in ("original", "counterexample"):
            self.assertEqual(seed["tests"][1][field], stage["tests"][1][field])
        self.assertEqual(stage["tests"][1]["original"], "n = I32(-1268323936), b = Bool(false)")

    def test_library_suites(self):
        for package, count in (("varint_wire", 4), ("hex_base64", 3), ("semver_ver", 2)):
            path = Path("packages") / package / "src/lib.slime"
            reports = []
            for compiler in ("SLIME", "Z03_SLIMEC"):
                run = subprocess.run([os.environ[compiler], "test", path, "--json",
                                      "--no-record", "--fuzz-cases", "8", "--seed", "23"],
                                     capture_output=True, text=True, timeout=15)
                self.assertEqual(run.returncode, 0, (run.stdout, run.stderr))
                report = json.loads(run.stdout)
                self.assertGreaterEqual(report["passed"], count)
                self.assertEqual(report["failed"], 0)
                reports.append(self.outcomes(report))
            self.assertEqual(reports[0], reports[1])

    def test_text_and_error_exit_cleanup(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            path.write_text("""
                test "fallible" {
                    errdefer println("caught")
                    let x: Option<i32> = None
                    let _ = x?
                    println("late")
                }
                test "next" { println("continued") }
            """)
            run = subprocess.run([os.environ["Z03_SLIMEC"], "test", path],
                                 capture_output=True, text=True, timeout=15)
            self.assertEqual(run.returncode, 1, run.stderr)
            self.assertNotIn("late", run.stdout)
            self.assertIn("caught\ntest fallible ... FAILED", run.stdout)
            self.assertIn("continued\ntest next ... ok", run.stdout)
            self.assertIn("test result: 1 passed; 1 failed", run.stdout)


if __name__ == "__main__":
    unittest.main()
