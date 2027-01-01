"""The ? operator evaluates once and propagates without evaluating the continuation."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class EarlyReturn(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_match_control(self):
        self.compare("""
            fn pick(x: Option<i32>) -> i32 {
                match x { Some(n) => n, None => -1i32 }
            }
            pub fn main() {
                println(pick(Some(7i32)))
                println(pick(None))
            }
        """, "7\n-1\n")

    def test_option_changes_success_type(self):
        self.compare("""
            fn accept(n: i32) -> Option<i32> {
                println(n)
                if n < 0i32 { return None }
                Some(n)
            }
            fn sum(a: i32, b: i32) -> Option<bool> {
                let total = accept(a)? + accept(b)?
                println(total)
                Some(total == 42i32)
            }
            fn show(v: Option<bool>) { match v { Some(b) => println(b), None => println("empty") } }
            pub fn main() {
                show(sum(40i32, 2i32))
                show(sum(-1i32, 9i32))
                show(sum(5i32, -2i32))
            }
        """, "40\n2\n42\ntrue\n-1\nempty\n5\n-2\nempty\n")

    def test_result_preserves_error(self):
        self.compare("""
            fn read(n: i32) -> Result<i32, i32> {
                if n < 0i32 { return Err(n) }
                Ok(n)
            }
            fn inc(n: i32) -> Result<i64, i32> {
                let v = read(n)?
                println("continue")
                Ok(v.to_i64() + 1i64)
            }
            fn show(r: Result<i64, i32>) { match r { Ok(x) => println(x), Err(e) => println(e) } }
            pub fn main() {
                show(inc(41i32))
                show(inc(-93i32))
            }
        """, "continue\n42\n-93\n")

    def test_chained_generic(self):
        self.compare("""
            fn pass<T>(x: Option<T>) -> Option<T> { Some(x?) }
            fn add(x: Option<i32>) -> Option<i32> { Some(pass(pass(x))? + 1i32) }
            fn show(x: Option<i32>) { match x { Some(n) => println(n), None => println("none") } }
            pub fn main() { show(add(Some(8i32))); show(add(None)) }
        """, "9\nnone\n")

    def test_invalid_propagation(self):
        cases = [
            "fn f(x: Option<i32>) -> Result<i32, i32> { Ok(x?) }",
            "fn f(x: Result<i32, i32>) -> Option<i32> { Some(x?) }",
            "fn f(x: Result<i32, i32>) -> Result<i32, str> { Ok(x?) }",
            "fn f(x: i32) -> Option<i32> { Some(x?) }",
            "fn f(x: Result<i32, i32>) -> i32 { x? }",
        ]
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for source in cases:
                path.write_text(source + "\npub fn main() {}")
                for compiler in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(compiler=compiler, source=source):
                        run = subprocess.run([os.environ[compiler], "check", path],
                                             capture_output=True, text=True, timeout=10)
                        self.assertEqual(run.returncode, 1, run.stderr)
                        if compiler == "SLIME":
                            self.assertIn("E0313", run.stdout + run.stderr)
                        else:
                            self.assertIn("E0313", [d["code"] for d in json.loads(run.stdout)["diags"]])


if __name__ == "__main__":
    unittest.main()
