"""Run generated Slime dependency graphs with an external watchdog."""

from pathlib import Path
import os
import subprocess
import sys


def native(root, cli):
    for n in range(1, 7):
        out = root / f"bin{n}"
        subprocess.run([cli, "build", root / f"native{n}.slime", "--target", "native",
                        "--out", out], stdout=subprocess.DEVNULL, timeout=90, check=True)
        binary = out / f"native{n}"
        rows = (root / f"cases{n}.txt").read_text().splitlines()
        for i, line in enumerate(rows):
            slots, mask, ok = line.split()
            env = dict(os.environ, SLIME_TASK_WORKERS=str([1, 2, 4][i % 3]))
            result = subprocess.run([binary, slots, mask], env=env, capture_output=True, timeout=8)
            if ok == "1":
                passed = result.returncode == 0 and result.stdout.strip() == str((1 << n) - 1).encode()
            else:
                passed = (result.returncode == 105 and b"task #" in result.stderr
                          and b"recv_wait" in result.stderr)
            if not passed:
                raise RuntimeError((n, line, env["SLIME_TASK_WORKERS"], result))
            if i % 500 == 0:
                print(n, i, line, flush=True)
        print("native passed", n, len(rows), flush=True)


if __name__ == "__main__":
    root = Path(sys.argv[1])
    if sys.argv[2] == "native":
        native(root, sys.argv[3])
    else:
        subprocess.run([sys.argv[3], root], check=True, timeout=900)
