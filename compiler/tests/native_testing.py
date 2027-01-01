"""Run the actual test bodies in isolated compiled processes."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class NativeTesting(unittest.TestCase):
    def compare(self, source, *flags, exit_code=0, modules=None):
        with tempfile.TemporaryDirectory(dir=".") as work:
            root = Path(work)
            if isinstance(source, Path):
                path = source
            else:
                path = root / "main.slime"
                path.write_text(source)
            for name, text in (modules or {}).items():
                (root / f"{name}.slime").write_text(text)
            tests = []
            for engine in ("vm", "native"):
                cmd = [os.environ["Z03_SLIMEC"], "test", path, "--no-record", "--json", *flags]
                if engine == "native":
                    cmd += ["--backend", "native", "--rt", "compiler/rt/slime_selfhost_rt.c",
                            "-o", root / "suite"]
                run = subprocess.run(cmd, text=True, capture_output=True, timeout=25)
                self.assertEqual(
                    run.returncode, exit_code,
                    f"{engine} failed\nstdout: {run.stdout}\nstderr: {run.stderr}",
                )
                report = json.loads(run.stdout)
                self.assertEqual(report["backend"], engine)
                self.assertEqual(len(report["tests"]), report["executed"])
                tests.append([(t["name"], t["passed"], t.get("cases"), t.get("original"),
                               t.get("counterexample")) for t in report["tests"]])
            self.assertEqual(*tests)
            return tests[1]

    def test_failures_and_duplicate_labels(self):
        report = self.compare("""
            pub fn main() { assert false }
            test "main" { assert true }
            test "same" { assert false }
            test "same" { let x: Option<i32> = None; let _ = x? }
            test "same" { let x: Result<i32, str> = Err("error"); let _ = x? }
            test "after" { assert true }
        """, exit_code=1)
        self.assertEqual([x[1] for x in report], [True, False, False, False, True])

    def test_properties(self):
        report = self.compare("""
            test "pass" (forall b: bool, n: u8) { if b { assert n <= 255u8 } }
            test "fail" (forall n: i32, b: bool) { assert false }
        """, "--seed", "17", "--fuzz-cases", "3", exit_code=1)
        self.assertEqual(report[1][3], "n = I32(-1268323936), b = Bool(false)")
        self.assertEqual(report[0][2], 3)

    def test_modules(self):
        tests = self.compare("""
            mod child
            fn call() -> i32 { 7 }
            test "ignored" { assert false }
            test "runs" { assert call() == 7 }
        """, "--filter", "runs", modules={
            "child": 'fn call() -> i32 { 9 }\ntest "runs" { assert call() == 9 }'
        })
        self.assertEqual(len(tests), 2)

    def test_empty_suite(self):
        self.assertEqual(self.compare("pub fn main() { assert false }"), [])

    def test_method_dispatch(self):
        generic_calls.GenericCalls.compare(self, """
            trait Sample { fn value(self) -> i32 }
            @copy struct Mark { n: i32 }
            impl Sample for Mark { fn value(self) -> i32 { self.n + 1 } }
            impl Mark { fn value(self) -> i32 { self.n + 2 } }
            pub fn main() {
                let m = Mark { n: 40 }
                println(m.value())
            }
        """, "42\n")

    def test_arrays_and_tags(self):
        tests = self.compare("""
            enum Level { Soft, Loud }
            struct Reading { level: Level }
            impl Reading {
                fn choose(self, bytes: [u8]) -> u8 {
                    if self.level == Level.Loud { return bytes[1usize] }
                    bytes[0usize]
                }
            }
            test "selection" {
                let samples = [11u8, 23u8]
                let r = Reading { level: Level.Loud }
                assert r.choose(samples) == 23u8
            }
        """)
        self.assertEqual(len(tests), 1)

    def test_distinct_io_codes(self):
        self.compare("""
            fn code(e: IoError) -> i32 {
                match e {
                    IoError.TimedOut => 11i32,
                    IoError.LimitExceeded => 14i32,
                    _ => 0i32,
                }
            }
            test "io" {
                assert code(IoError.TimedOut) == 11i32
                assert code(IoError.LimitExceeded) == 14i32
                assert code(IoError.Cancelled) == 0i32
            }
        """)

    def test_local_error_enum(self):
        self.compare("""
            @copy
            enum FmtError { Missing, Invalid }
            fn fail() -> Result<usize, FmtError> { Err(FmtError.Invalid) }
            test "nominal" {
                assert match fail() {
                    Err(FmtError.Invalid) => true,
                    _ => false,
                }
            }
        """)

    def test_byte_path(self):
        report = self.compare(Path("std/path.slime"))
        self.assertEqual([case[1] for case in report], [True])

    def test_std(self):
        tests = self.compare(Path("std/iter.slime"))
        self.assertEqual([r[:2] for r in tests], [("std range and repeat iterators", True)])


if __name__ == "__main__":
    unittest.main()
