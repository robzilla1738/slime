"""Read projections without copying the owner on each iteration."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls


TRACE = r"""
#define _POSIX_C_SOURCE 200809L
#include <stdlib.h>
#include <stdio.h>
static size_t requested;
static void *allocate(size_t n) {
    requested += n;
    return malloc(n);
}
static void *resize(void *old, size_t n) {
    requested += n;
    return realloc(old, n);
}
#define malloc allocate
#define realloc resize
#define main entry
#include "slimec.c"
#undef main
int main(int argc, char **argv) {
    int rc = entry(argc, argv);
    fprintf(stderr, "%zu\n", requested);
    return rc;
}
"""

SCAN = """
    pub fn main() {
        let mut data = [3i32; COUNT]
        let mut total = 0i32
        for i in 0usize..COUNT {
            data[i] = data[i] + 1i32
            total += data[i]
        }
        println(total)
    }
"""

FIELD = """
    struct Buffer { data: [i32; COUNT], saved: i32 }
    pub fn main() {
        let mut buf = Buffer { data: [3i32; COUNT], saved: 7i32 }
        let mut total = 0i32
        for i in 0usize..COUNT {
            buf.data[i] += 2i32
            total += buf.data[i]
        }
        assert buf.saved == 7i32
        println(total)
    }
"""

PUSH = """
    pub fn main() {
        let mut data: Vec<i32> = Vec.new()
        let mut total = 0i32
        for i in 0usize..COUNT {
            data.push(3i32)
            if data.len() > i { total += data[i] }
        }
        println(total)
    }
"""


class ProjectionCost(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_scalar_copy(self):
        self.compare("""
            pub fn main() {
                let mut data = [5i32; 3]
                let first = data[0usize]
                data[0usize] = 91i32
                println(first)
                println(data[0usize])
            }
        """, "5\n91\n")

    def test_evaluate_once(self):
        self.compare("""
            struct Bag { data: [i32; 3], other: [i32; 3] }
            fn next(mut counter: usize) -> usize {
                counter += 1usize
                counter
            }
            fn mix(mut a: i32, mut b: i32) {
                b += a
                a += b
            }
            pub fn main() {
                let mut bag = Bag { data: [3i32; 3], other: [4i32; 3] }
                let mut count = 0usize
                mix(mut bag.data[next(mut count)], mut bag.other[1usize])
                println(bag.data[1usize])
                println(bag.other[1usize])
                println(count)
            }
        """, "10\n7\n1\n")

    def test_slice_still_borrows(self):
        with tempfile.TemporaryDirectory(dir=".") as td:
            path = Path(td) / "main.slime"
            path.write_text("""
                pub fn main() {
                    let mut data = [[5i32; 2]; 3]
                    let first = data[0usize..2usize]
                    data[0usize][0usize] = 91i32
                    println(first[0usize][0usize])
                }
            """)
            for compiler in ("SLIME", "Z03_SLIMEC"):
                run = subprocess.run([os.environ[compiler], "check", path],
                                     capture_output=True, text=True, timeout=10)
                self.assertGreater(run.returncode, 0)
                self.assertIn("E0404" if compiler == "SLIME" else "E0403", run.stdout + run.stderr)

    def test_saved_values(self):
        self.compare("""
            pub fn main() {
                let mut data = [[5i32; 2]; 3]
                let first = data[0usize]
                data[0usize][0usize] = 91i32
                println(first[0usize])
                println(data[0usize][0usize])
                println(data[2usize][0usize])
            }
        """, "5\n91\n5\n")

    def test_linear_projection_work(self):
        with tempfile.TemporaryDirectory(dir=".") as td:
            root = Path(td)
            trace = root / "trace.c"
            trace.write_text(TRACE)
            binary = root / "trace"
            stage = Path(os.environ["Z03_SLIMEC"])
            subprocess.run([os.environ.get("SLIMEC_CC", "clang"), "-std=c11", trace,
                            "-I", stage.parent, "-o", binary, "-lm", "-pthread"],
                           check=True, timeout=20, capture_output=True)
            source = root / "scan.slime"
            for name, program, unit in [("scan", SCAN, 4), ("push", PUSH, 3), ("field", FIELD, 5)]:
                with self.subTest(name=name):
                    requests = []
                    for count in [64, 128, 256]:
                        source.write_text(program.replace("COUNT", f"{count}usize"))
                        result = subprocess.run([binary, "run", source], capture_output=True,
                                                text=True, timeout=8)
                        self.assertEqual(result.returncode, 0, result.stderr)
                        self.assertEqual(result.stdout, f"{count * unit}\n")
                        requests.append(int(result.stderr.strip().splitlines()[-1]))
                    # Subtract fixed parsing and compiler startup costs. Doubling
                    # the extra iterations should not quadruple the extra work.
                    small, medium, large = requests
                    self.assertLess(large - medium, 3 * (medium - small), requests)


if __name__ == "__main__":
    unittest.main()
