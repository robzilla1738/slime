"""Native ordered collections run the original VM clients and independent cases."""
from pathlib import Path
import unittest

import associative
import native_testing


class Ordered(unittest.TestCase):
    compare = native_testing.NativeTesting.compare
    test_map_order = associative.Associative.test_map_order_and_projection
    test_strings = associative.Associative.test_string_views
    test_compaction = associative.Associative.test_set_growth_and_compaction
    test_composite = associative.Associative.test_composite_keys

    def test_lifetime(self):
        self.compare("""
            struct Seen { ids: Map<u64, i32> }
            fn make() -> Seen {
                let mut ids: Map<u64, i32> = Map.new()
                ids.insert(0u64, 1i32)
                Seen { ids: ids }
            }
            fn extend(mut ids: Map<u64, i32>) {
                for i in 1u64..90u64 { ids.insert(i, i.to_i32()) }
            }
            test "owned record" {
                let mut a = make()
                extend(mut a.ids)
                let mut sum = 0i32
                for _, value in a.ids { sum += value }
                assert sum == 4006i32
                assert a.ids.get(90u64) == None
            }
        """)

    def test_structural(self):
        self.compare("""
            @copy
            enum Name { Left(i32), Right(i32) }
            @copy
            struct Key { a: Name, b: [u8;2] }
            test "nested" {
                let a = Key { a: Name.Left(3), b: [4u8, 0u8] }
                let b = Key { a: Name.Right(3), b: [4u8, 0u8] }
                let c = Key { a: Name.Right(3), b: [4u8, 1u8] }
                let mut set: Set<Key> = Set.new()
                assert set.insert(a)
                assert set.insert(b)
                assert set.insert(c)
                assert set.remove(b)
                assert set.contains(a) && !set.contains(b) && set.contains(c)
            }
        """)

    def test_library(self):
        expected = {
            "map": ["ordered index wraps a cluster and compacts at a quarter empty", "map keys and values"],
            "set": ["set algebra methods"],
        }
        for module, names in expected.items():
            with self.subTest(module=module):
                report = self.compare(Path("std") / (module + ".slime"))
                self.assertEqual([row[:2] for row in report], [(name, True) for name in names])


if __name__ == "__main__":
    unittest.main()
