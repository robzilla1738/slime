"""Choose callbacks at runtime and verify invocation and argument order."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class Callables(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_control(self):
        self.compare("fn mul(v: i32) -> i32 { v * 4 } pub fn main() { println(mul(9)) }", "36\n")

    def test_named_callback(self):
        self.compare("""
            fn plus(x: i32) -> i32 { x + 3 }
            fn mul(x: i32) -> i32 { x * 7 }
            fn twice(f: fn(i32) -> i32, x: i32) -> i32 { f(f(x)) }
            pub fn main() {
                println(twice(plus, 3))
                println(twice(mul, 2))
            }
        """, "9\n98\n")

    def test_bound_callback_and_order(self):
        self.compare("""
            fn minus(a: i32, b: i32) -> i32 { a - b }
            fn in_order(n: i32) -> i32 { println(n); n }
            fn dispatch(f: fn(i32, i32) -> i32) -> i32 { f(in_order(100), in_order(7)) }
            pub fn main() {
                let local = minus
                println(local(7, 3))
                println(dispatch(local))
            }
        """, "4\n100\n7\n93\n")

    def test_imported_and_shadowed(self):
        self.compare("""
            mod libops
            use libops.{next}
            fn choose(a: i32) -> i32 { a - 3 }
            fn apply(choose: fn(i32) -> i32, value: i32) -> i32 { choose(value) }
            pub fn main() {
                println(apply(next, 9))
                println(apply(choose, 9))
            }
        """, "10\n6\n", "pub fn next(a: i32) -> i32 { a + 1 }")

    def test_selection_and_generic_invocation(self):
        self.compare("""
            fn add(x: i32) -> i32 { x + 11 }
            fn sub(x: i32) -> i32 { x - 4 }
            fn pick(flag: bool) -> fn(i32) -> i32 { if flag { add } else { sub } }
            fn apply<T, U>(x: T, f: fn(T) -> U) -> U { f(x) }
            pub fn main() {
                let selected = pick(false)
                println(selected(22))
                println(apply(2, add))
                println(apply(7, pick(true)))
            }
        """, "18\n13\n18\n")

    def test_incompatible_callbacks(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for signature in ("x: bool", "x: i32, y: i32", ""):
                path.write_text(f"fn mismatch({signature}) -> i32 {{ 3 }}\n" + """
                    fn use_it(f: fn(i32) -> i32) -> i32 { f(1) }
                    pub fn main() { println(use_it(mismatch)) }
                """)
                for compiler in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(compiler=compiler, signature=signature):
                        result = subprocess.run([os.environ[compiler], "check", path],
                                                capture_output=True, text=True, timeout=8)
                        self.assertNotEqual(result.returncode, 0)
                        self.assertIn("E0301", result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
