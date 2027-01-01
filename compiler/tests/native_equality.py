"""Typed equality must visit active fields exactly once."""
import unittest
import native_testing


class Equality(unittest.TestCase):
    compare = native_testing.NativeTesting.compare

    def test_tag_before_payload(self):
        self.compare("""
            @copy
            enum Message<T> { Empty, Code(T), Pair(T, T) }
            @copy
            struct Entry<T> { data: Message<T>, label: u16 }
            fn make(n: i32) -> Entry<i32> {
                Entry { data: Message.Pair(4i32, n), label: 56u16 }
            }
            test "active case" {
                let x = make(9i32)
                let y = make(8i32)
                let empty: Message<i32> = Message.Empty
                assert x == make(9i32)
                assert x != y
                assert empty != x.data
            }
        """)

    def test_left_to_right(self):
        self.compare("""
            fn ticket(mut calls: usize) -> Result<(usize, bool), i32> {
                calls += 1usize
                if calls > 1usize { return Err(9i32) }
                Ok((calls, true))
            }
            test "once" {
                let mut calls = 0usize
                assert ticket(mut calls) != ticket(mut calls)
                assert calls == 2usize
                assert ticket(mut calls) == Err(9i32)
                assert calls == 3usize
            }
        """)

    def test_float_equality(self):
        self.compare("""
            @copy
            struct Sample { id: u8, values: [f64;2] }
            test "zero" {
                let a = Sample { id: 4u8, values: [0.0f64, 3.0f64] }
                let b = Sample { id: 4u8, values: [-0.0f64, 3.0f64] }
                let c = Sample { id: 4u8, values: [0.0f64, 4.0f64] }
                assert Some(a) == Some(b)
                assert Some(a) != Some(c)
            }
        """)


if __name__ == "__main__":
    unittest.main()
