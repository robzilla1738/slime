"""Nominal generic layouts and methods from the caller's and owner's modules."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class GenericReceivers(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_control(self):
        self.compare("""
            struct Counter { n: i32 }
            fn identity<T>(x: T) -> T { x }
            pub fn main() { let c = Counter { n: 29i32 }; println(identity(c.n)) }
        """, "29\n")

    def test_plain_receiver(self):
        self.compare("""
            struct Counter { n: i32 }
            impl Counter { fn number(self) -> i32 { self.n } }
            pub fn main() { let c = Counter { n: 34i32 }; println(c.number()) }
        """, "34\n")

    def test_two_concrete_layouts_and_method_argument(self):
        self.compare("""
            struct Cell<T> { value: T }
            impl<T> Cell<T> {
                fn read(take self) -> T { self.value }
                fn project<U>(self, y: U) -> U { y }
            }
            pub fn main() {
                let a = Cell { value: 17i32 }
                let b: Cell<bool> = Cell { value: true }
                println(a.project(23u64))
                println(a.read())
                println(b.read())
            }
        """, "23\n17\ntrue\n")

    def test_returned_generic_struct(self):
        self.compare("""
            struct Cell<T> { value: T }
            fn build<U>(x: U) -> Cell<U> { Cell { value: x } }
            fn read<A>(cell: Cell<A>) -> A { cell.value }
            pub fn main() {
                println(read(build(18446744073709551615u64)))
                println(read(build(true)))
            }
        """, "18446744073709551615\ntrue\n")

    def test_imported_receiver_with_helper(self):
        self.compare("""
            mod libops
            use crate.libops.{Cell, build}
            fn transform(x: i32) -> i32 { x - 1i32 }
            pub fn main() {
                let a = build(21i32)
                println(a.value_of())
                let b = build(false)
                println(b.value_of())
            }
        """, "21\nfalse\n", """
            pub struct Cell<T> { pub value: T }
            fn transform<A>(x: A) -> A { x }
            pub fn build<T>(x: T) -> Cell<T> { Cell { value: x } }
            impl<T> Cell<T> {
                pub fn value_of(take self) -> T { transform(self.value) }
            }
        """)

    def test_receiver_argument_conflict(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            path.write_text("""
                struct Cell<T> { value: T }
                impl<T> Cell<T> { fn choose(self, v: T) -> T { v } }
                pub fn main() { let c = Cell { value: 12i32 }; println(c.choose(true)) }
            """)
            for exe in ["SLIME", "Z03_SLIMEC"]:
                with self.subTest(compiler=exe):
                    result = subprocess.run([os.environ[exe], "check", path], capture_output=True,
                                            text=True, timeout=10)
                    self.assertGreater(result.returncode, 0)
                    self.assertIn("E0301", result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
