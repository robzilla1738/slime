"""Measure the emitted program's allocations around ordered collection moves."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

PROGRAM = """
    struct Cache { keys: Set<String>, values: Map<String, String> }
    fn make() -> Cache {
        let mut keys: Set<String> = Set.new()
        let mut values: Map<String, String> = Map.with_capacity(2usize)
        for n in 0usize..7usize {
            let _ = keys.insert(String.from("repeated"))
            values.insert(String.from("repeated"), String.from("replacement"))
        }
        assert values.contains_key("repeated")
        assert keys.contains("repeated")
        values.clear()
        values.insert(String.from("second"), String.from("new"))
        Cache { keys: keys, values: values }
    }
    pub fn main() {
        let mut cache = make()
        cache = make()
        assert cache.values.contains_key("second")
        assert cache.keys.len() == 1usize
    }
"""

TRACE = r"""
#include <stdlib.h>
static size_t count;
static void *watch_allocate(size_t size) {
    void *p = malloc(size);
    if (p) ++count;
    return p;
}
static void *watch_zero(size_t n, size_t size) {
    void *p = calloc(n, size);
    if (p) ++count;
    return p;
}
static void *watch_resize(void *p, size_t size) {
    int new_block = p == NULL;
    void *next = realloc(p, size);
    if (next && new_block) ++count;
    return next;
}
static void watch_release(void *p) {
    if (p) --count;
    free(p);
}
#define malloc watch_allocate
#define calloc watch_zero
#define realloc watch_resize
#define free watch_release
#define main entry
#include "cache.c"
#undef main
int main(int argc, char **argv) {
    int result = entry(argc, argv);
    printf("%zu\n", count);
    return result;
}
"""


class Lifetime(unittest.TestCase):
    def test_duplicate_keys_and_owned_values(self):
        with tempfile.TemporaryDirectory(dir=".") as work:
            root = Path(work)
            source = root / "cache.slime"
            source.write_text(PROGRAM)
            subprocess.run([os.environ["SLIME"], "run", source], check=True, timeout=12)
            subprocess.run([os.environ["Z03_SLIMEC"], "build", source, "--rt",
                            "compiler/rt/slime_selfhost_rt.c", "-o", root / "cache"],
                           check=True, timeout=15)
            trace = root / "trace.c"
            trace.write_text(TRACE)
            binary = root / "trace"
            subprocess.run([os.environ.get("SLIMEC_CC", "clang"), "-std=c11", trace,
                            "-o", binary, "-lm"], check=True, timeout=15)
            run = subprocess.run([binary], check=True, capture_output=True, text=True, timeout=10)
            self.assertEqual(run.stdout.strip(), "0")


if __name__ == "__main__":
    unittest.main()
