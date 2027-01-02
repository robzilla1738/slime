"""Exercise all six APIs of the unmodified pcg-c-basic library against Clang."""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def compare(source, port, slime):
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        lib = root / "library"
        lib.mkdir()
        for name in ("pcg_basic.c", "pcg_basic.h"):
            shutil.copyfile(source / name, lib / name)
        # Compare one cold read and independent reentrant and package state.
        # Large odd bounds frequently require multiple iterations.
        calls = ["pcg32_random()",
                 "pcg32_srandom(42ULL, 54ULL)",
                 "pcg32_srandom_r(&local, 0xffffffffffffffffULL, 99ULL)"]
        for bound in [1, 6, 2147483649, 4294967295, 2147483651, 52] * 3:
            calls.extend([
                "pcg32_random()", "pcg32_random_r(&local)",
                f"pcg32_boundedrand({bound}u)",
                f"pcg32_boundedrand_r(&local, {bound}u)",
            ])
        setup = '#include "pcg_basic.h"\n#include <assert.h>\n'
        local = 'pcg32_random_t local = {0ULL, 0ULL};\n'
        oracle = ['#include <stdio.h>\n', setup, 'int main(void) {\n', local]
        for expr in calls:
            if "srandom" in expr:
                oracle.append(f"{expr};\n")
            else:
                oracle.append(f'printf("%u\\n", (unsigned){expr});\n')
        (root / "oracle.c").write_text("".join(oracle) + "return 0;\n}\n")
        binary = root / "oracle"
        subprocess.run(["clang", "-std=c11", "-I", lib, lib / "pcg_basic.c",
                        root / "oracle.c", "-o", binary], check=True)
        values = subprocess.check_output([binary], text=True).splitlines()
        expected = iter(values)
        test = [setup, 'void test_parity(void) {\n', local]
        for expr in calls:
            if "srandom" in expr:
                test.append(f"{expr};\n")
            else:
                test.append(f"assert({expr} == {int(next(expected))}u);\n")
        assert next(expected, None) is None
        (lib / "test_parity.c").write_text("".join(test) + "}\n")
        out = root / "port"
        report = json.loads(subprocess.check_output([port, "pkg", "c", lib, "-o", out, "--json"]))
        assert report["prod_fns_total"] == report["prod_fns_clean"] == 6, report
        assert report["test_fns_total"] == report["test_fns_clean"] == 1, report
        assert report["parse_errors"] == 0 and not report["diag_counts"], report
        for backend in ["vm", "jit"]:
            subprocess.run([slime, "test", out, "--backend", backend, "--offline",
                            "--no-record"], check=True)
        subprocess.run([slime, "run", out, "--fn", "__test_0_test_parity",
                        "--backend", "native", "--no-record"], check=True)
        print(len(values), "Clang results matched on VM, JIT and native")


if __name__ == "__main__":
    compare(*map(Path, sys.argv[1:]))
