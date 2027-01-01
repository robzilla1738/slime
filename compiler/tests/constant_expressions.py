"""Checked constant arithmetic and dimensions must agree before code generation."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class ConstantExpressions(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_literal_control(self):
        self.compare("""
            const BASE: i32 = -9i32
            pub fn main() { println(BASE) }
        """, "-9\n")

    def test_dependency_and_precedence(self):
        self.compare("""
            const TOTAL: i32 = 5i32 + RATE * 9i32
            const RATE: i32 = -3i32
            const FINAL: i32 = TOTAL / 4i32 - TOTAL % 4i32
            pub fn main() { println(TOTAL); println(FINAL) }
        """, "-22\n-3\n")

    def test_shift_mask_and_unsigned_high_bit(self):
        self.compare("""
            const HI: u64 = 1u64 << 63u32
            const VALUE: u64 = HI | (0xf3u64 & ~0x0fu64)
            const LO: u8 = 0x80u8 << 1u32
            const HALF: i32 = -50i32 >> 2u32
            pub fn main() { println(VALUE); println(LO); println(HALF) }
        """, "9223372036854776048\n0\n-13\n")

    def test_named_width_formula(self):
        self.compare("""
            mod sizes
            use sizes.WIDTH
            fn read(items: [i32; WIDTH]) -> i32 { items[2usize] }
            pub fn main() {
                let items: [i32; WIDTH] = [9i32; WIDTH]
                println(items.len())
                println(read(items))
            }
        """, "3\n9\n", {
            "sizes": "const N: usize = 2usize\npub const WIDTH: usize = (N * 3usize) / 2usize",
        })

    def test_qualified_constants_and_locals(self):
        self.compare("""
            mod dims
            struct Inner { WIDTH: usize }
            const COUNT: usize = dims.WIDTH + 2usize
            pub fn main() {
                let a: [u8; dims.WIDTH] = [2u8; dims.WIDTH]
                println(a.len())
                println(dims.WIDTH)
                println(COUNT)
                let dims = Inner { WIDTH: 7usize }
                println(dims.WIDTH)
            }
        """, "3\n3\n5\n7\n", {"dims": "pub const WIDTH: usize = 1usize + 2usize"})

    def test_block_constants_and_dimension_type(self):
        self.compare("""
            const WIDTH: u8 = 5u8
            pub fn main() {
                println(WIDTH)
                if true {
                    let a: [i32; 1 + WIDTH] = [4i32; 1 + WIDTH]
                    println(a.len())
                    const WIDTH: u8 = BASE + 1u8
                    const BASE: u8 = 1u8
                }
                println(WIDTH)
                let b = [1i32; 1 + 2u8]
                println(b.len())
            }
        """, "5\n3\n5\n3\n")

    def test_inline_dimension_expression(self):
        self.compare("""
            pub fn main() {
                let xs: [u8; 1 + 2] = [4u8; 2usize + 1usize]
                println(xs.len())
            }
        """, "3\n")

    def test_invalid_expressions_stop_at_check(self):
        cases = [
            ("const X: i32 = X", "E0321"),
            ("const X: i32 = Y\nconst Y: i32 = X", "E0321"),
            ("const X: i32 = 10i32 / 0i32", "E0321"),
            ("const X: i32 = 10i32 % 0i32", "E0321"),
            ("const X: i32 = true", "E0321"),
            ("const X: i8 = 128i8", "E0321"),
            ("const X: i8 = 127i8 + 1i8", "E0321"),
            ("const X: i32 = -2147483648i32 / -1i32", "E0321"),
            ("const X: u64 = 18446744073709551615u64 + 1u64", "E0321"),
            ("const X: u64 = 18446744073709551615u64 * 3u64", "E0321"),
            ("const X: u8 = 1u8 << 8u32", "E0321"),
            ("const X: u64 = 5u8 + 3u64", "E0301"),
            ("fn f() { let n = 2usize; let xs = [0i32; n] }", "E0320"),
            ("const N: usize = 2usize\nfn f() { let N = 1usize; let xs = [0i32; N + 2usize] }", "E0320"),
            ("const N: usize = 2usize\nfn f() { let N = 2usize; let xs: [i32; N] = [0i32; 2usize] }", "E0320"),
            ("fn f() { const N: usize = N + 1usize }", "E0321"),
            ("fn f() { const N: usize = 1usize; const N: usize = 2usize }", "E0210"),
            ("fn f() { let xs = [0i32; -1i32] }", "E0320"),
            ("fn f() { let xs = [0i32; true] }", "E0320"),
            ("fn f() { let xs = [0i32; 4294967296u64] }", "E0320"),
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
