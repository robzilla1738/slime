"""Field defaults have type identity and recursively initialized storage."""
import unittest
import native_testing


class Defaults(unittest.TestCase):
    compare = native_testing.NativeTesting.compare

    def test_type_match(self):
        self.compare("""
            struct Cell<T> { value: T }
            fn blank<T>() -> Option<T> {
                comptime for item in Cell<T>.fields { return item.make_default.<T>() }
                None
            }
            struct Label { x: i32, text: String, flag: bool }
            struct Route { next: Label, mark: Option<bool>, entries: Vec<i32> }
            test "blank" {
                let Some(mut r) = blank.<Route>() else { assert false; return }
                assert r.next.x == 0i32 && !r.next.flag
                assert r.mark.is_none() && r.next.text == ""
                r.entries.push(9i32)
                assert r.entries[0usize] == 9i32
            }
        """)

    def test_type_mismatch(self):
        self.compare("""
            struct Rank { weight: f64 }
            test "wrong target" {
                comptime for x in Rank.fields {
                    assert x.make_default.<i32>().is_none()
                }
            }
        """)

    def test_error_tag(self):
        self.compare("""
            fn invalid() -> Result<f64, FmtError> { Err(FmtError.BufferTooSmall) }
            test "tag" {
                match invalid() {
                    Err(e) => { assert e == FmtError.BufferTooSmall },
                    _ => { assert false },
                }
            }
        """)


if __name__ == "__main__":
    unittest.main()
