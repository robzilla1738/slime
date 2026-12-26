#!/usr/bin/env python3
"""Execute every ```sh code block in docs/v0.0.7-tutorial.md inside an isolated
temp directory using only an installed Slime binary (no compiler checkout).

Usage:
    python3 -B tools/verify_v007_tutorial.py /absolute/path/to/installed/bin/slime
"""
from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TUTORIAL_PATH = ROOT / "docs" / "v0.0.7-tutorial.md"
SH_BLOCK_RE = re.compile(r"^```sh\n(.*?)^```[ \t]*$", re.MULTILINE | re.DOTALL)


def main() -> int:
    if len(sys.argv) != 2:
        sys.stderr.write(f"usage: {sys.argv[0]} /absolute/path/to/slime\n")
        return 2
    slime_bin = Path(sys.argv[1]).resolve()
    if not slime_bin.is_file() or not os.access(slime_bin, os.X_OK):
        sys.stderr.write(f"ERROR: not an executable file: {slime_bin}\n")
        return 2

    text = TUTORIAL_PATH.read_text(encoding="utf-8")
    blocks = SH_BLOCK_RE.findall(text)
    if not blocks:
        sys.stderr.write(f"ERROR: no ```sh blocks found in {TUTORIAL_PATH}\n")
        return 1

    with tempfile.TemporaryDirectory(prefix="slime-tutorial-verify-") as raw_tmp:
        tmp = Path(raw_tmp)
        work = tmp / "work"
        home = tmp / "home"
        scratch = tmp / "tmp"
        bin_dir = tmp / "bin"
        for d in (work, home, scratch, bin_dir):
            d.mkdir(parents=True, exist_ok=True)
        # Expose only the installed `slime` binary on PATH for Slime lookup.
        (bin_dir / "slime").symlink_to(slime_bin)

        env = {
            "PATH": f"{bin_dir}:{os.environ['PATH']}",
            "HOME": str(home),
            "TMPDIR": str(scratch),
            "TMP": str(scratch),
            "TEMP": str(scratch),
        }
        for key in ("LD_LIBRARY_PATH", "DEVELOPER_DIR", "SDKROOT"):
            if key in os.environ:
                env[key] = os.environ[key]

        script = "set -euo pipefail\n" + "\n".join(blocks) + "\n"
        res = subprocess.run(
            ["bash", "-c", script],
            cwd=work,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            timeout=120,
        )
        if res.returncode != 0:
            sys.stderr.write(f"FAIL: tutorial exited {res.returncode}\n")
            sys.stderr.write(f"--- stdout ---\n{res.stdout}\n")
            sys.stderr.write(f"--- stderr ---\n{res.stderr}\n")
            return res.returncode

        print(f"OK: executed {len(blocks)} sh blocks from {TUTORIAL_PATH.name} in clean install")
        print(res.stdout.strip())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
