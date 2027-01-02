"""Verify the relocated driver can link mixed-language objects via a symlink."""
from pathlib import Path
import os
import subprocess
import sys
import tempfile


def check(prefix):
    with tempfile.TemporaryDirectory(prefix="two languages ") as work:
        folder = Path(work)
        driver = folder / "local compiler"
        driver.symlink_to(prefix.resolve() / "bin/slime-cc")
        (folder / "unit a.c").write_text("""
            #include <stdint.h>
            int32_t twice(int32_t value) { return value * 2; }
        """)
        (folder / "unit b.cc").write_text("""
            #include <array>
            extern "C" int twice(int);
            int main() {
                std::array<int, 2> a{11, 10};
                return twice(a[0]+a[1]) == 42 ? 0 : 1;
            }
        """)
        for command in ([driver, "clang", "-c", "unit a.c", "-o", "a.o"],
                        [driver, "clang++", "-std=c++17", "unit b.cc", "a.o", "-o", "linked app"],
                        [folder / "linked app"]):
            subprocess.run(command, check=True, cwd=folder, env={**os.environ, "PATH": ""}, timeout=30)


if __name__ == "__main__":
    check(Path(sys.argv[1]))
