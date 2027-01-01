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

    def test_static_constructor_and_mutable_receiver(self):
        self.compare("""
            struct Slot<T> { value: T }
            impl<T> Slot<T> {
                fn make(x: T) -> Slot<T> { Slot { value: x } }
                fn write(mut self, x: T) { self.value = x }
            }
            pub fn main() {
                let mut q = Slot.make(41i32)
                println(q.value)
                q.write(77i32)
                println(q.value)
            }
        """, "41\n77\n")

    def test_nested_concrete_fields(self):
        self.compare("""
            struct Slot<T> { value: T }
            struct Pair<T> { left: Slot<T>, right: Slot<bool> }
            impl<T> Pair<T> { fn get(take self) -> T { self.left.value } }
            pub fn main() {
                let p = Pair { left: Slot { value: 19i32 }, right: Slot { value: true } }
                println(p.get())
            }
        """, "19\n")

    def test_receiver_ownership(self):
        for code, decl, binding, call in [
            ("E0401", "fn consume(take self) -> T { self.value }", "let",
             "println(q.consume()); println(q.value)"),
            ("E0402", "fn write(mut self, v: T) { self.value = v }", "let",
             "q.write(7i32)"),
            ("E0405", "fn adjust(mut self, mut v: T) { self.value = v }", "let mut",
             "q.adjust(mut q.value)"),
        ]:
            with self.subTest(code=code), tempfile.TemporaryDirectory(dir=".") as work:
                path = Path(work) / "main.slime"
                path.write_text(f"""
                    struct Slot<T> {{ value: T }}
                    impl<T> Slot<T> {{ {decl} }}
                    pub fn main() {{ {binding} q = Slot {{ value: 6i32 }}; {call} }}
                """)
                for exe in ["SLIME", "Z03_SLIMEC"]:
                    result = subprocess.run([os.environ[exe], "check", path], capture_output=True,
                                            text=True, timeout=10)
                    self.assertGreater(result.returncode, 0)
                    if exe == "Z03_SLIMEC":
                        self.assertIn(code, result.stdout)

    def test_returning_branch_view_lifetime(self):
        source = """
            struct Editor { line: String, cursor: i32 }
            impl Editor {
                fn advance(mut self) { self.cursor += 1i32 }
                fn visit(mut self, exit: bool) {
                    let text = self.line.as_str()
                    if exit { self.advance(); return }
                    println(text)
                }
            }
            pub fn main() {
                let mut e = Editor { line: String.from("inside"), cursor: 0i32 }
                e.visit(true)
                e.visit(false)
                println(e.cursor)
            }
        """
        self.compare(source, "inside\n1\n")
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            path.write_text(source.replace("advance(); return", "advance(); println(text); return"))
            result = subprocess.run([os.environ["Z03_SLIMEC"], "check", path], capture_output=True,
                                    text=True, timeout=5)
            self.assertGreater(result.returncode, 0)
            self.assertIn("E0403", result.stdout)

    def test_inherited_copy_bound(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            path.write_text("""
                struct Slot<T> { value: T }
                impl<T: Copy> Slot<T> { fn read(self) -> T { self.value } }
                pub fn main() { let slot = Slot { value: String.from("owned") }; let x = slot.read() }
            """)
            for tool in ["SLIME", "Z03_SLIMEC"]:
                result = subprocess.run([os.environ[tool], "check", path], capture_output=True,
                                        text=True, timeout=5)
                self.assertGreater(result.returncode, 0)
                self.assertIn("E0318", result.stdout + result.stderr)

    def test_unbounded_nominal_substitution(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            path.write_text("""
                struct Link<T> { next: Vec<Link<Option<T>>> }
                pub fn main() {}
            """)
            result = subprocess.run([os.environ["Z03_SLIMEC"], "check", path], capture_output=True,
                                    text=True, timeout=5)
            self.assertGreater(result.returncode, 0)
            self.assertIn("E0408", result.stdout)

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
