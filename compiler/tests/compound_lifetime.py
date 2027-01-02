"""Nested tuples and fixed arrays own their fields, while slices borrow them."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import buffer_lifetime


class CompoundLifetime(unittest.TestCase):
    check_balance = buffer_lifetime.BufferLifetime.check_balance

    def test_copy_control(self):
        self.check_balance("""
            pub fn main() {
                let pair = (1i32, 2i32)
                let values = [pair; 2]
                let copied = values
                assert values[0usize].0 + copied[1usize].1 == 3i32
            }
        """)

    def test_tuples(self):
        self.check_balance("""
            fn pair() -> (String,String) { (String.from("alice"), String.from("bob")) }
            pub fn main() {
                let p = pair()
                let name = p.0
                assert name.as_str() == "alice"
                let (one, _) = pair()
                assert one.as_str() == "alice"
            }
        """)

    def test_read_temporary_field(self):
        self.check_balance("""
            fn pair() -> (String,String) { (String.from("alice"), String.from("bob")) }
            pub fn main() {
                let first = pair().0
                assert first.as_str() == "alice"
                assert pair().1.len() == 3usize
            }
        """)

    def test_array_assignment_and_move(self):
        self.check_balance("""
            fn items() -> [String;2] { [String.from("left"), String.from("right")] }
            pub fn main() {
                let mut data = items()
                data[1usize] = String.from("new")
                assert data[1usize].as_str() == "new"
                let next = data
                assert next[0usize].as_str() == "left"
                assert items()[1usize].len() == 5usize
            }
        """)

    def test_nested(self):
        self.check_balance("""
            struct Card { labels: [(i32,String);2] }
            pub fn main() {
                let card = Card { labels: [(1i32,String.from("a")), (2i32,String.from("b"))] }
                assert card.labels[0usize].1.as_str() == "a"
            }
        """)

    def test_short_repetitions(self):
        self.check_balance("""
            pub fn main() {
                let zero = [String.from("once"); 0]
                let one = [String.from("one"); 1]
                assert zero.len() == 0usize
                assert one[0usize].len() == 3usize
            }
        """)

    def test_illegal_copies(self):
        cases = [
            'let items = [String.from("one"); 2]',
            'let a = [String.from("one")]; let b = a; assert a.len() == 1usize',
        ]
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            for code in cases:
                path.write_text("pub fn main() {" + code + "}")
                for engine, command in (("SLIME", "run"), ("Z03_SLIMEC", "check")):
                    with self.subTest(engine=engine, code=code):
                        proc = subprocess.run([os.environ[engine], command, path],
                                              capture_output=True, text=True, timeout=10)
                        self.assertNotEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                        self.assertRegex(proc.stdout + proc.stderr, r"E040[17]")


if __name__ == "__main__":
    unittest.main()
