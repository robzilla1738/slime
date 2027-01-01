"""Independent results for concrete instantiations of generic free functions."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class GenericCalls(unittest.TestCase):
    def compare(self, source, expected, module=None):
        with tempfile.TemporaryDirectory(dir=".") as work:
            root = Path(work)
            path = root / "main.slime"
            binary = root / "native"
            path.write_text(source)
            if module:
                (root / "libops.slime").write_text(module)
                (root / "slime.toml").write_text("""
                    [package]
                    name = "generic_calls"
                    version = "0.1.0"
                    edition = "0.5"
                    [[bin]]
                    name = "main"
                    path = "main.slime"
                """)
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

    def test_recursive_instantiation(self):
        self.compare("""
            fn id<T>(x: T) -> T { x }
            fn through<V>(value: V) -> V { let mid: V = id(value); mid }
            pub fn main() {
                println(through(42i32))
                println(through("hello"))
                println(id.<bool>(true))
                println(id(18446744073709551615u64))
                println(through(7i32))
            }
        """, "42\nhello\ntrue\n18446744073709551615\n7\n")

    def test_generic_reflection(self):
        self.compare("""
            @copy
            struct Pair { a: i32, b: i32 }
            struct Flag { enabled: bool }
            fn describe<T>(x: T) {
                comptime for f in T.fields {
                    println(f.name)
                    println(x.(f))
                }
            }
            pub fn main() {
                describe(Pair { a: 20i32, b: 22i32 })
                describe(Flag { enabled: true })
            }
        """, "a\n20\nb\n22\nenabled\ntrue\n")

    def test_capture_const_array_element(self):
        self.compare("""
            fn first<T: Copy, const N: usize>(a: [T; N]) -> T { a[0usize] }
            pub fn main() {
                println(first([17i32, 99i32]))
                println(first([true, false, false]))
            }
        """, "17\ntrue\n")

    def test_generic_module(self):
        self.compare("""
            mod libops
            fn pick(x: i32) -> i32 { x + 1i32 }
            pub fn main() {
                println(pick(8i32))
                println(libops.pick(8i32))
                println(libops.pick(false))
            }
        """, "9\n8\nfalse\n", "pub fn pick<T>(x: T) -> T { x }")

    def test_contradictory_arguments(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            path.write_text("""
                fn choose<T>(x: T, y: T) -> T { x }
                pub fn main() { println(choose(2i32, true)) }
            """)
            run = subprocess.run([os.environ["Z03_SLIMEC"], "check", path],
                                 capture_output=True, text=True, timeout=10)
            self.assertGreater(run.returncode, 0)
            self.assertIn("E0301", [d["code"] for d in json.loads(run.stdout)["diags"]])


if __name__ == "__main__":
    unittest.main()
