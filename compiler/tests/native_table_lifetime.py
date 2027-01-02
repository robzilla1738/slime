"""Balance allocations by observing the generated program's real C allocator."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

PROGRAM = """
    struct Book { left: table<i32>, right: table<i32> }
    struct Store { book: Book }
    fn stores() -> Store {
        let record = Book { left: make(6), right: make(7) }
        Store { book: record }
    }
    fn empty(store: Store) -> bool { store.book.left.is_empty() }
    fn make(n: i32) -> table<i32> {
        let mut rows: table<i32> = table.with_capacity(3usize)
        let _ = rows.insert(n)
        if n == 2 { return rows }
        rows
    }
    fn relay(rows: table<i32>) -> table<i32> { rows }
    fn read(rows: table<i32>) -> usize { rows.len() }
    fn grow(mut rows: table<i32>) { rows.reserve(20usize) }
    pub fn main() {
        let mut outer = stores()
        assert !empty(outer)
        for _, mut x in outer.book.left {
            x += 1
            let _ = outer.book.right.insert(x)
        }
        assert outer.book.right.len() == 2usize
        outer = stores()
        let moved = outer
        assert moved.book.right.len() == 1usize
        assert true || read(make(0)) == 0usize
        assert false || read(make(2)) == 1usize
        for n in 1..9 {
            let mut rows = make(n)
            grow(mut rows)
            assert read(rows) == 1usize
            if n == 1 { continue }
            rows = make(42)
            let owned = relay(rows)
            let next = owned
            assert next.len() == 1usize
            if n == 5 { break }
        }
    }
"""

TRACE = """
#include <stdlib.h>
static size_t outstanding;
static void *observed_allocate(size_t size) {
    void *p = malloc(size);
    if (p) outstanding++;
    return p;
}
static void observed_release(void *p) {
    if (p) outstanding--;
    free(p);
}
#define malloc observed_allocate
#define free observed_release
#define main generated_main
#include "client.c"
#undef main
int main(int argc, char **argv) {
    int result = generated_main(argc, argv);
    fprintf(stderr, "remaining %zu\\n", outstanding);
    return result;
}
"""


class NativeLifetime(unittest.TestCase):
    def test_forwarded_owner(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            src = Path(work) / "moved.slime"
            src.write_text("""
                pub fn main() {
                    let a: table<i32> = table.new()
                    let b = pass(a)
                    println(a.len())
                    println(b.len())
                }
                fn pass(input: table<i32>) -> table<i32> { relay(input) }
                fn relay(rows: table<i32>) -> table<i32> { rows }
            """)
            for tool in ("SLIME", "Z03_SLIMEC"):
                with self.subTest(tool=tool):
                    result = subprocess.run([os.environ[tool], "check", src],
                                            text=True, capture_output=True, timeout=10)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertRegex(result.stdout + result.stderr, "E0401|E_USE_AFTER_MOVE")

    def test_table_transfers(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            root = Path(work)
            source = root / "client.slime"
            source.write_text(PROGRAM)
            subprocess.run([os.environ["SLIME"], "run", source], check=True, timeout=10)
            subprocess.run([os.environ["Z03_SLIMEC"], "build", source, "--rt",
                            "compiler/rt/slime_selfhost_rt.c", "-o", root / "client"],
                           check=True, timeout=15)
            tracer = root / "trace.c"
            tracer.write_text(TRACE)
            binary = root / "trace"
            subprocess.run([os.environ.get("SLIMEC_CC", "clang"), "-std=c11", tracer,
                            "-o", binary, "-lm"], check=True, timeout=15)
            run = subprocess.run([binary], capture_output=True, text=True, timeout=10)
            self.assertEqual(run.returncode, 0, run.stderr)
            self.assertEqual(run.stderr, "remaining 0\n")


if __name__ == "__main__":
    unittest.main()
