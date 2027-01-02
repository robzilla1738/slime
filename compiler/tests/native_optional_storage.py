"""Vector pop returns the same optional value type as a direct constructor."""
import unittest
import native_testing


class OptionalStorage(unittest.TestCase):
    def test_text(self):
        native_testing.NativeTesting.compare(self, """
            fn last(mut names: Vec<String>) -> Option<String> { names.pop() }
            test "optional text" {
                let mut values: Vec<String> = Vec.new()
                values.push(String.from("slime"))
                let Some(s) = last(mut values) else { assert false; return }
                assert s == "slime" && last(mut values).is_none()
            }
        """)


if __name__ == "__main__":
    unittest.main()
