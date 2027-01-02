"""The same dimension must reach array literals, declarations and signatures."""
import unittest

import generic_calls


class ConstantWidths(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_literal_control(self):
        self.compare("""
            pub fn main() { let xs = [15i32; 2usize]; println(xs[1usize]) }
        """, "15\n")

    def test_local_and_imported_dimensions(self):
        self.compare("""
            mod values
            mod child
            const LIMIT: usize = 1usize
            pub fn main() {
                let xs = [8i32; LIMIT]
                println(xs.len())
                println(child.read())
            }
        """, "1\n45\n", {
            "values": "pub const LIMIT: usize = 0x0_3usize",
            "child": """
                use super.values.LIMIT
                fn sum(xs: [i32; LIMIT]) -> i32 { xs[0usize] + xs[2usize] }
                pub fn read() -> i32 {
                    let data: [i32; LIMIT] = [21i32; LIMIT]
                    let marks = [true; LIMIT]
                    sum(data) + marks.len().to_i32()
                }
            """,
        })

    def test_generic_dimension_shadows_module_constant(self):
        self.compare("""
            const N: usize = 1usize
            fn tail<const N: usize>(xs: [i32; N]) -> i32 {
                let data: [i32; N] = [7i32; N]
                xs[N - 1usize] + data[N - 1usize]
            }
            pub fn main() { println(tail([20i32, 35i32])) }
        """, "42\n")


if __name__ == "__main__":
    unittest.main()
