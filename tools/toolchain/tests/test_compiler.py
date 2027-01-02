"""Exercise an installed Slime CLI from outside the source tree."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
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

    def test_missing_license_prevents_staging(self):
        incomplete = self.work / "incomplete"
        (incomplete / "bin").mkdir(parents=True)
        (incomplete / "bin/clang").symlink_to(shutil.which("clang"))
        script = Path(__file__).resolve().parents[1] / "stage.py"
        result = subprocess.run([sys.executable, "-B", script, self.work, "--llvm", incomplete],
                                text=True, capture_output=True, timeout=30)
        self.assertNotEqual(result.returncode, 0)
        distro_notice = (
            sys.platform == "linux"
            and any(Path(p).is_file() for p in (
                "/usr/share/doc/llvm-23/copyright",
                "/usr/share/doc/clang-23/copyright",
            ))
        )
        if distro_notice:
            # On Linux distros supplying LLVM copyright under /usr/share/doc,
            # linux_notice succeeds and staging still fails closed on libLTO.so.
            # Exercise linux_notice directly to prove missing notices fail closed.
            self.assertIn("missing libLTO.so", result.stderr)
            sys.path.insert(0, str(script.parent))
            try:
                import stage as stage_mod
                with self.assertRaisesRegex(ValueError, "missing license notice"):
                    stage_mod.linux_notice(
                        [incomplete / "LICENSE.TXT", incomplete / "copyright"],
                        self.work / "unused-notice.txt",
                    )
            finally:
                sys.path.pop(0)
        else:
            self.assertIn("missing license notice", result.stderr)
        self.assertFalse((self.root / "slime-clang-v1").exists())

    def test_missing_root_blocks_native_and_wasm_even_with_host_tools(self):
        (self.work / "clang.sha256").write_text("incomplete installation")
        src = self.work / "example.slime"
        src.write_text("pub fn twice(n: i32) -> i32 { n * 2 }\n")
        for target in ("native", "web"):
            with self.subTest(target=target):
                result = self.run_cli("build", src, "--target", target, "--lib",
                                      "--out", target, ok=False)
                self.assertIn("incomplete", result.stderr)

    def test_missing_explicit_root_rejects_host_fallback(self):
        self.env["SLIME_CLANG_ROOT"] = str(self.work / "missing")
        result = self.run_cli("bind", self.header, "--out", "cpp", "--cpp", ok=False)
        self.assertIn("missing", result.stderr)


if __name__ == "__main__":
    unittest.main()
