"""Borrow and consume different members of temporary pairs with owned strings."""

import unittest

import buffer_lifetime


class ProjectedReceiver(unittest.TestCase):
    check_balance = buffer_lifetime.BufferLifetime.check_balance

    def test_pair_fields_through_receiver_calls(self):
        self.check_balance("""
            struct Word { text: String }
            impl Word {
                fn length(self) -> usize { self.text.len() }
                fn unwrap(take self) -> String { self.text }
            }
            fn pair() -> (Word, Word) {
                (Word { text: String.from("hello") }, Word { text: String.from("planet") })
            }
            pub fn main() {
                assert pair().1.length() == 6usize
                let word = pair().0.unwrap()
                assert word.as_str() == "hello"
                let (first, second) = pair()
                assert first.length() == 5usize
                let other = second.unwrap()
                assert other.as_str() == "planet"
            }
        """)


if __name__ == "__main__":
    unittest.main()
