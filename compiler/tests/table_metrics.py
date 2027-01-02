"""Cross-check concrete table snapshots and address-bearing row callbacks."""
import unittest

import generic_calls


class TableMetrics(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_control(self):
        self.compare("""
            pub fn main() {
                let mut t: table<i32> = table.new()
                let _ = t.insert(5)
                t.clear()
                println(t.len())
            }
        """, "0\n")

    def test_growth_and_layout(self):
        self.compare("""
            @copy struct Child { flag: bool, wide: u64 }
            @copy struct Parent { active: bool, child: Child, narrow: u8 }
            pub fn main() {
                let mut t: table<Parent> = table.new()
                println(t.capacity())
                let _ = t.insert(Parent { active: true, child: Child { flag: false, wide: 1u64 }, narrow: 0u8 })
                println(t.stats().bytes_used)
                let mut u: table<u16> = table.with_capacity(0usize)
                println(u.capacity())
                let _ = u.insert(7u16)
                println(u.capacity())
                println(u.stats().growth_count)
                println(u.stats().bytes_used)
            }
        """, "8\n21\n0\n4\n1\n4\n")

    def test_generic_width(self):
        self.compare("""
            fn byte_count<T>(items: table<T>) -> usize { items.stats().bytes_used }
            pub fn main() {
                let mut numbers: table<i64> = table.new()
                let mut flags: table<bool> = table.new()
                let _ = numbers.insert(7i64)
                let _ = flags.insert(true)
                let _ = flags.insert(false)
                println(byte_count(numbers))
                println(byte_count(flags))
            }
        """, "8\n2\n")

    def test_snapshot(self):
        self.compare("""
            @copy struct Row { id: i32, live: bool }
            pub fn main() {
                let mut t: table<Row> = table.with_capacity(2usize)
                let a = t.insert(Row { id: 3, live: true })
                let _ = t.insert(Row { id: 8, live: false })
                let old: TableStats = t.stats()
                t.reserve(12usize)
                let _ = t.remove(a)
                println(old.len)
                println(old.capacity)
                println(old.bytes_used)
                println(t.capacity())
                println(t.stats().growth_count)
                println(t.stats().holes)
                println(t.stats().bytes_used)
                let _ = t.insert(Row { id: 44, live: false })
                println(t.stats().holes)
                t.clear()
                println(t.stats().retired_slots)
                println(t.stats().holes)
                println(t.stats().bytes_used)
            }
        """, "2\n2\n10\n14\n1\n1\n5\n0\n0\n2\n0\n")

    def test_with_mut(self):
        self.compare("""
            pub fn main() {
                let mut rows: table<i32> = table.new()
                let a = rows.insert(19)
                let mut count = 0i32
                let hit = rows.with_mut(a, |mut n| { count += 1; n += 1; n + 5 })
                let _ = rows.remove(a)
                let _ = rows.insert(100)
                let miss = rows.with_mut(a, |mut n| { count += 1; n + 2 })
                assert miss.is_none()
                println(hit.unwrap())
                println(count)
            }
        """, "25\n1\n")

    def test_identified_pairs(self):
        self.compare("""
            pub fn main() {
                let mut t: table<i32> = table.new()
                let a = t.insert(1)
                let dead = t.insert(9)
                let c = t.insert(6)
                let _ = t.swap_remove(dead)
                let d = t.insert(8)
                let mut calls = 0i32
                t.for_each_pair_id_mut(|i, mut x, j, mut y| {
                    calls += 1
                    if i == a { x += 2 }
                    if j == d { y += 7 }
                })
                println(calls)
                println(t.get(a).unwrap())
                println(t.get(c).unwrap())
                println(t.get(d).unwrap())
            }
        """, "3\n5\n6\n22\n")


if __name__ == "__main__":
    unittest.main()
