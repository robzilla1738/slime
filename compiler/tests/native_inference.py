"""Keep concrete types across expression boundaries in the C backend."""
import unittest
import native_testing


class Inference(unittest.TestCase):
    compare = native_testing.NativeTesting.compare

    def test_tuple_branch(self):
        self.compare("""
            fn entry(a: bool) -> (i32, Option<i16>) {
                if a {
                    let id = -3i32
                    (id, None)
                } else { (6i32, Some(9i16)) }
            }
            test "context" {
                assert entry(true).1.is_none()
                assert entry(false).1 == Some(9i16)
            }
        """)

    def test_named_variant(self):
        self.compare("""
            @copy
            enum Segment { Gap, Run { length: usize } }
            fn size(seg: Segment) -> usize {
                let n = match seg {
                    .Run { length } => length,
                    .Gap => return 0usize,
                }
                n + 1usize
            }
            test "no truncation" {
                assert size(Segment.Run { length: 900usize }) == 901usize
            }
        """)

    def test_borrowed_subrange(self):
        self.compare("""
            fn fill(mut dst: [u8]) {
                dst[0usize] = 4u8
                dst[dst.len() - 1usize] = 7u8
            }
            test "middle" {
                let mut bytes = [33u8;5]
                fill(mut bytes[1usize..4usize])
                assert bytes[0usize] == 33u8
                assert bytes[1usize] == 4u8
                assert bytes[3usize] == 7u8
                assert bytes[4usize] == 33u8
            }
        """)

    def test_string_from_owned(self):
        self.compare("""
            test "owned" {
                let text = String.from("teal")
                let mut copy = String.from(text)
                copy.push_str(" bird")
                assert text.as_str() == "teal"
                assert copy.as_str() == "teal bird"
            }
        """)


if __name__ == "__main__":
    unittest.main()
