"""The concrete instance selects the declared trait, even with a competing method."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import native_testing

DECLARATIONS = """
    trait Reading { fn get(self) -> Option<i64> }
    struct A { n: i64 }
    struct B { n: i64 }
    impl Reading for A { fn get(self) -> Option<i64> { Some(self.n + 2i64) } }
    impl Reading for B { fn get(self) -> Option<i64> { Some(self.n - 2i64) } }
    fn read<T: Reading>(v: T) -> i64 {
        match v.get() {
            Some(n) => n,
            None => 0i64
        }
    }
"""


class BoundReceivers(unittest.TestCase):
    compare = native_testing.NativeTesting.compare

    def test_direct(self):
        self.compare(DECLARATIONS + """
            test "control" {
                let a = A { n: 2i64 }
                assert a.get().unwrap_or(0i64) == 4i64
            }
        """)

    def test_separate_calls(self):
        self.compare(DECLARATIONS + """
            test "types" {
                assert read(A { n: 8i64 }) == 10i64
                assert read(B { n: 8i64 }) == 6i64
            }
        """)

    def test_missing_impl(self):
        with tempfile.TemporaryDirectory(dir=".") as wd:
            source = Path(wd) / "main.slime"
            source.write_text(DECLARATIONS + """
                struct Other { n: i64 }
                impl Other { fn get(self) -> Option<i64> { Some(self.n) } }
                fn main() { let ignored = read(Other { n: 5i64 }) }
            """)
            for cli in ("SLIME", "Z03_SLIMEC"):
                run = subprocess.run([os.environ[cli], "check", source], capture_output=True, text=True)
                self.assertNotEqual(run.returncode, 0, cli)


if __name__ == "__main__":
    unittest.main()
