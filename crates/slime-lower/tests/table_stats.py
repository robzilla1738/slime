"""Measure live and vacant table rows through actual snapshot values."""
import unittest
import table_callbacks


class TableStats(unittest.TestCase):
    exercise = table_callbacks.TableCallbacks.exercise

    def test_capacity_control(self):
        self.exercise("""
            t.reserve(12usize)
            if t.capacity() >= 12usize { 24 } else { 1 }
        """, 24)

    def test_snapshot_free_slots_and_growth(self):
        self.exercise("""
            let start = t.stats()
            if start.len != 0usize || start.holes != 0usize { return 1 }
            let a = t.insert(Row { n: 1, flag: false })
            let _ = t.insert(Row { n: 4, flag: true })
            let b = t.insert(Row { n: 6, flag: false })
            let before = t.stats()
            t.reserve(50usize)
            let _ = t.remove(a)
            let _ = t.swap_remove(b)
            let after: TableStats = t.stats()
            if before.len != 3usize || after.len != 1usize { return 2 }
            if after.capacity != t.capacity() || after.holes != 2usize { return 3 }
            if after.retired_slots != 0usize { return 4 }
            if after.growth_count != before.growth_count + 1usize { return 5 }
            if after.bytes_used == 0usize || before.bytes_used != 3usize * after.bytes_used { return 6 }
            let _ = t.insert(Row { n: 10, flag: false })
            if t.stats().holes != 1usize { return 7 }
            t.clear()
            if t.stats().bytes_used != 0usize || t.stats().holes != 3usize { return 8 }
            if t.stats().growth_count != after.growth_count { return 9 }
            43
        """, 43)

    def test_initial_zero_capacity(self):
        self.exercise("""
            let mut xs: table<i32> = table.with_capacity(0usize)
            if xs.capacity() != 0usize || xs.stats().growth_count != 0usize { return 1 }
            if xs.try_insert(10).is_ok() { return 2 }
            let a = xs.insert(14)
            if xs.stats().growth_count != 1usize { return 3 }
            xs.get(a).unwrap()
        """, 14)

    def test_columns_conversion_and_repeated_growth(self):
        self.exercise("""
            let _ = t.insert(Row { n: 2, flag: true })
            let c = t.into_columns()
            let mut rows = c.into_table()
            let before = rows.stats()
            rows.reserve(33usize)
            rows.reserve(11usize)
            rows.reserve(99usize)
            let after = rows.stats()
            if before.growth_count != 0usize || after.growth_count != 2usize { return 1 }
            if before.bytes_used != 5usize || after.holes != 0usize { return 2 }
            after.bytes_used.to_i32() + after.len.to_i32()
        """, 6)

    def test_inline_and_copied(self):
        self.exercise("""
            let mut ints: table<i32> = table.with_capacity(2usize)
            let _ = ints.insert(7)
            let first = ints.stats()
            let _ = ints.insert(8)
            let _ = ints.insert(9)
            let after = ints.stats()
            if after.growth_count != first.growth_count + 1usize { return 1 }
            if first.bytes_used != 4usize || after.bytes_used != 12usize { return 2 }
            encode(after) + encode(after)
        """, 30, functions="""
            fn encode(state: TableStats) -> i32 { (state.bytes_used + state.len).to_i32() }
        """)


if __name__ == "__main__":
    unittest.main()
