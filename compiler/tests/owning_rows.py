"""Table reads return independent snapshots. Removals transfer their row."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import buffer_lifetime


class OwnedRows(unittest.TestCase):
    check_balance = buffer_lifetime.BufferLifetime.check_balance
    row = """
        struct Row { label: String }
        fn row(text: str) -> Row { Row { label: String.from(text) } }
    """

    def test_scalar_control(self):
        self.check_balance("""
            pub fn main() {
                let mut rows: table<i32> = table.new()
                let id = rows.insert(41i32)
                let snapshot = rows.get(id).unwrap()
                assert rows.set(id, 1i32)
                assert rows.remove(id).unwrap() + snapshot == 42i32
            }
        """)

    def test_snapshot_survives_replacement_and_clear(self):
        self.check_balance(self.row + """
            pub fn main() {
                let mut rows: table<Row> = table.new()
                let first = rows.insert(row("before"))
                let _ = rows.insert(row("other"))
                let snapshot = rows.get(first).unwrap()
                assert rows.set(first, row("after"))
                rows.clear()
                assert snapshot.label.as_str() == "before"
                assert !rows.set(first, row("stale"))
                assert rows.get(first).is_none()
            }
        """)

    def test_rejected_insertion_and_retain(self):
        self.check_balance(self.row + """
            pub fn main() {
                let mut rows: table<Row> = table.with_capacity(3usize)
                let _ = rows.insert(row("skip"))
                let b = rows.insert(row("keep"))
                let _ = rows.insert(row("skip"))
                assert rows.try_insert(row("full")).is_err()
                rows.retain_mut(|mut value| value.label.as_str() == "keep")
                assert rows.len() == 1usize
                assert rows.get(b).unwrap().label.as_str() == "keep"
            }
        """)

    def test_nested_table_identity_is_not_duplicable(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            path = Path(work) / "main.slime"
            path.write_text("""
                struct Row { items: table<i32> }
                pub fn main() {
                    let mut rows: table<Row> = table.new()
                    let mut items: table<i32> = table.new()
                    let id = items.insert(42i32)
                    let key = rows.insert(Row { items: items })
                    let snapshot = rows.get(key).unwrap()
                    assert snapshot.items.get(id).unwrap() == 42i32
                }
            """)
            for engine, command in (("SLIME", "run"), ("Z03_SLIMEC", "check")):
                with self.subTest(engine=engine):
                    run = subprocess.run([os.environ[engine], command, path],
                                         capture_output=True, text=True, timeout=12)
                    self.assertNotEqual(run.returncode, 0)
                    self.assertIn("E0401", run.stdout + run.stderr)

    def test_nested_snapshot_and_transfer(self):
        self.check_balance("""
            struct Batch { labels: Vec<String> }
            fn batch(text: str) -> Batch {
                let mut labels: Vec<String> = Vec.new()
                labels.push(String.from(text))
                Batch { labels: labels }
            }
            pub fn main() {
                let mut rows: table<Batch> = table.new()
                let first = rows.insert(batch("a"))
                let second = rows.insert(batch("b"))
                let third = rows.insert(batch("c"))
                let snapshot = rows.get(second).unwrap()
                let a = rows.swap_remove(first).unwrap()
                let c = rows.remove(third).unwrap()
                rows.clear()
                assert snapshot.labels[0usize].as_str() == "b"
                assert a.labels[0usize].as_str() == "a"
                assert c.labels[0usize].as_str() == "c"
            }
        """)


if __name__ == "__main__":
    unittest.main()
