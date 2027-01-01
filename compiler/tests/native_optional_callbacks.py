"""Infer nested callback payloads and keep nominal layouts available to slices."""
from pathlib import Path
import unittest
import native_testing


class OptionalCallbacks(unittest.TestCase):
    compare = native_testing.NativeTesting.compare

    def test_direct(self):
        self.compare("""
            fn step<T, U>(arg: T, fn_arg: fn(T) -> U) -> U { fn_arg(arg) }
            test "concrete" { assert step(17u32, |x| x * 2u32) == 34u32 }
        """)

    def test_optional(self):
        self.compare("""
            fn step<T, U>(arg: T, fn_arg: fn(T) -> Option<U>) -> Option<U> { fn_arg(arg) }
            test "deferred payload" {
                let got = step(7i32, |x| if x == 0i32 { None } else { Some(x.to_u64()) })
                assert got == Some(7u64)
            }
        """)

    def test_result(self):
        self.compare("""
            fn bind<T, U>(arg: T, f: fn(T) -> Result<U, i32>) -> Result<U, i32> { f(arg) }
            test "typed error" {
                let got = bind(7i32, |x| if x < 0i32 { Err(-1i32) } else { Ok(x.to_u64() + 4294967296u64) })
                assert got == Ok(4294967303u64)
                let Ok(value) = got else { assert false; return }
                assert value == 4294967303u64
            }
        """)

    def test_slice_view(self):
        self.compare("""
            fn first(rows: [Option<i32>]) -> Option<i32> { rows[0usize] }
            test "slice points to a tagged payload" {
                let rows: [Option<i32>; 2] = [Some(5i32), None]
                assert first(rows) == Some(5i32)
            }
        """)

    def test_std(self):
        for name in ("option", "result"):
            with self.subTest(name=name):
                report = self.compare(Path("std", name + ".slime"))
                self.assertEqual([x[1] for x in report], [True])


if __name__ == "__main__":
    unittest.main()
