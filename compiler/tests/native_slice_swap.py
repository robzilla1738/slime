"""Slice swaps operate on the borrowed region, including when offset."""
from pathlib import Path
import unittest
import native_testing


class Swap(unittest.TestCase):
    compare = native_testing.NativeTesting.compare

    def test_offset(self):
        self.compare("""
            fn reverse(mut data: [i32]) {
                data.swap(0usize, 2usize)
                data.swap(1usize, 1usize)
            }
            test "offset" {
                let mut data = [11i32,12i32,13i32,14i32,15i32]
                reverse(mut data[1usize..4usize])
                assert data[0usize] == 11i32 && data[4usize] == 15i32
                assert data[1usize] == 14i32 && data[2usize] == 13i32 && data[3usize] == 12i32
            }
        """)

    def test_bounds(self):
        self.compare("""
            fn invalid(mut data: [i32]) { data.swap(0usize, data.len()) }
            test "bounds" {
                let mut data = [1i32;3]
                invalid(mut data)
            }
        """, exit_code=1)

    def test_collections(self):
        tests = self.compare(Path("std/collections.slime"))
        self.assertEqual([r[1] for r in tests], [True] * 10)


if __name__ == "__main__":
    unittest.main()
