"""Fixed array constants retain type, dimensions and lexical identities."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import generic_calls
import native_testing


class ConstantArrays(unittest.TestCase):
    compare = generic_calls.GenericCalls.compare

    def test_scalar(self):
        self.compare("""
            const BASE: i32 = 17i32
            pub fn main() { println(BASE) }
        """, "17\n")

    def test_table_and_repetition(self):
        self.compare("""
            const N: usize = 3usize
            const BASE: i32 = 17i32
            const WEIGHTS: [i32; N] = [-4i32, BASE + 2i32, 7i32]
            const SCALE: [u32; N] = [9u32; N]
            pub fn main() {
                for i in 0usize..N { println(WEIGHTS[i]); println(SCALE[i]) }
            }
        """, "-4\n9\n19\n9\n7\n9\n")

    def test_nested_arrays(self):
        self.compare("""
            const TABLE: [[i32;2];2] = [[4i32,3i32],[9i32;2]]
            const WEIGHTS: [f32;2] = [2.0f32,-3.0f32]
            pub fn main() {
                println(TABLE[0usize][1usize])
                println(TABLE[1usize][0usize])
                println(WEIGHTS[0usize] == 2.0f32)
            }
        """, "3\n9\ntrue\n")

    def test_unused_bad_length(self):
        with tempfile.TemporaryDirectory(dir=".") as td:
            path = Path(td) / "main.slime"
            path.write_text("const UNUSED: [u8;2] = [0u8]\npub fn main() {}")
            for key in ("SLIME", "Z03_SLIMEC"):
                with self.subTest(compiler=key):
                    run = subprocess.run([os.environ[key], "check", path],
                                         capture_output=True, text=True, timeout=10)
                    self.assertGreater(run.returncode, 0)
                    self.assertIn("E0301", run.stdout + run.stderr)

    def test_modules(self):
        self.compare("""
            mod red
            mod blue
            use red.DATA
            pub fn main() {
                println(DATA[1usize])
                println(blue.value())
            }
        """, "241\n-21\n", {
            "red": "pub const DATA: [u8; 2] = [1u8,0xf1u8]",
            "blue": """
                const DATA: [i16; 2] = [-21i16,7i16]
                pub fn value() -> i16 { DATA[0usize] }
            """,
        })

    def test_bad_declaration(self):
        for body in ("[1u8,2u8,3u8]", "[false,true]", "[0u8;3]"):
            with tempfile.TemporaryDirectory(dir=".") as td:
                path = Path(td) / "main.slime"
                path.write_text(f"""
                    const DATA: [u8;2] = {body}
                    pub fn main() {{ println(DATA[1usize]) }}
                """)
                for key in ("SLIME", "Z03_SLIMEC"):
                    with self.subTest(body=body, compiler=key):
                        run = subprocess.run([os.environ[key], "check", path], timeout=10,
                                             text=True, capture_output=True)
                        self.assertGreater(run.returncode, 0, run.stdout)

    def test_storage(self):
        for package in ("web", "object_store", "dispatch_live"):
            with self.subTest(package=package):
                got = native_testing.NativeTesting.compare(self, Path("packages") / package / "src/lib.slime")
                self.assertTrue(got)


if __name__ == "__main__":
    unittest.main()
