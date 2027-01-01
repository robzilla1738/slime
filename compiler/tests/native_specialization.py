"""Only selected reflected calls can require a concrete generic layout."""
from pathlib import Path
import unittest
import native_testing


class Specialization(unittest.TestCase):
    compare = native_testing.NativeTesting.compare

    def test_optional_layout(self):
        self.compare("""
            @copy
            struct Pair { present: Option<i32>, absent: Option<i32> }
            fn has_value<T>(x: Option<T>) -> bool { x.is_some() }
            fn count<T>(row: T) -> i32 {
                let mut total = 0i32
                comptime for f in T.fields {
                    if f.is_option {
                        if has_value(row.(f)) { total += 1i32 }
                    }
                }
                total
            }
            test "present" {
                assert count(Pair { present: Some(2i32), absent: None }) == 1i32
            }
        """)

    def test_no_optional_layout(self):
        self.compare("""
            @copy
            struct Rank { first: i32, last: bool }
            fn has_value<T>(x: Option<T>) -> bool { x.is_some() }
            fn count<T>(row: T) -> i32 {
                let mut total = 0i32
                comptime for f in T.fields {
                    if f.is_option {
                        if has_value(row.(f)) { total += 1i32 }
                    } else { total += 3i32 }
                }
                total
            }
            test "no option" { assert count(Rank { first: 2i32, last: true }) == 6i32 }
        """)

    def test_standard_serde(self):
        cases = self.compare(Path("std/serde.slime"))
        self.assertEqual([c[1] for c in cases], [True])


if __name__ == "__main__":
    unittest.main()
