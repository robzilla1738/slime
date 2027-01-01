"""Scope guards must see lexical bindings at exit, including unwinding."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class Cleanup(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_explicit_control(self):
        self.compare("""
            pub fn main() { println(2i32); println(1i32) }
        """, "2\n1\n")

    def test_lexical_order_and_shadowing(self):
        self.compare("""
            pub fn main() {
                let mut n = 1i32
                defer println(n)
                if true {
                    defer println(n)
                    let n = 8i32
                    defer println(n)
                    println(0i32)
                }
                n = 7i32
                defer { defer println(6i32); println(5i32) }
                println(9i32)
            }
        """, "0\n8\n1\n9\n5\n6\n7\n")

    def test_capture_mutable_param_and_return_value(self):
        self.compare("""
            fn change(mut n: i32) -> i32 {
                defer { n = n + 100i32 }
                n = n + 2i32
                n
            }
            pub fn main() {
                let mut n = 3i32
                let before = change(mut n)
                println(before)
                println(n)
            }
        """, "5\n105\n")

    def test_loop_exits(self):
        self.compare("""
            pub fn main() {
                defer println("end")
                let mut i = 0i32
                while i < 5i32 {
                    i = i + 1i32
                    defer println(i)
                    if i == 1i32 { defer println(11i32); continue }
                    if i == 3i32 { defer println(33i32); break }
                    println(22i32)
                }
            }
        """, "11\n1\n22\n2\n33\n3\nend\n")

    def test_propagation_and_return(self):
        self.compare("""
            fn sample(x: i32) -> Result<i32, i32> {
                if x == 0i32 { return Err(17i32) }
                Ok(x)
            }
            fn run(n: i32) -> Result<i32, i32> {
                defer println(1i32)
                errdefer println(2i32)
                if n == 3i32 {
                    defer println(3i32)
                    return Err(13i32)
                }
                let k = sample(n)?
                defer println(4i32)
                Ok(k)
            }
            fn show(r: Result<i32, i32>) { match r { Ok(n) => println(n), Err(e) => println(e) } }
            pub fn main() { show(run(0i32)); show(run(3i32)); show(run(7i32)) }
        """, "2\n1\n17\n3\n2\n1\n13\n4\n1\n7\n")

    def test_implicit_option(self):
        self.compare("""
            fn f(ok: bool) -> Option<i32> {
                defer println(1i32)
                errdefer println(2i32)
                if ok { Some(8i32) } else { None }
            }
            pub fn main() { let _ = f(true); let _ = f(false) }
        """, "1\n2\n1\n")

    def test_trap_across_calls(self):
        source = """
            fn fail() -> Option<i32> {
                defer println("inner")
                errdefer println("error")
                assert(false)
                None
            }
            pub fn main() {
                defer println("outer")
                let _ = fail()
            }
        """
        self.check_trap(source, "error\ninner\nouter\n")

    def test_trapping_mutation_is_visible_on_unwind(self):
        source = """
            fn stop(mut x: i32) {
                defer { x = x + 2i32 }
                x = 40i32
                assert(false)
            }
            pub fn main() {
                let mut n = 3i32
                defer println(n)
                stop(mut n)
            }
        """
        self.check_trap(source, "42\n")

    def check_trap(self, source, expected):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            path.write_text(source)
            binary = path.with_suffix("")
            stage = os.environ["Z03_SLIMEC"]
            subprocess.run([stage, "build", path, "--rt", "compiler/rt/slime_selfhost_rt.c",
                            "-o", binary], check=True, timeout=15)
            for command in ([stage, "run", path], [binary]):
                with self.subTest(command=command):
                    run = subprocess.run(command, capture_output=True, text=True, timeout=10)
                    self.assertNotEqual(run.returncode, 0)
                    self.assertIn("assert", run.stderr)
                    self.assertEqual(run.stdout, expected)

    def test_deferred_take_follows_reads(self):
        self.compare("""
            fn consume(take x: String) { println(x) }
            pub fn main() {
                let s = String.from("once")
                println(s)
                defer consume(take s)
            }
        """, "once\nonce\n")

    def test_labelled_jump(self):
        self.compare("""
            pub fn main() {
                'outer: for i in 0i32..4i32 {
                    defer println(i)
                    for j in 10i32..12i32 {
                        defer println(j)
                        if i == 0i32 { continue 'outer }
                        break 'outer
                    }
                }
            }
        """, "10\n0\n10\n1\n")

    def test_invalid_cleanup(self):
        cases = [
            ('fn consume(take x: String) { println(x) }\n'
             'fn f() { let s = String.from("test"); defer println(s); consume(take s) }', "E_USE_AFTER_MOVE"),
            ('fn consume(take x: String) { println(x) }\n'
             'fn f() { let s = String.from("test"); defer consume(take s); println(s) }', "E0407"),
            ("fn f() { errdefer println(1i32) }", "E0313"),
            ("fn f() { defer { return } }", "E0314"),
            ("fn f() { loop { defer { break }; break } }", "E0314"),
            ("fn f() { loop { defer { continue }; break } }", "E0314"),
            ("fn f() -> Option<i32> { defer { let a = Some(2i32)? }; None }", "E0313"),
        ]
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for source, code in cases:
                path.write_text(source + "\npub fn main() {}")
                for compiler in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(compiler=compiler, source=source):
                        run = subprocess.run([os.environ[compiler], "check", path],
                                             capture_output=True, text=True, timeout=10)
                        self.assertEqual(run.returncode, 1, run.stderr)
                        if compiler == "SLIME":
                            self.assertIn(code, run.stdout + run.stderr)
                        else:
                            self.assertIn(code, [d["code"] for d in json.loads(run.stdout)["diags"]])


if __name__ == "__main__":
    unittest.main()
