"""A second use cannot change the width of an already constrained float."""
import unittest
import library_types


class WidthConflicts(unittest.TestCase):
    check = library_types.LibraryTypes.check

    def test_same_slot(self):
        prefix = """
            fn a(mut x: f32) { x += 1.0f32 }
            fn b(mut x: f64) { x += 1.0f64 }
        """
        self.check(prefix + "fn ok() { let mut x = 3.0; a(mut x); a(mut x) }")
        self.check(prefix + "fn bad() { let mut x = 3.0; b(mut x); a(mut x) }", "E0301")
        self.check(prefix + "fn bad() { let mut x = 3.0f32; b(mut x) }", "E0301")

    def test_generic_argument(self):
        self.check("""
            fn put<T>(value: T, mut total: f64) { total += 3.0 }
            fn bad() {
                let mut n = 2.0f32
                put(1usize, mut n)
            }
        """, "E0301")

    def test_concrete_read(self):
        self.check("""
            fn id(x: f64) -> f64 { x }
            fn bad() -> f64 { id(3.0f32) }
        """, "E0301")


if __name__ == "__main__":
    unittest.main()
