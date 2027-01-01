"""Run concrete payloads and unmodified package sources on all three paths."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class NominalExecution(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_control(self):
        self.compare("""
            struct Sample<T> { x: T }
            pub fn main() { let s = Sample { x: 6i32 }; println(s.x) }
        """, "6\n")

    def test_signed_minima(self):
        self.compare("""
            const LEAST: i32 = -2147483648i32
            pub fn main() {
                println(-128i8)
                println(LEAST)
                let lo = -9223372036854775808i64
                println(lo)
            }
        """, "-128\n-2147483648\n-9223372036854775808\n")

    def test_literal_spelling_distinct_from_instantiation(self):
        self.compare("""
            struct Pair<T> { item: T }
            struct Pair_i32_ { flag: bool }
            pub fn main() {
                let p = Pair { item: 6i32 }
                let q = Pair_i32_ { flag: true }
                println(p.item)
                println(q.flag)
            }
        """, "6\ntrue\n")

    def test_infer_branch_local_tail(self):
        self.compare("""
            pub fn main() {
                let chosen = if true {
                    let value = 42i32
                    value
                } else { 1i32 }
                println(chosen)
            }
        """, "42\n")

    def test_infer_vector_from_branch_local(self):
        self.compare("""
            pub fn main() {
                let chosen = if true {
                    let mut values: Vec<i32> = Vec.new()
                    values.push(42i32)
                    values
                } else { Vec.new() }
                println(chosen[0usize])
            }
        """, "42\n")

    def test_inferred_match_result(self):
        self.compare("""
            enum Flag { Yes, No }
            pub fn main() {
                let f = Flag.No
                println(match f { Flag.Yes => 5i32, Flag.No => 6i32 })
            }
        """, "6\n")

    def test_generic_enum_argument_and_unit(self):
        self.compare("""
            enum Message<T> { Empty, Value(T) }
            fn pick<T>(take m: Message<T>, alt: T) -> T {
                match m { Message.Value(v) => v, Message.Empty => alt }
            }
            pub fn main() {
                let a = Message.Value(87i32)
                let b: Message<bool> = Message.Empty
                println(pick(take a, 17i32))
                println(pick(take b, true))
            }
        """, "87\ntrue\n")

    def test_shorthand_variant_bounds_each_payload(self):
        self.compare("""
            enum Choice<L,R> { A(L), B(R) }
            fn choose(x: Choice<i32,bool>) -> i32 {
                match x { Choice.A(n) => n, Choice.B(b) => if b {1i32} else {0i32} }
            }
            pub fn main() {
                let a: Choice<i32,bool> = .A(21i32)
                let b: Choice<i32,bool> = .B(true)
                println(choose(a) + choose(b))
            }
        """, "22\n")

    def test_shorthand_rejects_conflicting_payload(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            path.write_text("""
                enum Entry<T> { Item(T), Missing }
                pub fn main() { let x: Entry<bool> = .Item(12i32) }
            """)
            for compiler in ("SLIME", "Z03_SLIMEC"):
                with self.subTest(compiler=compiler):
                    result = subprocess.run([os.environ[compiler], "check", path],
                                            capture_output=True, text=True, timeout=10)
                    self.assertGreater(result.returncode, 0)
                    self.assertIn("E0301", result.stdout + result.stderr)

    def test_two_private_definitions_share_a_spelling(self):
        self.compare("""
            mod red
            mod green
            pub fn main() { println(red.read()); println(green.read()) }
        """, "36\ntrue\n", {
            "red": """
                struct Cell<T> { value: T }
                pub fn read() -> i32 { let c = Cell { value: 36i32 }; c.value }
            """,
            "green": """
                struct Cell<T> { enabled: T, count: i32 }
                pub fn read() -> bool { let c = Cell { enabled: true, count: 2i32 }; c.enabled }
            """,
        })

    def test_imported_and_local_constant_spelling(self):
        self.compare("""
            mod red
            mod blue
            use red.LEVEL
            pub fn main() { println(LEVEL); println(blue.read()) }
        """, "-31\n12\n", {
            "red": "pub const LEVEL: i32 = -31i32",
            "blue": """
                const LEVEL: i32 = 12i32
                pub fn read() -> i32 { LEVEL }
            """,
        })

    def test_private_generic_enums(self):
        self.compare("""
            mod red
            mod blue
            pub fn main() { println(red.read()); println(blue.read()) }
        """, "11\nfalse\n", {
            "red": """
                enum Entry<T> { Empty, Int(T) }
                pub fn read() -> i32 {
                    let e = Entry.Int(11i32)
                    match e { Entry.Empty => 0i32, Entry.Int(n) => n }
                }
            """,
            "blue": """
                enum Entry<T> { Bool(T), Empty }
                pub fn read() -> bool {
                    let e: Entry<bool> = .Bool(false)
                    match e { Entry.Empty => true, Entry.Bool(b) => b }
                }
            """,
        })

    def test_fixed_point_package(self):
        source = Path("packages/fixed_q16/src/lib.slime").read_text()
        self.compare(source + """
            pub fn main() {
                let x = Q16.from_int(4i32)
                let y = Q16.from_int(3i32)
                println(x.add_sat(y).to_int_trunc())
                println(x.mul_sat(y).to_int_trunc())
                println(Q16.from_int(99999i32).raw)
                println(Q16.from_int(-99999i32).raw)
            }
        """, "7\n12\n2147483647\n-2147483648\n")

    def test_dsp_package(self):
        source = Path("packages/dsp_ring/src/lib.slime").read_text()
        # 3 from ring wrap, 10 + 12 from delay sums, 2 + 2.5 from the filter.
        self.compare(source + "\npub fn main() { println(run_dsp_kernel()) }", "2950\n")


if __name__ == "__main__":
    unittest.main()
