"""Check Copy bounds, move-only controls, and mutable slice parameters."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class CopyBounds(unittest.TestCase):
    def check(self, program, expected=None):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "case.slime"
            path.write_text(program)
            run = subprocess.run([os.environ["Z03_SLIMEC"], "check", path],
                                 capture_output=True, text=True, timeout=10)
            diagnostics = json.loads(run.stdout)["diags"]
            if expected:
                self.assertGreater(run.returncode, 0)
                self.assertIn(expected, [d["code"] for d in diagnostics])
            else:
                self.assertEqual(run.returncode, 0, diagnostics)
                self.assertEqual(diagnostics, [])

    def test_copy_bounds(self):
        for bound in ("Copy", "Ord", "Eq + Copy"):
            with self.subTest(bound=bound):
                self.check(f"""
                    fn replace<T: {bound}>(mut data: Vec<T>, x: T) -> T {{
                        let old = data[0usize]
                        data[0usize] = x
                        old
                    }}
                """)

    def test_copy_struct(self):
        self.check("""
            @copy
            struct Pair<T> { x: T, y: T }
            fn replace<T: Copy>(mut data: Vec<Pair<T>>, p: Pair<T>) -> T {
                let old = data[0usize]
                data[0usize] = p
                old.x
            }
        """)

    def test_not_copy(self):
        self.check("""
            fn pick<T: Copy>(x: T) -> T { x }
            fn read<T>(mut data: Vec<T>, x: T) -> T {
                let old = data[0usize]
                data[0usize] = x
                old
            }
        """, "E0403")
        self.check("""
            struct Owned<T> { x: T }
            fn read<T: Copy>(mut data: Vec<Owned<T>>, x: Owned<T>) -> T {
                let old = data[0usize]
                data[0usize] = x
                old.x
            }
        """, "E0403")

    def test_slice(self):
        self.check("fn set(a: mut [u8]) { a[0usize] = 1u8 }")
        self.check("fn set(a: [u8]) { a[0usize] = 1u8 }", "E0402")
        self.check("fn set(a: mut [u8], b: mut [u8]) { a = b }", "E0402")

    def test_copy_is_bound_to_the_defining_module(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            root = Path(work)
            record = "pub struct Token { value: i32 }"
            consume = """
                pub fn consume(mut source: Vec<Token>, next: Token) -> i32 {
                    let old = source[0usize]
                    source[0usize] = next
                    old.value
                }
            """
            (root / "extra.slime").write_text("@copy\n" + record)
            (root / "owned.slime").write_text(record)
            entry = root / "main.slime"
            for modules in ("mod extra\nmod owned", "mod owned\nmod extra"):
                entry.write_text(modules + "\nmod other\npub fn main() {}")
                for declaration, copy in [
                    (record, False), ("@copy\n" + record, True),
                    ("use crate.owned.{Token}", False), ("use crate.extra.{Token}", True),
                    ("use crate.owned.*", False), ("use crate.extra.*", True),
                ]:
                    with self.subTest(modules=modules, declaration=declaration):
                        (root / "other.slime").write_text(declaration + "\n" + consume)
                        run = subprocess.run([os.environ["Z03_SLIMEC"], "check", entry],
                                             capture_output=True, text=True, timeout=10)
                        diagnostics = json.loads(run.stdout)["diags"]
                        if copy:
                            self.assertEqual(run.returncode, 0, diagnostics)
                        else:
                            self.assertGreater(run.returncode, 0)
                            self.assertIn("E0403", [d["code"] for d in diagnostics])

    def test_overlapping_and_disjoint_fields(self):
        program = """
            struct Pair { x: i32, y: i32 }
            fn set(mut x: i32, mut y: i32) {}
            fn edit(mut x: Pair, mut y: i32) {}
            fn f(mut p: Pair) { BODY }
        """
        self.check(program.replace("BODY", "set(mut p.x, mut p.y)"))
        self.check(program.replace("BODY", "set(mut p.x, mut p.x)"), "E0405")
        self.check(program.replace("BODY", "edit(mut p, mut p.y)"), "E0405")

    def test_overlapping_indices(self):
        program = """
            struct Row { data: [i32; 3], next: [i32; 3] }
            fn set(mut x: i32, mut y: i32) {}
            fn f(mut p: Row, i: usize, j: usize) { set(mut p.data[A], mut p.B) }
        """
        for left, right, expected in [
            ("i", "next[i]", None),
            ("2usize", "data[0x1usize]", None),
            ("0b1usize", "data[1usize]", "E0405"),
            ("1usize", "data[1usize]", "E0405"),
            ("i", "data[j]", "E0405"),
            ("i", "data[2usize]", "E0405"),
        ]:
            with self.subTest(left=left, right=right):
                self.check(program.replace("[A]", "[" + left + "]").replace(".B", "." + right), expected)

    def test_distinct_struct_fields(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            root = Path(work)
            path = root / "main.slime"
            for order in ("mod first\nmod second", "mod second\nmod first"):
                path.write_text(order)
                (root / "first.slime").write_text("struct Motion { x: [i32; 16] }")
                (root / "second.slime").write_text("""
                    struct Motion { x: i32 }
                    fn value(m: Motion) -> i32 { m.x + 2i32 }
                """)
                run = subprocess.run([os.environ["Z03_SLIMEC"], "check", path],
                                     capture_output=True, text=True, timeout=10)
                self.assertEqual(run.returncode, 0, run.stdout)

    def test_check_child_keeps_declared_parent_context(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            root = Path(work)
            (root / "lib.slime").write_text("mod common\nmod decoder")
            (root / "common.slime").write_text("pub fn size() -> usize { 8usize }")
            path = root / "decoder.slime"
            source = "use super.common.size\nfn length() -> usize { let n = size(); let m = n; n + m }"
            for body, ok in ((source, True), (source.replace("n + m", "true"), False)):
                path.write_text(body)
                proc = subprocess.run([os.environ["Z03_SLIMEC"], "check", path],
                                      capture_output=True, text=True, timeout=10)
                report = json.loads(proc.stdout)
                self.assertEqual(report["modules"], 3)
                if ok:
                    self.assertEqual(proc.returncode, 0, report)
                else:
                    self.assertIn("E0301", [e["code"] for e in report["diags"]])
            stray = root / "other.slime"
            stray.write_text("use super.common.size\nfn f() -> usize { true }")
            proc = subprocess.run([os.environ["Z03_SLIMEC"], "check", stray],
                                  capture_output=True, text=True, timeout=10)
            self.assertEqual(json.loads(proc.stdout)["modules"], 1)
            self.assertGreater(proc.returncode, 0)

    def test_generic_array_field(self):
        template = """
            ATTR
            struct Storage<Value, const Count: usize> { cells: [Value; Count] }
            fn replace<T, const N: usize>(mut xs: Storage<T, N>, value: T) -> T {
                let old = xs.cells[0usize]
                xs.cells[0usize] = value
                old
            }
        """
        self.check(template.replace("ATTR", "@copy"))
        self.check(template.replace("ATTR", ""), "E0403")
        self.check("""
            @copy
            struct Storage<Value, const Count: usize> { cells: [Value; Count] }
            fn bad(mut xs: Storage<String, 2>, item: String) -> String {
                let old = xs.cells[0usize]
                xs.cells[0usize] = item
                old
            }
        """, "E_COPY_INVALID")
        self.check("""
            struct Boxed<T> { value: T }
            fn bad(x: Boxed<i32>) -> bool { x.value }
        """, "E0301")

    def test_grouped_super_import(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            root = Path(work)
            entry = root / "main.slime"
            record = "pub struct Token { value: i32 }"
            (root / "extra.slime").write_text("@copy\n" + record)
            (root / "child.slime").write_text("""
                use super.{Token}
                fn replace(mut xs: Vec<Token>, item: Token) -> i32 {
                    let old = xs[0usize]
                    xs[0usize] = item
                    old.value
                }
            """)
            for attr in ("", "@copy\n"):
                entry.write_text("mod extra\nmod child\n" + attr + record)
                run = subprocess.run([os.environ["Z03_SLIMEC"], "check", entry],
                                     capture_output=True, text=True, timeout=10)
                diagnostics = json.loads(run.stdout)["diags"]
                if attr:
                    self.assertEqual(run.returncode, 0, diagnostics)
                else:
                    self.assertGreater(run.returncode, 0)
                    self.assertIn("E0403", [d["code"] for d in diagnostics])

    def test_inner_break_still_reaches_outer_backedge(self):
        self.check("""
            fn consume(take old: String) {}
            fn invalid(flag: bool) {
                let mut x = String.new()
                while flag {
                    consume(take x)
                    loop { break }
                }
            }
        """, "E0404")

    def test_generic_shadows_nominal(self):
        self.check("""
            @copy
            struct T { x: i32 }
            fn read<T>(mut data: Vec<T>, x: T) -> T {
                let old = data[0usize]
                data[0usize] = x
                old
            }
        """, "E0403")

    def test_invalid_float_cast(self):
        self.check("pub fn main() { println((-128.25f64).to_i8()) }", "E0310")

    def test_method_does_not_override_free_function(self):
        self.check("""
            struct State { n: f32 }
            impl State { pub fn clamp(mut self, height: f32) { self.n = height } }
            fn free(x: f32) -> f32 { clamp(x, 0.0f32, 1.0f32) }
        """)
        self.check("fn set(mut x: i32) {} fn bad() { let mut x = 1i32; set(x) }", "E0406")

    def test_reinitialize_before_loop_backedge(self):
        self.check("""
            fn replace(take old: String) -> String { String.from("again") }
            fn ok(flag: bool) {
                let mut x = String.new()
                while flag { let tmp = replace(take x); x = tmp }
                println(x)
            }
        """)
        self.check("""
            fn consume(take old: String) {}
            fn invalid(flag: bool) {
                let mut x = String.new()
                while flag {
                    consume(take x)
                    if flag { continue }
                    x = String.new()
                }
            }
        """, "E0404")
        self.check("""
            fn consume(take old: String) {}
            fn invalid(flag: bool) {
                let mut x = String.new()
                while flag {
                    consume(take x)
                    if flag { break }
                    x = String.new()
                }
                println(x)
            }
        """, "E0401")

    def test_rebinding_a_slice_preserves_its_owner(self):
        self.check("fn ok(s: str) { let mut r = s; let next = r[1usize..]; r = next; println(next) }")
        self.check("""
            fn bad() {
                let mut text = String.from("word")
                let first = text.as_str()
                let next = first[1usize..]
                text = String.new()
                println(next)
            }
        """, "E0403")

    def test_final_three_standard_sources(self):
        for path in ("std/ui.slime", "std/serde.slime", "std/http.slime"):
            with self.subTest(path=path):
                subprocess.run([os.environ["Z03_SLIMEC"], "check", path], check=True,
                               capture_output=True, text=True, timeout=10)

    def test_library(self):
        for path in ("std/ring.slime", "std/ordered_map.slime", "std/slotmap.slime",
                     "std/smallvec.slime", "packages/media/src/webp.slime",
                     "packages/dispatch_live/src/lib.slime", "packages/dsp_ring/src/lib.slime"):
            with self.subTest(path=path):
                subprocess.run([os.environ["Z03_SLIMEC"], "check", path], check=True,
                               capture_output=True, text=True, timeout=10)


if __name__ == "__main__":
    unittest.main()
