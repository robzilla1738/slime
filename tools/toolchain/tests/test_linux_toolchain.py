"""Verify the relocatable Linux x86-64 Clang companion and slime-bindgen-sandbox."""
import os
from pathlib import Path
import platform
import subprocess
import sys
import tempfile
import unittest

TOOLCHAIN = Path(__file__).resolve().parents[1]
STAGE = TOOLCHAIN / "stage.py"


def run(cmd, cwd=None, env=None, check=True, timeout=60):
    return subprocess.run(
        [str(c) for c in cmd],
        cwd=cwd,
        env=env,
        text=True,
        capture_output=True,
        check=check,
        timeout=timeout,
    )


@unittest.skipUnless(platform.system() == "Linux", "Linux companion and Landlock tests")
class LinuxToolchainTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls._tmp = tempfile.TemporaryDirectory(prefix="slime linux tc ")
        cls.base = Path(cls._tmp.name)
        cls.prefix = cls.base / "prefix"
        cls.prefix.mkdir()
        res = run([sys.executable, "-B", STAGE, cls.prefix], check=False, timeout=120)
        cls.stage_rc = res.returncode
        cls.stage_err = res.stderr
        cls.stage_out = res.stdout

    @classmethod
    def tearDownClass(cls):
        cls._tmp.cleanup()

    def test_01_stage_succeeds_with_manifest_notices_and_no_home_leaks(self):
        self.assertEqual(self.stage_rc, 0, f"stage failed:\n{self.stage_out}\n{self.stage_err}")
        root = self.prefix / "libexec/slime/llvm"
        self.assertTrue((self.prefix / "bin/slime-cc").is_file())
        self.assertTrue((self.prefix / "bin/slime-bindgen-sandbox").is_file())
        self.assertTrue((root / "slime-clang-v1").is_file())
        for notice in ("llvm.txt", "lld.txt", "llvm-support.txt", "slime.txt", "CHANGES.txt"):
            p = root / "licenses" / notice
            self.assertTrue(p.is_file() and p.stat().st_size > 0, f"missing notice {p}")
        home = os.environ.get("HOME", "")
        if home:
            needle = (home + "/").encode()
            for binary in (self.prefix / "bin/slime-cc", self.prefix / "bin/slime-bindgen-sandbox"):
                self.assertNotIn(needle, binary.read_bytes(), f"home path leaked in {binary}")

    def test_02_symlink_empty_path_mixed_c_and_cpp20_compile_and_link(self):
        self.assertEqual(self.stage_rc, 0, self.stage_err)
        with tempfile.TemporaryDirectory(prefix="mixed linux ") as td:
            work = Path(td)
            alias = work / "relocated cc"
            alias.symlink_to(self.prefix / "bin/slime-cc")
            (work / "c_unit.c").write_text(
                "#include <stdint.h>\nint32_t twice(int32_t v) { return v * 2; }\n"
            )
            (work / "cpp_unit.cc").write_text(
                "#include <span>\n"
                "extern \"C\" int twice(int);\n"
                "int main() {\n"
                "    int data[2] = {11, 10};\n"
                "    std::span<const int> view(data);\n"
                "    return twice(view[0] + view[1]) == 42 ? 0 : 1;\n"
                "}\n"
            )
            empty_env = {"HOME": str(work), "PATH": "", "LD_LIBRARY_PATH": ""}
            run([alias, "clang", "-c", "c_unit.c", "-o", "c_unit.o"], cwd=work, env=empty_env)
            run([alias, "clang++", "-std=c++20", "cpp_unit.cc", "c_unit.o", "-o", "app"], cwd=work, env=empty_env)
            run([work / "app"], cwd=work, env=empty_env)
            res_dir = run([alias, "clang", "-print-resource-dir"], cwd=work, env=empty_env).stdout.strip()
            self.assertEqual(Path(res_dir).resolve(), (self.prefix / "libexec/slime/llvm/lib/clang/23").resolve())

    def test_03_bindgen_sandbox_allows_headers_and_clang_denies_escapes_and_net(self):
        self.assertEqual(self.stage_rc, 0, self.stage_err)
        sandbox = self.prefix / "bin/slime-bindgen-sandbox"
        # Invalid invocations must fail closed.
        self.assertNotEqual(run([sandbox], check=False).returncode, 0)
        self.assertNotEqual(run([sandbox, "--unknown", "--", "/bin/true"], check=False).returncode, 0)
        self.assertNotEqual(run([sandbox, "--ro"], check=False).returncode, 0)

        with tempfile.TemporaryDirectory(prefix="sbx ") as td:
            work = Path(td)
            ro_dir = work / "headers"
            rw_dir = work / "out"
            secret_dir = work / "secret"
            ro_dir.mkdir()
            rw_dir.mkdir()
            secret_dir.mkdir()
            header = ro_dir / "api.h"
            header.write_text("#include <stdint.h>\nint32_t sample(int32_t x);\n")
            secret = secret_dir / "token.txt"
            secret.write_text("TOP_SECRET")
            blocked_write = secret_dir / "escape.txt"

            common = [
                sandbox,
                "--ro", ro_dir,
                "--ro", self.prefix,
                "--ro", "/usr",
                "--ro", "/lib",
                "--ro", "/lib64",
                "--ro", "/etc",
                "--ro", "/proc",
                "--rw", rw_dir,
                "--rw", "/dev/null",
                "--",
            ]
            # Allowed: read header + preprocess with bundled clang + write output inside --rw.
            out_i = rw_dir / "api.i"
            ok = run(
                common + [self.prefix / "bin/slime-cc", "clang", "-E", header, "-o", out_i],
                cwd=work,
                env={"HOME": str(work), "PATH": "", "LD_LIBRARY_PATH": ""},
            )
            self.assertEqual(ok.returncode, 0, ok.stderr)
            self.assertIn("sample", out_i.read_text())

            # Denied: write outside --rw, read outside --ro/--rw, TCP bind, TCP connect.
            probe = ro_dir / "probe.py"
            probe.write_text(
                "import errno, socket, sys\n"
                "secret, out = sys.argv[1], sys.argv[2]\n"
                "for label, fn in [\n"
                "    ('write', lambda: open(out, 'w').write('x')),\n"
                "    ('read', lambda: open(secret, 'r').read()),\n"
                "    ('bind', lambda: socket.socket().bind(('127.0.0.1', 0))),\n"
                "    ('connect', lambda: socket.socket().connect(('127.0.0.1', 1))),\n"
                "]:\n"
                "    try:\n"
                "        fn()\n"
                "    except OSError as exc:\n"
                "        if exc.errno not in (errno.EACCES, errno.EPERM):\n"
                "            print(label, 'WRONG_ERRNO', exc.errno, file=sys.stderr)\n"
                "            sys.exit(2)\n"
                "    else:\n"
                "        print(label, 'ESCAPED', file=sys.stderr)\n"
                "        sys.exit(3)\n"
            )
            res = run(
                common + [sys.executable, "-B", probe, secret, blocked_write],
                cwd=work,
                env={"HOME": str(work), "PATH": "", "LD_LIBRARY_PATH": ""},
                check=False,
            )
            self.assertEqual(res.returncode, 0, f"sandbox probe failed:\n{res.stdout}\n{res.stderr}")
            self.assertFalse(blocked_write.exists())


if __name__ == "__main__":
    unittest.main(verbosity=2)
