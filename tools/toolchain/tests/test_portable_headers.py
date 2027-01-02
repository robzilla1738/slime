"""TDD proof for SDK-free minimal portable C11 headers in the relocatable Clang companion."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

TOOLCHAIN = Path(__file__).resolve().parents[1]
STAGE = TOOLCHAIN / "stage.py"
REPO = TOOLCHAIN.parents[1]


def run(cmd, cwd=None, env=None, check=True, timeout=120):
    return subprocess.run(
        [str(c) for c in cmd],
        cwd=cwd,
        env=env,
        text=True,
        capture_output=True,
        check=check,
        timeout=timeout,
    )


class PortableHeadersTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls._tmp = tempfile.TemporaryDirectory(prefix="slime portable ")
        cls.base = Path(cls._tmp.name)
        cls.prefix = cls.base / "prefix"
        cls.prefix.mkdir()
        res = run([sys.executable, "-B", STAGE, cls.prefix], check=False, timeout=180)
        cls.stage_rc = res.returncode
        cls.stage_out = res.stdout
        cls.stage_err = res.stderr

    @classmethod
    def tearDownClass(cls):
        cls._tmp.cleanup()

    def test_portable_include_dir_and_sdk_free_freestanding_compile(self):
        self.assertEqual(self.stage_rc, 0, f"stage failed:\n{self.stage_out}\n{self.stage_err}")
        driver = self.prefix / "bin/slime-cc"
        root = self.prefix / "libexec/slime/llvm"
        env = {"HOME": str(self.base), "PATH": "", "LD_LIBRARY_PATH": ""}
        portable_out = run([driver, "--portable-include-dir"], env=env).stdout.strip()
        portable = Path(portable_out).resolve()
        self.assertEqual(portable, (root / "include/slime-portable").resolve())
        self.assertTrue((portable / "inttypes.h").is_file())

        clang_res = (root / "lib/clang/23").resolve() / "include"
        with tempfile.TemporaryDirectory(prefix="sdk free ") as td:
            work = Path(td)
            probe = work / "probe.c"
            probe.write_text(
                "#include <float.h>\n"
                "#include <inttypes.h>\n"
                "#include <limits.h>\n"
                "#include <stdalign.h>\n"
                "#include <stdarg.h>\n"
                "#include <stdbool.h>\n"
                "#include <stddef.h>\n"
                "#include <stdint.h>\n"
                "const char *fmt_d64(void) { return PRId64; }\n"
                "const char *fmt_u64(void) { return PRIu64; }\n"
                "const char *fmt_x64(void) { return PRIx64; }\n"
                "const char *fmt_X64(void) { return PRIX64; }\n"
                "const char *fmt_o64(void) { return PRIo64; }\n"
                "const char *fmt_ptr(void) { return PRIuPTR; }\n"
                "const char *fmt_max(void) { return PRIdMAX; }\n"
                "const char *fmt_scn(void) { return SCNd64; }\n"
                "imaxdiv_t pair_zero(void) { imaxdiv_t r = { 0, 0 }; return r; }\n"
                "_Static_assert(sizeof(intmax_t) >= sizeof(int64_t), \"intmax_t\");\n"
                "_Static_assert(sizeof(uintptr_t) == sizeof(void *), \"uintptr_t\");\n"
                "_Static_assert(sizeof(size_t) == sizeof(void *), \"size_t\");\n"
                "int32_t add_checked(int32_t a, int32_t b, bool neg) {\n"
                "    return neg ? (a - b) : (a + b);\n"
                "}\n"
            )
            flags = [
                driver, "clang", "-std=c11", "-O2", "-nostdinc",
                "-isystem", portable, "-isystem", clang_res,
                "-ffreestanding", "-Wall", "-Wextra", "-Werror", "-c",
            ]
            run([*flags, probe, "-o", work / "probe.o"], env=env)
            self.assertGreater((work / "probe.o").stat().st_size, 0)

            # Slime's own ABI v1 and ownership debug runtimes must compile SDK-free.
            abi_dir = Path(run([driver, "--abi-dir"], env=env).stdout.strip())
            run([*flags, "-DSLIME_FREESTANDING", abi_dir / "slime_abi_v1.c", "-o", work / "abi.o"], env=env)
            run([
                *flags, "-DSLIME_FREESTANDING", "-I", abi_dir,
                REPO / "runtime/slime-rt-abi/slime_ownership_debug.c", "-o", work / "own.o",
            ], env=env)
            self.assertGreater((work / "abi.o").stat().st_size, 0)
            self.assertGreater((work / "own.o").stat().st_size, 0)

            # Verify format macro matches the actual target LP64/ILP32 type cleanly.
            type_check = work / "fmt_check.c"
            type_check.write_text(
                "#include <inttypes.h>\n"
                "void check_types(void) {\n"
                "    const char *p = PRId64;\n"
                "    (void)p;\n"
                "    uint_least64_t u = 0;\n"
                "    int_fast32_t i = 0;\n"
                "    (void)u; (void)i;\n"
                "    (void)PRIdLEAST64; (void)PRIuFAST32; (void)SCNxPTR; (void)SCNuMAX;\n"
                "}\n"
            )
            run([*flags, type_check, "-o", work / "fmt_check.o"], env=env)

        # Negative control: omitting portable dir must still fail on <inttypes.h>.
        neg = subprocess.run(
            [
                str(driver), "clang", "-std=c11", "-nostdinc", "-isystem", str(clang_res),
                "-ffreestanding", "-fsyntax-only", "-x", "c", "-",
            ],
            input="#include <inttypes.h>\n",
            env=env,
            text=True,
            capture_output=True,
            timeout=60,
        )
        self.assertNotEqual(neg.returncode, 0)
        self.assertIn("inttypes.h", neg.stderr)


if __name__ == "__main__":
    unittest.main()
