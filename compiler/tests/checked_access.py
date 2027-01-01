"""Compare independently expected results, including trap classes, across engines."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class CheckedAccess(unittest.TestCase):
    def check_program(self, text, *, stdout=None, trap=None, vm=True):
        with tempfile.TemporaryDirectory(dir=".") as work:
            source = Path(work) / "fixture.slime"
            binary = Path(work) / "fixture"
            source.write_text(text)
            seed = os.environ["SLIME"]
            compiler = os.environ["Z03_SLIMEC"]
            subprocess.run([compiler, "build", source, "--rt", "compiler/rt/slime_selfhost_rt.c",
                            "-o", binary], check=True)
            engines = {"seed": [seed, "run", source], "native": [binary]}
            if vm:
                engines["vm"] = [compiler, "run", source]
            for engine, args in engines.items():
                with self.subTest(engine=engine, program=text):
                    run = subprocess.run(args, capture_output=True, text=True, timeout=10)
                    if trap:
                        self.assertGreater(run.returncode, 0, run.stdout)
                        self.assertIn(trap[0 if engine == "seed" else 1], run.stderr)
                    else:
                        self.assertEqual(run.returncode, 0, run.stderr)
                        self.assertEqual(run.stdout, stdout)

    def test_boundaries(self):
        self.check_program("""
            pub fn main() {
                let a = [4i32, 6i32]
                let mut v: Vec<i32> = Vec.new()
                v.push(a[1usize])
                println(v[0usize])
                v[0usize] = 7i32
                println(v[0usize])
                let n = 255u32
                println(n.to_u8())
                let m = -128i32
                println(m.to_i8())
            }
        """, stdout="6\n7\n255\n-128\n")

    def test_guarded_rhs(self):
        self.check_program("""
            pub fn main() {
                let a = [5i32]
                let n = 1usize
                let ok = n < a.len() && match a[n] { 5i32 => true, _ => false }
                let skip = n >= a.len() || match a[n] { 5i32 => false, _ => true }
                println(ok)
                println(skip)
            }
        """, stdout="false\ntrue\n")

    def test_out_of_bounds(self):
        for init, index in [("let mut v = [1i32, 2i32]", "2usize"),
                            ("let mut v: Vec<i32> = Vec.new(); v.push(1i32)", "1usize")]:
            for body in ["println(v[i])", "v[i] = 3i32; println(v[0usize])"]:
                self.check_program(f"pub fn main() {{ {init}; let i = {index}; {body} }}",
                                   trap=("OutOfBounds", "index out of bounds"))

    def test_cast_overflow(self):
        for value, target in [("128i32", "i8"), ("-1i32", "u32"), ("256u32", "u8"),
                              ("4294967296u64", "u32"), ("2147483648u32", "i32"),
                              ("18446744073709551615u64", "i64"), ("4294967296.0f64", "u32")]:
            self.check_program(f"pub fn main() {{ let n = {value}; println(n.to_{target}()) }}",
                               trap=("IntegerOverflow", "cast overflow"),
                               vm=value not in {"18446744073709551615u64", "4294967296.0f64"})

    def test_slice_bounds(self):
        for init in ["let v = [10i32, 20i32]", 'let v = "ab".as_bytes()']:
            self.check_program(f"pub fn main() {{ {init}; let s = v[1usize..]; println(s.len()); println(s[0usize]) }}",
                               stdout="1\n20\n" if "10i32" in init else "1\n98\n")
            self.check_program(f"pub fn main() {{ {init}; let s = v[1usize..3usize]; println(s.len()) }}",
                               trap=("OutOfBounds", "slice out of bounds"))

    def test_inclusive_and_utf8_slices(self):
        self.check_program("""
            pub fn main() {
                let mut v: Vec<i32> = Vec.new()
                v.push(6i32)
                v.push(7i32)
                let part = v.as_slice()[1usize..=1usize]
                println(part.len())
                println(part[0usize])
                let s = "café"
                println(s[3usize..])
            }
        """, stdout="1\n7\né\n")
        self.check_program('pub fn main() { let v = "é"; println(v[0usize..1usize]) }',
                           trap=("OutOfBounds", "slice out of bounds"))


if __name__ == "__main__":
    unittest.main()
