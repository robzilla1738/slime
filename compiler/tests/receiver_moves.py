"""A consuming method owns the receiver, including fields it does not return."""
import unittest

import buffer_lifetime


class ReceiverMoves(unittest.TestCase):
    prefix = """
        struct Pair { keep: String, rest: String }
        fn fresh() -> Pair {
            Pair { keep: String.from("take"), rest: String.from("drop") }
        }
        impl Pair {
            fn finish(take self) -> String { self.keep }
            fn length(self) -> usize { self.keep.len() }
        }
    """

    def test_borrow(self):
        buffer_lifetime.BufferLifetime.check_balance(self, self.prefix + """
            pub fn main() {
                let p = fresh()
                assert p.length() == 4usize
                assert p.rest.len() == 4usize
            }
        """)

    def test_consume(self):
        buffer_lifetime.BufferLifetime.check_balance(self, self.prefix + """
            pub fn main() {
                let p = fresh()
                let text = p.finish()
                assert text.as_str() == "take"
            }
        """)

    def test_temporary(self):
        buffer_lifetime.BufferLifetime.check_balance(self, self.prefix + """
            pub fn main() {
                assert fresh().length() == 4usize
                assert fresh().finish().len() == 4usize
            }
        """)


if __name__ == "__main__":
    unittest.main()
