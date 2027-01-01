"""Storage for inferred vector constructors and slice-bound array literals."""
import unittest

import generic_calls


class CollectionStorage(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_explicit(self):
        self.compare("""
            pub fn main() {
                let mut nums: Vec<i16> = Vec.with_capacity(1usize)
                nums.push(-7i16)
                println(nums[0usize])
            }
        """, "-7\n")

    def test_inferred_constructors_and_nested_scope(self):
        self.compare("""
            pub fn main() {
                let mut values = Vec.with_capacity(2usize)
                values.push(245u8)
                if values.len() == 1usize {
                    let mut values = Vec.new()
                    values.push(-31i16)
                    println(values[0usize])
                }
                values.push(17u8)
                println(values[0usize])
                println(values[1usize])
            }
        """, "-31\n245\n17\n")

    def test_annotated_slice(self):
        self.compare("""
            @copy
            struct Pair { x: u64, y: u64 }
            fn score(p: [Pair]) -> u64 { p[0usize].x + p[1usize].y }
            pub fn main() {
                let row: [Pair] = [Pair { x: 42u64, y: 1u64 }, Pair { x: 5u64, y: 13u64 }]
                let many: [u8] = [7u8; 4]
                println(score(row))
                println(many[3usize])
            }
        """, "55\n7\n")


if __name__ == "__main__":
    unittest.main()
