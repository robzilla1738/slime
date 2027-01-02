"""Count actual C releases across back edges, moves and nested ownership."""
from pathlib import Path
import os
import subprocess
import tempfile
import unittest

from native_order_lifetime import TRACE


class BufferLifetime(unittest.TestCase):
    def check_balance(self, source, output=""):
        with tempfile.TemporaryDirectory(dir=".") as td:
            work = Path(td)
            path = work / "cache.slime"
            path.write_text(source)
            subprocess.run([os.environ["SLIME"], "run", path], check=True, timeout=10)
            subprocess.run([os.environ["Z03_SLIMEC"], "build", path, "--rt",
                            "compiler/rt/slime_selfhost_rt.c", "-o", work / "cache"],
                           check=True, timeout=15)
            trace = work / "trace.c"
            trace.write_text(TRACE)
            binary = work / "trace"
            subprocess.run([os.environ.get("SLIMEC_CC", "clang"), "-std=c11", trace,
                            "-o", binary, "-lm"], check=True, timeout=15)
            result = subprocess.run([binary], capture_output=True, text=True, timeout=10)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, output + "0\n")

    def test_read_paths(self):
        self.check_balance("""
            fn ok(s: String) -> bool { s.len() == 4usize }
            pub fn main() {
                let word = String.from("move")
                assert true || ok(String.from("no"))
                assert ok(String.from("word")) && ok(word)
                assert word.as_str() == "move"
                assert String.from("fifth").len() == 5usize
                let _ = String.from("drop")
                let mut data: Vec<i32> = Vec.new()
                data.push(1i32)
                for value in data { assert value == 1i32 }
                assert data.len() == 1usize
            }
        """)

    def test_print_borrows(self):
        self.check_balance("""
            pub fn main() {
                let name = String.from("keep")
                println(name)
                println(name)
            }
        """, "keep\nkeep\n")

    def test_exchange(self):
        self.check_balance("""
            pub fn main() {
                let mut a = String.from("apple")
                let mut b = String.from("bean")
                swap(mut a, mut b)
                let c = String.from("corn")
                let old = replace(mut a, take c)
                assert old.as_str() == "bean"
                assert a.as_str() == "corn"
                assert b.as_str() == "apple"
            }
        """)

    def test_read_only_lookup(self):
        self.check_balance("""
            pub fn main() {
                let mut map: Map<String, i32> = Map.new()
                map.insert(String.from("chair"), 3i32)
                let key = String.from("chair")
                assert map.contains_key(key)
                assert key.len() == 5usize
            }
        """)

    def test_borrowed_temporary_outlives_call(self):
        self.check_balance("""
            fn label() -> String { String.from("running water") }
            fn bytes() -> Vec<u8> {
                let mut row: Vec<u8> = Vec.new()
                row.push(17u8)
                row.push(53u8)
                row
            }
            fn check_text(value: str) -> bool { value == "running water" }
            fn check_row(row: [u8]) -> bool { row[0usize] == 17u8 && row[1usize] == 53u8 }
            pub fn main() {
                assert check_text(label().as_str())
                assert check_row(bytes().as_slice())
                assert true || check_text(label().as_str())
            }
        """)

    def test_selected_view_temporary(self):
        self.check_balance("""
            fn own() -> String { String.from("selected owner") }
            fn verify(s: str) -> bool { s == "selected owner" }
            fn choose(keep: bool) -> bool {
                verify(if keep { own().as_str() } else { "constant" })
            }
            pub fn main() {
                assert choose(true)
                assert !choose(false)
                let choice = 3i32
                assert verify(match choice {
                    1i32 => "unused",
                    3i32 => { own().as_str() }
                    _ => "otherwise",
                })
            }
        """)

    def test_copy_from_owned_string(self):
        self.check_balance("""
            pub fn main() {
                let src = String.from("alpha")
                let mut copy = String.from(src)
                copy.push_str("bet")
                assert src.as_str() == "alpha"
                assert copy.as_str() == "alphabet"
            }
        """)

    def test_specialized_return(self):
        self.check_balance("""
            fn singleton<T: Copy>(item: T) -> Vec<T> {
                let mut row: Vec<T> = Vec.new()
                row.push(item)
                row
            }
            pub fn main() {
                let letters = singleton(7u8)
                let numbers = singleton(13i32)
                assert letters[0usize] == 7u8 && numbers[0usize] == 13i32
            }
        """)

    def test_empty_buffers(self):
        self.check_balance("""
            pub fn main() {
                let data: Vec<i32> = Vec.new()
                let text = String.new()
                assert data.len() + text.len() == 0usize
            }
        """)

    def test_early_returns_and_moves(self):
        self.check_balance("""
            fn view(text: String) -> usize { text.len() }
            fn pass(take s: String) -> String { s }
            fn make(stop: usize) -> String {
                let mut value = String.from("start")
                for i in 0usize..5usize {
                    let note = String.from("note")
                    if i == stop { return value }
                    if i == 1usize { continue }
                    if i == 3usize { break }
                    assert view(note) == 4usize
                    value = pass(take note)
                }
                value
            }
            pub fn main() {
                let text = make(2usize)
                let moved = text
                assert moved.as_str() == "note"
                let another = make(7usize)
                assert view(another) == 4usize
            }
        """)

    def test_vectors_and_borrowed_reads(self):
        self.check_balance("""
            fn sum(data: Vec<i32>) -> i32 { data[0usize] + data[1usize] }
            fn make() -> Vec<i32> {
                let mut data: Vec<i32> = Vec.with_capacity(2usize)
                data.push(13i32)
                data.push(-3i32)
                data
            }
            pub fn main() {
                let mut data = make()
                assert sum(data) == 10i32
                data = make()
                assert sum(data) == 10i32
                assert sum(make()) == 10i32
            }
        """)

    def test_nested_record(self):
        self.check_balance("""
            struct Rows { names: Vec<String>, title: String }
            fn make() -> Rows {
                let mut names: Vec<String> = Vec.new()
                names.push(String.from("north"))
                names.push(String.from("east"))
                let tag = String.from("places")
                Rows { names: names, title: tag }
            }
            pub fn main() {
                let mut rows = make()
                assert rows.names[0usize].as_str() == "north"
                rows.names[0usize] = String.from("west")
                rows.names.clear()
                rows = make()
                let heading = rows.title
                assert heading.as_str() == "places"
            }
        """)


if __name__ == "__main__":
    unittest.main()
