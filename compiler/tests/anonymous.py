"""Independent outputs and lifetime errors for closure and callback environments."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class Anonymous(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_control(self):
        self.compare("""
            fn inc(x: i32) -> i32 { x + 1 }
            fn apply(f: fn(i32) -> i32) -> i32 { f(12) }
            pub fn main() { println(apply(inc)) }
        """, "13\n")

    def test_context_supplies_types(self):
        self.compare("""
            fn twice(f: fn(i32) -> i32, x: i32) -> i32 { f(f(x)) }
            fn select(f: fn(i32, i32) -> bool) -> bool { f(8, 3) }
            fn fallback(f: fn() -> i32) -> i32 { f() }
            pub fn main() {
                println(twice(|n| n * 2 + 1, 4))
                println(select(|x, y| x < y))
                println(fallback(|| 87))
            }
        """, "19\nfalse\n87\n")

    def test_local_and_returned(self):
        self.compare("""
            fn triple() -> fn(i32) -> i32 { |x| x * 3 }
            pub fn main() {
                let f = |x: i32| x + 9
                let alias = f
                let g = triple()
                println(alias(g(5)))
            }
        """, "24\n")

    def test_mutable_parameters(self):
        self.compare("""
            fn double(mut value: i32) { value += value }
            fn apply(f: fn(mut i32), mut target: i32) { f(mut target) }
            pub fn main() {
                let mut n = 7
                apply(double, mut n)
                println(n)
            }
        """, "14\n")

    def test_capture_aliases_and_release(self):
        self.compare("""
            fn repeat(f: fn(i32) -> i32) -> i32 { let a = f(3); a + f(4) }
            pub fn main() {
                let multiplier = 2
                let mut state = 5
                let add = |x: i32| { state += x * multiplier; state }
                let alias = add
                println(alias(1))
                println(repeat(add))
                state += 1
                println(state)
            }
        """, "7\n34\n22\n")

    def test_snapshot_and_sequential_borrows(self):
        self.compare("""
            pub fn main() {
                let mut n = 7
                let snapshot = |x: i32| n + x
                n += 2
                println(snapshot(3))
                let write = |x: i32| { n += x; n }
                println(write(4))
                let write2 = |x: i32| { n *= x; n }
                println(write2(3))
                println(n)
            }
        """, "10\n13\n39\n39\n")

    def test_alias_loans(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for extra, code in [
                ("println(n); println(f(1))", "E0404"),
                ("let g = f; n += 2; println(g(1))", "E0404"),
                ("let g = |x: i32| { n += x; n }; println(f(1)); println(g(1))", "E_ALIAS_CONFLICT"),
            ]:
                path.write_text("pub fn main() { let mut n=7; let f=|x:i32| { n += x; n }; " + extra + " }")
                self.reject(path, code)

    def reject(self, source, code):
        for compiler in ("SLIME", "Z03_SLIMEC"):
            with self.subTest(compiler=compiler, code=code, body=source.read_text()):
                result = subprocess.run([os.environ[compiler], "check", source], timeout=8,
                                        capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(code, result.stderr + result.stdout)

    def test_escape_through_alias_or_container(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for signature, body in [
                ("fn(i32)->i32", "let f=|x:i32| x+n; let alias=f; alias"),
                ("Option<fn(i32)->i32>", "Some(|x:i32| x+n)"),
                ("fn(i32)->i32", "match n { 1 => |x:i32| n+x, _ => |x:i32| x, }"),
            ]:
                path.write_text(f"fn make(n:i32)->{signature} {{ {body} }} pub fn main() {{}}")
                self.reject(path, "E0409")

    def test_forwarded_capture(self):
        self.compare("""
            fn add(mut n: i32, x: i32) { n += x }
            pub fn main() {
                let mut n = 8
                let f = |x:i32| { add(mut n, x); n }
                let g = |x:i32| f(x)
                println(g(3))
                println(n)
            }
        """, "11\n11\n")

    def test_indirect_loan_and_escape(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            path.write_text("""
                pub fn main() {
                    let mut n = 8
                    let f = |x:i32| { n += x; n }
                    let g = |x:i32| f(x)
                    n += 1
                    println(g(3))
                }
            """)
            self.reject(path, "E0404")
            path.write_text("""
                fn make(n:i32)->fn(i32)->i32 { relay(|x| x+n) }
                fn relay(f:fn(i32)->i32)->fn(i32)->i32 { f }
                pub fn main() {}
            """)
            self.reject(path, "E0323")

    def test_unused_callback_not_returned(self):
        self.compare("""
            fn relay(f:fn(i32)->i32)->fn(i32)->i32 { inc }
            fn inc(x:i32)->i32 { x + 1 }
            fn make(n:i32)->fn(i32)->i32 { relay(|x| x+n) }
            pub fn main() { let f=make(8); println(f(6)) }
        """, "7\n")

    def test_capture_cannot_escape(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            source = Path(work) / "main.slime"
            source.write_text("""
                fn escape(a: i32) -> fn(i32) -> i32 { |x| x + a }
                pub fn main() { let f = escape(2); println(f(3)) }
            """)
            for compiler in ("SLIME", "Z03_SLIMEC"):
                with self.subTest(compiler=compiler):
                    result = subprocess.run([os.environ[compiler], "check", source], timeout=8,
                                            capture_output=True, text=True)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("E0409", result.stderr + result.stdout)


if __name__ == "__main__":
    unittest.main()
