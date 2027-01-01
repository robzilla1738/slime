"""Prove the installed companion without a host compiler or source checkout on PATH."""
import ctypes
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


def run(cwd, *command):
    env = {"HOME": str(cwd), "PATH": str(PREFIX / "bin")}
    result = subprocess.run(command, cwd=cwd, env=env, capture_output=True, text=True, timeout=90)
    if result.returncode:
        raise RuntimeError(f"{command} exited {result.returncode}\n{result.stderr}")
    return result.stdout


class Installed(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory(prefix="bridge proof ")
        self.addCleanup(work.cleanup)
        self.work = Path(work.name)
        self.cli = PREFIX / "bin/slime"
        self.driver = PREFIX / "bin/slime-cc"
        self.root = PREFIX / "libexec/slime/llvm"

    def test_c_and_cpp(self):
        (self.work / "twice.h").write_text("#include <stdint.h>\nint32_t twice(int32_t n);\n")
        run(self.work, self.cli, "bind", "twice.h", "--out", "c")
        self.assertIn("twice", (self.work / "c/src/lib.slime").read_text())
        includes = self.work / "my headers"
        includes.mkdir()
        (includes / "scale.hpp").write_text("constexpr int factor = 2;\n")
        (self.work / "bridge.hpp").write_text(
            "#include <scale.hpp>\n#include <string_view>\n"
            "inline int twice(int n) noexcept { return factor * n; }\n")
        run(self.work, self.cli, "bind", "bridge.hpp", "--out", "cpp", "--cpp",
            "--include", "my headers")
        run(self.work / "cpp", "/bin/bash", "build.sh")
        shim = ctypes.CDLL(str(self.work / "cpp/libbridge.dylib"))
        value = ctypes.c_int32()
        self.assertEqual(shim.slime_bridge_twice(21, ctypes.byref(value)), 0)
        self.assertEqual(value.value, 42)
        self.assertNotEqual(shim.slime_bridge_twice(21, None), 0)

    def test_symlinked_commands_resolve_installed_prefix(self):
        aliases = self.work / "aliases/bin"
        aliases.mkdir(parents=True)
        for tool in (self.cli, self.driver):
            (aliases / tool.name).symlink_to(tool)
        (self.work / "api.h").write_text("#include <stdint.h>\nint32_t identity(int32_t n);\n")
        run(self.work, aliases / "slime", "bind", "api.h", "--out", "alias")
        self.assertIn("identity", (self.work / "alias/src/lib.slime").read_text())
        self.assertEqual(Path(run(self.work, aliases / "slime-cc", "--abi-dir").strip()),
                         self.root / "slime-abi")

    def test_compiler_and_linker_origin(self):
        resources = run(self.work, self.driver, "clang", "-print-resource-dir").strip()
        self.assertEqual(Path(resources).resolve(), self.root / "lib/clang/23")
        for name, flags in [("ld", []), ("wasm-ld", ["--target=wasm32-unknown-unknown"])]:
            selected = run(self.work, self.driver, "clang", *flags, "-print-prog-name=" + name)
            self.assertEqual(Path(selected.strip()).resolve(), self.root / "bin" / name)

    def test_native_and_wasm(self):
        (self.work / "answer.slime").write_text("fn main() -> i32 { 42 }\n")
        run(self.work, self.cli, "build", "answer.slime", "--release", "--out", "program")
        self.assertEqual(run(self.work, self.work / "program/answer").strip(), "42")
        (self.work / "double.slime").write_text("pub fn twice(n: i32) -> i32 { n * 2 }\n")
        for target in ("native", "web"):
            command = [self.cli, "build", "double.slime", "--target", target, "--lib",
                       "--release", "--out", target, "--reuse", "--json"]
            first = json.loads(run(self.work, *command))
            second = json.loads(run(self.work, *command))
            field = "wasm_reuse" if target == "web" else "native_reuse"
            self.assertEqual(first[field], "miss")
            self.assertEqual(second[field], "hit")
        self.assertEqual((self.work / "web/double.wasm").read_bytes()[:8], b"\0asm\1\0\0\0")
        self.assertEqual((self.work / "native/libdouble.a").read_bytes()[:8], b"!<arch>\n")
        (self.work / "caller.c").write_text(
            '#include "native/double.h"\nint main(void) { return twice(21) != 42; }\n')
        run(self.work, self.driver, "clang", "caller.c", "native/libdouble.a", "-o", "caller")
        run(self.work, self.work / "caller")


if __name__ == "__main__":
    PREFIX = Path(sys.argv.pop(1)).resolve(strict=True)
    unittest.main()
