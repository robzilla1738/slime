"""Exercise an installed Slime CLI from outside the source tree."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


class Compiler(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory(prefix="slime compiler ")
        self.addCleanup(work.cleanup)
        self.work = Path(work.name)
        self.slime = self.work / "bin/slime"
        self.slime.parent.mkdir()
        shutil.copy2(os.environ["SLIME_BIN"], self.slime)
        self.root = self.work / "libexec/slime/llvm"
        self.header = self.work / "bridge.h"
        self.header.write_text("#include <stdint.h>\nint32_t twice(int32_t value);\n")
        self.env = {"HOME": str(self.work), "PATH": os.environ["PATH"]}

    def run_cli(self, *args, ok=True):
        result = subprocess.run([self.slime, *args], cwd=self.work, env=self.env,
                                text=True, capture_output=True, timeout=60)
        self.assertEqual(result.returncode == 0, ok, result.stdout + result.stderr)
        return result

    def test_unbundled_path_control(self):
        self.run_cli("bind", self.header, "--out", "bridge")
        self.assertIn("twice", (self.work / "bridge/src/lib.slime").read_text())

    def test_partial_install_rejects_host_fallback(self):
        (self.root / "bin").mkdir(parents=True)
        result = self.run_cli("bind", self.header, "--out", "bridge", ok=False)
        self.assertIn("incomplete", result.stderr)
        self.assertFalse((self.work / "bridge/src/lib.slime").exists())

    def test_missing_explicit_root_rejects_host_fallback(self):
        self.env["SLIME_CLANG_ROOT"] = str(self.work / "missing")
        result = self.run_cli("bind", self.header, "--out", "cpp", "--cpp", ok=False)
        self.assertIn("missing", result.stderr)


if __name__ == "__main__":
    unittest.main()
