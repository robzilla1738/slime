"""Range adapters use the remaining distance, including across signed zero."""
from pathlib import Path
import unittest
import native_testing


class Ranges(unittest.TestCase):
    compare = native_testing.NativeTesting.compare

    def test_direct_control(self):
        self.compare("""
            test "inclusive byte end" {
                let mut n = 0usize
                for b in 253u8..=255u8 { n += b.to_usize() }
                assert n == 762usize
            }
        """)

    def test_adapter_order(self):
        self.compare("""
            fn digits(r: Range<i32>) -> i32 {
                let mut out = 0i32
                for i in r { out = out * 10i32 + i }
                out
            }
            test "value and adapter order" {
                let r = 1i32..9i32
                assert digits(r.step_by(3usize).rev()) == 741i32
                assert digits(r.rev().step_by(3u32)) == 852i32
                assert digits(r.rev().rev().step_by(2i32).step_by(2i32)) == 15i32
                assert digits((9..3).rev()) == 0i32
            }
        """)

    def test_extreme(self):
        self.compare("""
            test "the full span needs no extra count bit" {
                let mut n = 0i32
                let span = (0u64..=18446744073709551615u64).rev()
                for x in span {
                    assert x == 18446744073709551615u64
                    break
                }
                for v in span.step_by(18446744073709551615u64) {
                    assert v == 0u64 || v == 18446744073709551615u64
                    n += 1i32
                }
                for i in (-125i8..=125i8).step_by(50u32).rev() {
                    if i == 25i8 { continue }
                    n += i.to_i32()
                }
                assert n == -23i32
            }
        """)

    def test_bad_stride(self):
        self.compare("""
            test "invalid step" {
                let step = -1i32
                for _ in (0u32..0u32).step_by(step) { assert true }
            }
        """, exit_code=1)

    def test_vector(self):
        source = Path("std/vec.slime").read_text()
        report = self.compare(source + """
            test "reverse strided drain clips at the front" {
                let mut xs: Vec<i32> = Vec.new()
                for i in 0i32..8i32 { xs.push(i) }
                let out = xs.drain((1usize..12usize).step_by(3u32).rev())
                assert out.len() == 3usize && out[0usize] == 7 && out[1usize] == 4 && out[2usize] == 1
                assert xs.len() == 5usize && xs[0usize] == 0 && xs[1usize] == 2 && xs[4usize] == 6
            }
        """)
        self.assertEqual([t[1] for t in report], [True, True])


if __name__ == "__main__":
    unittest.main()
