"""Differential diagnostics for malformed constructors, patterns and literals."""
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest


DECLARATIONS = """
enum Msg { Wait, Ok(i32), Pair { n: i32, flag: bool } }
enum Other { Wait, Count(u8) }
enum Entry<T> { Value(T), Empty }
struct Item { id: i32 }
"""

CASES = [
    ("let x: Msg = Msg.Ok(8i32)", []),
    ("let x: Entry<u8> = .Value(23)", []),
    ("let x: Entry<u8> = Entry.Value(23)", []),
    ("let x = Other.Count(123)", []),
    ("let x = Other.Count(256)", ["E0319"]),
    ("let x: Entry<i8> = .Value(-128)", []),
    ("let x: Msg = Msg.Pair {n: 2i32, flag: true}", []),
    ("let x: Msg = Msg.Ok(8i32, 2i32)", ["E0309"]),
    ("let x: Msg = Msg.Ok(false)", ["E0301"]),
    ("let x: Msg = Msg.Ok", ["E0301"]),
    ("let x: Msg = Msg.Wait(2i32)", ["E0305"]),
    ("let x: Msg = Msg.Unknown(9i32)", ["E0305"]),
    ("let x: Msg = Msg.Unknown", ["E0305"]),
    ("let x: Entry<bool> = Entry.Unknown", ["E0305"]),
    ("let x: Msg = .Unknown", ["E0305"]),
    ("let x: Msg = .Ok", ["E0309"]),
    ("let x: Msg = Msg.Pair(2i32, true)", ["E0305"]),
    ("let x = Msg.Wait; match x { .Bogus => {}, _ => {} }", ["E0320"]),
    ("let x = Msg.Wait; match x { .Pair(n, b) => {}, _ => {} }", ["E0320"]),
    ("let x = Msg.Wait; match x { .Pair { nothere } => {}, _ => {} }", ["E0320"]),
    ("let x = Msg.Wait; match x { Other.Wait => {}, _ => {} }", ["E0301"]),
    ("let x = Msg.Wait; match x { .Ok => {}, _ => {} }", ["E0320"]),
    ("let x = Msg.Wait; match x { .Wait(z) => {}, _ => {} }", ["E0320"]),
    ("let r = Item { fake: 2i32 }", ["E0307", "E0306"]),
    ("let r = Item { id: 2i32, fake: 2i32 }", ["E0306"]),
    ("let r = Item {}", ["E0307"]),
    ("let r = Item { id: false }", ["E0301"]),
    ("let r = Item { id: 2i32, id: 3i32 }", ["E0306"]),
    ("let r = Item { id: 2i32 }; println(r.fake)", ["E0306"]),
    ("let x = Entry.Value(2i32)", []),
    ("let x: Entry<i32,bool> = .Value(2i32)", ["E0309"]),
    ("let x = 128i8", ["E0319"]),
    ("let x = -129i8", ["E0319"]),
    ("let x = -128i8", []),
    ("let x = -0u8", []),
    ("let x = -1u8", ["E0319"]),
    ("let x = 0xffi8", ["E0319"]),
    ("let x = 255u8", []),
    ("let x = 4294967296u32", ["E0319"]),
    ("let x = 18446744073709551615u64", []),
    ("let x = 18446744073709551616u64", ["E0319"]),
    ("let x = -9223372036854775808i64", []),
]


class DeclarationFailures(unittest.TestCase):
    def test_public_nested_field_without_importing_the_inner_type(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            root = Path(work)
            (root / "shapes.slime").write_text("""
                pub struct Inner { pub value: i32 }
                pub struct Outer { pub inside: Inner }
            """)
            path = root / "main.slime"
            path.write_text("""
                mod shapes
                use shapes.Outer
                fn read(o: Outer) -> i32 { o.inside.value }
                pub fn main() {}
            """)
            (root / "slime.toml").write_text("""
                [package]
                name = "nested_types"
                version = "0.1.0"
                edition = "0.5"
                [[bin]]
                name = "main"
                path = "main.slime"
            """)
            for compiler in ("SLIME", "Z03_SLIMEC"):
                with self.subTest(compiler=compiler):
                    result = subprocess.run([os.environ[compiler], "check", path],
                                            capture_output=True, text=True, timeout=10)
                    self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_diagnostic_codes(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for body, expected in CASES:
                path.write_text(DECLARATIONS + "pub fn main() { " + body + " }")
                for compiler in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(compiler=compiler, body=body):
                        run = subprocess.run([os.environ[compiler], "check", path],
                                             capture_output=True, text=True, timeout=10)
                        self.assertEqual(run.returncode, int(bool(expected)), run.stderr)
                        if compiler == "SLIME":
                            codes = re.findall(r"E[0-9]{4}", run.stderr + run.stdout)
                        else:
                            codes = [diag["code"] for diag in json.loads(run.stdout)["diags"]]
                        self.assertCountEqual(codes, expected)


if __name__ == "__main__":
    unittest.main()
