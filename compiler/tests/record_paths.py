"""A module qualifier alone does not make a record a variant."""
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
