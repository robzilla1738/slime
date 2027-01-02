"""A mutable parameter constrains literal storage, including shadowed locals."""
import unittest
import native_testing


class Scalar(unittest.TestCase):
    compare = native_testing.NativeTesting.compare

    def test_argument_width(self):
        self.compare("""
            fn round(mut x: f32) { x += 1.0f32 }
            fn exact(mut x: f64) { x += 1.0f64 }
            test "local width" {
                let mut n = 16777216.0
                exact(mut n)
                {
                    let mut n = 16777216.0
                    round(mut n)
                    assert n == 16777216.0f32
                }
                assert n == 16777217.0f64
            }
        """)


if __name__ == "__main__":
    unittest.main()
