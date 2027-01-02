"""Specialize only metadata predicates that are known without runtime work."""
from pathlib import Path
import unittest
import native_testing


class ReflectedFields(unittest.TestCase):
    compare = native_testing.NativeTesting.compare

    def test_mixed_layout(self):
        self.compare("""
            struct Packet { tag: String, ready: bool, size: u16 }
            fn score<T>(packet: T) -> i32 {
                let mut sum = 0i32
                comptime for f in T.fields {
                    if f.ty == "u8" || f.ty == "u16" {
                        sum += packet.(f).to_i32()
                    } else if "bool" == f.ty {
                        if packet.(f) { sum += 7i32 }
                    } else if f.ty != "bool" && f.ty == "String" {
                        sum += packet.(f).len().to_i32()
                    }
                }
                sum
            }
            test "read distinct fields" {
                assert score(Packet { tag: String.from("slime"), ready: true, size: 30u16 }) == 42i32
            }
        """)

    def test_evaluation_order(self):
        self.compare("""
            @copy
            struct Packet { items: [i32; 2], flag: bool }
            fn tick(mut n: i32) -> bool { n += 1i32; true }
            fn count<T>(packet: T) -> i32 {
                let mut n = 0i32
                comptime for f in T.fields {
                    if tick(mut n) && f.is_array { n += 10i32 }
                    if !f.is_array || tick(mut n) { n += 20i32 }
                }
                n
            }
            test "side effects" {
                assert count(Packet { items: [5i32; 2], flag: false }) == 53i32
            }
        """)

    def test_serializers(self):
        for name in ("cli", "toml", "xml", "yaml"):
            with self.subTest(name=name):
                cases = self.compare(Path("std", name + ".slime"))
                self.assertEqual([c[1] for c in cases], [True])


if __name__ == "__main__":
    unittest.main()
