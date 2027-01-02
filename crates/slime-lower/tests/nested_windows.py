"""Read-only subslices inherit a loan until their final use."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SETUP = """
pub fn main() -> i32 {
    let mut bytes: Vec<u8> = Vec.with_capacity(8usize)
    for i in 0u8..8u8 { bytes.push(i) }
    let mut view = bytes.as_mut_slice()
    let lo = 1usize
    let hi = 7usize
"""
END = """
    view[lo..hi].fill(99u8)
    if bytes[0usize] == 0u8 && bytes[1usize] == 99u8 && bytes[7usize] == 7u8 { 0i32 } else { 1i32 }
}
"""


class Windows(unittest.TestCase):
    def check_source(self, case, conflict=False):
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / "probe.slime"
            path.write_text(SETUP + case + END)
            out = subprocess.run([os.environ["SLIME_BIN"], "run", path, "--no-record"],
                                 capture_output=True, text=True, timeout=12)
            if conflict:
                self.assertNotEqual(out.returncode, 0)
                self.assertRegex(out.stderr, "E_ALIAS_CONFLICT|E0409")
            else:
                self.assertEqual(out.returncode, 0, out.stderr)
                self.assertEqual(out.stdout.strip(), "0")

    def test_simple(self):
        self.check_source("    assert view[lo..hi][2usize] == 3u8")

    def test_nested(self):
        self.check_source("    assert view[lo..hi][1usize..4usize][1usize..2usize][0usize] == 3u8")

    def test_write_while_nested_live(self):
        self.check_source("""
    let saved = view[lo..hi][1usize..4usize]
    view[2usize..5usize].fill(88u8)
    assert saved[0usize] == 2u8
""", True)

    def test_owner_write_before_last_read(self):
        self.check_source("""
    let kept = view[lo..hi][0usize..3usize]
    bytes.push(77u8)
    assert kept[0usize] == 1u8
""", True)


if __name__ == "__main__":
    unittest.main()
