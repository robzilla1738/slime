"""A tail loop can return directly or resume its containing scope."""
import unittest

import buffer_lifetime


class TailScope(unittest.TestCase):
    check_balance = buffer_lifetime.BufferLifetime.check_balance

    def test_return_in_loop_transfers_owner(self):
        self.check_balance("""
            fn choose() -> String {
                let text = String.from("word")
                loop { return text }
            }
            pub fn main() { assert choose().as_str() == "word" }
        """)

    def test_break_in_tail_loop_releases_owner(self):
        self.check_balance("""
            fn done() {
                let text = String.from("hi")
                assert text.len() == 2usize
                loop { break }
            }
            pub fn main() { done() }
        """)

    def test_break_inside_branch_runs_cleanup_once(self):
        self.check_balance("""
            pub fn main() {
                defer println(2i32)
                if true {
                    defer println(1i32)
                    loop { if true { break } }
                } else { return }
            }
        """, "1\n2\n")


if __name__ == "__main__":
    unittest.main()
