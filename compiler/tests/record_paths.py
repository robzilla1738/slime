"""A module qualifier alone does not make a record a variant."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


class RecordPaths(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_named_variant(self):
        self.compare("""
            enum Signal { Pulse { count: i32 } }
            pub fn main() {
                let msg = Signal.Pulse { count: 5i32 }
                match msg { .Pulse { count } => println(count) }
            }
        """, "5\n")

    def test_field_order_through_slice(self):
        self.compare("""
            mod packets
            pub fn main() {
                let frames = [
                    packets.Span { end: 31usize, start: 17usize },
                    packets.Span { start: 5usize, end: 12usize },
                ]
                println(packets.size(frames))
            }
        """, "21\n", {
            "packets": """
                @copy
                pub struct Span { start: usize, end: usize }
                pub fn size(frames: [Span]) -> usize {
                    let mut n = 0usize
                    for i in 0usize..frames.len() {
                        let frame = frames[i]
                        n += frame.end - frame.start
                    }
                    n
                }
            """,
        })

    def test_module_owned_receiver(self):
        self.compare("""
            mod left
            mod right
            pub fn main() {
                let a = left.Span { first: 11i32, last: 26i32 }
                let b = right.Span { value: 4i32 }
                println(a.size())
                println(b.size())
            }
        """, "15\n28\n", {
            "left": """
                @copy
                pub struct Span { first: i32, last: i32 }
                impl Span {
                    pub fn size(self) -> i32 { self.last - self.first }
                }
            """,
            "right": """
                @copy
                pub struct Span { value: i32 }
                impl Span {
                    pub fn size(self) -> i32 { self.value * 7i32 }
                }
            """,
        })

    def test_qualified_constructor(self):
        self.compare("""
            mod black
            mod green
            pub fn main() {
                let a = black.Token.new(7i32)
                let b = green.Token.new(4i32)
                println(a.code + b.delta)
            }
        """, "34\n", {
            "black": """
                pub struct Token { code: i32 }
                impl Token {
                    pub fn new(n: i32) -> Token { Token { code: n * 2i32 } }
                }
            """,
            "green": """
                pub struct Token { delta: i32 }
                impl Token {
                    pub fn new(n: i32) -> Token { Token { delta: n * 5i32 } }
                }
            """,
        })

    def test_none_before_payload(self):
        self.compare("""
            struct Pixel { x: i32 }
            impl Pixel {
                fn new(n: i32) -> Pixel { Pixel { x: n } }
            }
            fn choose(flag: bool) -> i32 {
                let choice = if flag { None } else { Some(Pixel.new(31i32)) }
                match choice { Some(pixel) => pixel.x, None => -1i32 }
            }
            pub fn main() { println(choose(true)); println(choose(false)) }
        """, "-1\n31\n")

    def test_ordinary_field_receiver(self):
        self.compare("""
            mod black
            struct Slot { value: i32 }
            struct Device { part: Slot }
            impl Slot { fn read(self) -> i32 { self.value } }
            pub fn main() {
                let black = Device { part: Slot { value: 27i32 } }
                println(black.part.read())
            }
        """, "27\n", {
            "black": "pub fn read() -> i32 { 997i32 }",
        })

    def test_explicit_self(self):
        self.compare("""
            mod frame
            pub fn main() {
                let value = frame.Cell { count: 15i32 }
                println(frame.Cell.read(value))
            }
        """, "15\n", {
            "frame": """
                pub struct Cell { count: i32 }
                impl Cell { pub fn read(self) -> i32 { self.count } }
            """,
        })

    def test_qualified_rejections(self):
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            (root / "slime.toml").write_text("""
                [package]
                name="client"
                edition="0.5"
                version="0.1.0"
                [[bin]]
                name="main"
                path="main.slime"
            """)
            (root / "frame.slime").write_text("""
                pub struct Cell { count: i32 }
                impl Cell { pub fn read(self) -> i32 { self.count } }
            """)
            source = root / "main.slime"
            for method, code in [("missing", "E0310"), ("read", "E0301")]:
                source.write_text(f"""
                    mod frame
                    pub fn main() {{ println(frame.Cell.{method}(3i32)) }}
                """)
                for key in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(method=method, compiler=key):
                        result = subprocess.run([os.environ[key], "check", source],
                                                text=True, capture_output=True, timeout=10)
                        self.assertGreater(result.returncode, 0)
                        self.assertIn(code, result.stdout + result.stderr)

    def test_homonyms(self):
        self.compare("""
            mod black
            mod green
            pub fn main() {
                let left = black.Token { code: 19i32 }
                let right = green.Token { delta: 33i32 }
                println(left.code - right.delta)
            }
        """, "-14\n", {
            "black": "pub struct Token { code: i32 }",
            "green": "pub struct Token { delta: i32 }",
        })


if __name__ == "__main__":
    unittest.main()
