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
                if isinstance(module, str):
                    module = {"libops": module}
                for name, text in module.items():
                    (root / f"{name}.slime").write_text(text)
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

    def test_import_order(self):
        self.compare("""
            mod shadow
            mod libops
            use crate.libops.{twice}
            pub fn main() { println(twice(8i32)) }
        """, "8\n", {
            "shadow": "fn twice<T>(x: T) -> i32 { 17i32 }",
            "libops": "pub fn twice<T>(x: T) -> T { x }",
        })

    def test_imported_ordinary_helper(self):
        self.compare("""
            mod shadow
            mod libops
            use crate.libops.{adjust}
            pub fn main() { println(adjust(8i32)) }
        """, "7\n", {
            "shadow": "fn adjust(x: i32) -> i32 { 17i32 }",
            "libops": "pub fn adjust(x: i32) -> i32 { x - 1i32 }",
        })

    def test_const_argument(self):
        self.compare("""
            fn count<T, const N: usize>(a: [T; N]) -> usize { N }
            pub fn main() {
                println(count([4u16, 5u16, 6u16]))
                println(count([9i32, 2i32]))
            }
        """, "3\n2\n")

    def test_identifier_collision(self):
        self.compare("""
            fn sl_instance_0(x: i32) -> i32 { 93i32 }
            fn ident<T>(x: T) -> T { x }
            pub fn main() { println(ident(4i32)); println(sl_instance_0(2i32)) }
        """, "4\n93\n")

    def test_unrelated_private_function(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            root = Path(work)
            (root / "hidden.slime").write_text("fn clamp(x: i32, lo: i32, hi: i32) -> i32 { x }")
            path = root / "main.slime"
            path.write_text("mod hidden\nfn scale(x: f32) -> f32 { clamp(x, 0.0f32, 1.0f32) }")
            result = subprocess.run([os.environ["Z03_SLIMEC"], "check", path],
                                    capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, 0, result.stdout)

    def test_recursive_reuse_and_nested_container(self):
        self.compare("""
            fn recurse<T: Copy>(x: T, n: u32) -> T {
                if n == 0u32 { x } else { recurse(x, n - 1u32) }
            }
            fn wrap<T>(x: T) -> Option<T> { Some(x) }
            fn size<T>(rows: Vec<Vec<T>>) -> usize { rows.len() }
            pub fn main() {
                println(recurse(42i32, 4u32))
                println(recurse(true, 3u32))
                match wrap(66i32) { Some(y) => println(y), None => println(0i32) }
                let mut row: Vec<i32> = Vec.new()
                row.push(5i32)
                let mut rows: Vec<Vec<i32>> = Vec.new()
                rows.push(row)
                println(size(rows))
            }
        """, "42\ntrue\n66\n1\n")

    def test_copy_requirements(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for body in [
                'pub fn main() { println(id(String.from("hi"))) }',
                'pub fn main() { println(id("text")) }',
                'fn f(a: [i32]) { let b = id(a) }',
                'fn f<T>(a: T) { let b = id(a) }',
            ]:
                path.write_text("fn id<T: Copy>(x:T) -> T { x }\n" + body)
                for compiler in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(compiler=compiler, body=body):
                        run = subprocess.run([os.environ[compiler], "check", path],
                                             capture_output=True, text=True, timeout=10)
                        self.assertGreater(run.returncode, 0)
                        self.assertIn("E0318", run.stdout + run.stderr)

    def test_const_length_mismatch(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            path.write_text("""
                fn count<T, const N: usize>(a: [T; N]) -> usize { N }
                pub fn main() { println(count.<i32, 4>([4i32, 5i32])) }
            """)
            run = subprocess.run([os.environ["Z03_SLIMEC"], "check", path],
                                 capture_output=True, text=True, timeout=10)
            self.assertGreater(run.returncode, 0)
            self.assertIn("E0301", run.stdout)

    def test_structural_instantiation_cycle(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for functions in [
                "fn grow<T>(x: T) { grow(Some(x)) }",
                "fn grow<T>(x: T) { again(Some(x)) } fn again<U>(x: U) { grow(x) }",
            ]:
                path.write_text(functions + "\npub fn main() { grow(1i32) }")
                run = subprocess.run([os.environ["Z03_SLIMEC"], "check", path],
                                     capture_output=True, text=True, timeout=5)
                self.assertGreater(run.returncode, 0)
                self.assertIn("E0408", [d["code"] for d in json.loads(run.stdout)["diags"]])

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
