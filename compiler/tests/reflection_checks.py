"""Check generic reflection without losing comparison and scope diagnostics."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class Reflection(unittest.TestCase):
    def check(self, text, expected=None):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "input.slime"
            path.write_text(text)
            proc = subprocess.run([os.environ["Z03_SLIMEC"], "check", path],
                                  capture_output=True, text=True, timeout=10)
            errors = json.loads(proc.stdout)["diags"]
            if expected:
                self.assertGreater(proc.returncode, 0)
                self.assertIn(expected, [d["code"] for d in errors])
            else:
                self.assertEqual(proc.returncode, 0, errors)

    def compare(self, program, expected):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "reflect.slime"
            binary = Path(work) / "native"
            path.write_text(program)
            exe = os.environ["Z03_SLIMEC"]
            for engine, command in [
                ("seed", [os.environ["SLIME"], "run", path]),
                ("interpreter", [exe, "run", path]),
                ("compiled", [binary]),
            ]:
                with self.subTest(engine=engine):
                    if engine == "compiled":
                        subprocess.run([exe, "build", path, "--rt", "compiler/rt/slime_selfhost_rt.c",
                                        "-o", binary], check=True, timeout=15)
                    result = subprocess.run(command, capture_output=True, text=True, timeout=10)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(result.stdout, expected)

    def test_project_and_nested_variants(self):
        self.compare("""
@copy
struct Entry { key: i32, value: i32 }
enum Event { Empty, At(i32), Pos { x: i32, y: i32 } }
fn sum(mut e: Entry) -> i32 {
    let mut total = 0i32
    comptime for f in Entry.fields {
        println(f.name)
        println(f.index)
        println(f.ty)
        println(f.is_copy)
        e.(f) += 3i32
        total += e.(f)
    }
    total
}
pub fn main() {
    let mut e = Entry { key: 21i32, value: 15i32 }
    println(sum(mut e))
    println(e.value)
    comptime for v in Event.variants {
        println(v.name)
        println(v.index)
        println(v.field_count)
        comptime for f in v.fields { println(f.name); println(f.ty) }
    }
}
        """, "key\n0\ni32\ntrue\nvalue\n1\ni32\ntrue\n42\n18\n"
             "Empty\n0\n0\nAt\n1\n1\n0\ni32\nPos\n2\n2\nx\ni32\ny\ni32\n")

    def test_declaration_order(self):
        self.compare("""
            struct Header { z: u8, a: i32 }
            pub fn main() {
                let mut n = 0usize
                comptime for f in Header.fields {
                    println(f.name)
                    println(f.ty)
                    n += 1usize
                }
                println(n)
            }
        """, "z\nu8\na\ni32\n2\n")

    def test_descriptor_escape(self):
        self.check("struct P { x: i32 } fn bad() { comptime for f in P.fields { let x = f } }", "E0313")

    def test_generic_schema(self):
        self.check("""
            struct Wrap<T> { value: T }
            fn names<T>(v: T) {
                comptime for f in Wrap<Vec<T>>.fields { let s: str = f.name }
                comptime for variant in T.variants {
                    let s: str = variant.name
                    comptime for field in variant.fields { let t: str = field.ty }
                }
            }
        """)

    def test_invalid_descriptors(self):
        self.check("fn f<T>() { comptime for f in T.variants { let n: bool = f.name } }", "E0301")
        self.check("fn f<T>() { comptime for f in Missing<T>.fields {} }", "E0302")
        self.check("fn f<T>() { comptime for f in Wrap<Unknown>.fields {} } struct Wrap<T> { x: T }", "E0302")
        self.check("fn main() { let bad = 1 < 2 < 3 }", "E0108")


if __name__ == "__main__":
    unittest.main()
