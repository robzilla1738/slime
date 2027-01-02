"""Real standard library clients with test discovery confined to their own unit."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class LibraryExecution(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def evaluate(self, source, names):
        p = subprocess.run([os.environ["Z03_SLIMEC"], "test", source, "--json", "--no-record"],
                           capture_output=True, timeout=30, text=True)
        suite = json.loads(p.stdout)
        self.assertEqual(p.returncode, 0, suite)
        self.assertEqual(suite["executed"], len(names))
        self.assertEqual(suite["passed"], len(names))
        self.assertEqual([t["name"] for t in suite["tests"]], names)

    def test_control(self):
        self.compare("pub fn main() { println((-2.5f64).to_i32()) }", "-2\n")

    def test_explicit_truncation(self):
        self.compare("""
            pub fn main() {
                println((-3.875f32).trunc_i32())
                println(8.75f64.trunc_i64())
            }
        """, "-3\n8\n")

    def test_std_module_does_not_pull_in_its_own_suite(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            source = Path(work) / "use_utf8.slime"
            source.write_text("""
                use std.utf8.{Utf8Decoder, Utf8Policy, to_lower_ascii}
                test "client" {
                    let decoder = Utf8Decoder.new(Utf8Policy.Replace)
                    assert decoder.policy == Utf8Policy.Replace
                    assert to_lower_ascii(90u8) == 122u8
                }
            """)
            self.evaluate(source, ["client"])

    def test_ui(self):
        self.evaluate("std/ui.slime", [
            "ui layout hit-testing and widgets emit flat quads",
            "text box inserts a physical space once and composes over selection",
            "text box handles utf8, french, arabic rtl, japanese ime, undo, selection, and clipboard",
            "multiline text box, virtualized 10k list, keyboard focus, themes, and named controls",
            "all desktop controls, keyboard shortcuts, ime cancel, menu bar, context menu, and message box",
            "confirm dialog offers Save, Discard and Cancel choices",
            "TextBoxState edits and navigates extended grapheme clusters intact",
        ])

    def test_iterator_copy_and_control_flow(self):
        self.compare("""
            @copy
            struct Progress { value: i32 }
            impl Progress {
                pub fn next(mut self) -> Option<i32> {
                    if self.value >= 14 { return None }
                    self.value += 3
                    Some(self.value)
                }
            }
            pub fn main() {
                let it = Progress { value: -1 }
                let mut score = 0i32
                for x in it {
                    if x == 5 { continue }
                    if x > 8 { break }
                    score += x
                }
                println(score)
                println(it.value)
            }
        """, "10\n-1\n")

    def test_iterator(self):
        self.evaluate("std/iter.slime", ["std range and repeat iterators"])

    def test_contextual_width(self):
        self.compare("""
            @copy
            struct Pad<const N: usize> { rows: [i32; N] }
            impl<const N: usize> Pad<N> {
                pub fn fill(x: i32) -> Pad<N> { Pad { rows: [x; N] } }
                pub fn score(self, other: Pad<N>) -> i32 {
                    self.rows[0usize] + other.rows[N - 1usize]
                }
            }
            pub fn main() {
                let a: Pad<2> = Pad.fill(12)
                let b: Pad<7> = Pad.fill(87)
                let pending = Pad.fill(13)
                println(a.score(pending))
                println(b.score(Pad.fill(4)))
            }
        """, "25\n91\n")

    def test_simd(self):
        self.evaluate("std/simd.slime", ["arbitrary lane count masks shuffles and ordered reductions"])

    def test_reflected_argument_dispatch(self):
        self.compare("""
            struct Cell<U> { payload: U }
            struct Item { code: i32, valid: bool, scale: f32 }
            fn weight<T>(value: T) -> i32 {
                comptime for field in Cell<T>.fields {
                    if field.ty == "i32" { return 100 }
                    if field.ty == "bool" { return 10 }
                    if field.ty == "f32" { return 1 }
                }
                0
            }
            fn total<R>(row: R) -> i32 {
                let mut score = 0i32
                comptime for field in R.fields {
                    score += weight(row.(field))
                }
                score
            }
            pub fn main() {
                println(total(Item { code: 4, valid: false, scale: 0.25f32 }))
            }
        """, "111\n")

    def test_generic_parse(self):
        self.compare("""
            fn decode<T>(src: str, mut out: T) -> Result<(), FmtError> {
                out = src.parse.<T>()?
                Ok(())
            }
            pub fn main() {
                let mut n = 7i32
                assert decode("-28", mut n).is_ok()
                assert decode("12x", mut n).is_err()
                println(n)
            }
        """, "-28\n")

    def test_serde(self):
        self.evaluate("std/serde.slime", ["serde comptime eq hash json sql"])


if __name__ == "__main__":
    unittest.main()
