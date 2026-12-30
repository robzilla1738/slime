#!/usr/bin/env python3
"""clang shim: patch only the compiler-staged slime_tasks.c before linking."""
import os
import subprocess
import sys
from pathlib import Path


def main() -> int:
    args = sys.argv[1:]
    real = os.environ.get("E02_REAL_CLANG")
    if not real:
        print("e02 clang wrapper: E02_REAL_CLANG is not set", file=sys.stderr)
        return 1
    for arg in args:
        path = Path(arg)
        if path.name == "slime_tasks.c" and path.is_file():
            cmd = [
                sys.executable,
                os.environ["E02_PATCH_SCRIPT"],
                "--source",
                str(path),
                "--instrument",
                os.environ["E02_INSTRUMENT"],
            ]
            patched_out = os.environ.get("E02_PATCHED_RUNTIME")
            if patched_out:
                cmd += ["--patched-out", patched_out]
            subprocess.run(cmd, check=True)
            break
    os.execv(real, [real] + args)
    return 127


if __name__ == "__main__":
    sys.exit(main())
