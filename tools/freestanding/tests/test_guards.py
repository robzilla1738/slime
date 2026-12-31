"""Reject non-device ABIs, recursive graphs and impossible board budgets."""

from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

GOOD = "pub fn step(n: u32, x: u32) -> u32 { n + x }\n"


class Guards(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir="target")
        self.addCleanup(tmp.cleanup)
        self.out = Path(tmp.name) / "board with spaces"

    def build(self, source, *flags):
        path = self.out.parent / "guard.slime"
        path.write_text(source)
        return subprocess.run(
            [sys.executable, "-B", "tools/freestanding/build.py", "--board", "mps2-an386",
             "--out", self.out, *flags, path], capture_output=True, text=True, check=False,
        )

    def reject(self, diagnostic, source, *flags):
        result = self.build(source, *flags)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(diagnostic, result.stderr)
        self.assertFalse((self.out / "device.elf").exists())

    def test_recursion(self):
        self.reject("E_RECURSION_IN_REAL_TIME",
                    "pub fn step(n: u32, x: u32) -> u32 {\n"
                    "if n == 0u32 { return x }\nstep(n - 1u32, x) }\n")

    def test_wrong_entry_type(self):
        self.reject("board entry", "pub fn step(n: u64, x: u64) -> u64 { n + x }\n")

    def test_static_stack_overflow(self):
        self.reject("static stack bound", GOOD, "--stack", "64")

    def test_physical_ram_overflow(self):
        self.reject("RAM overflow", GOOD, "--stack", str(4 * 1024 * 1024))

    def test_flash_limit(self):
        self.reject("flash size", GOOD, "--max-flash", "64")

    def test_panic_policy(self):
        result = self.build(GOOD, "--panic", "break")
        self.assertEqual(result.returncode, 0, result.stderr)
        image = self.out / "device.elf"
        assembly = subprocess.check_output(["llvm-objdump", "-d", image], text=True)
        self.assertIn("bkpt", assembly)
        self.assertIn("dmb", assembly)
        self.assertIn("panic_code", subprocess.check_output(["llvm-nm", image], text=True))


if __name__ == "__main__":
    unittest.main()
