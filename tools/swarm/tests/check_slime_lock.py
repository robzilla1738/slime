#!/usr/bin/env python3
"""Real-tool integration check for ``refresh_slime_lock``.

Requires a built Slime binary::

    python3 tools/swarm/tests/check_slime_lock.py /path/to/slime

Copies packages/priority_queue to a temporary directory, invalidates its
slime.lock by touching the source, regenerates the lock through
SharedFileWriter, and verifies the new lock with ``slime check --locked``.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

TOOLS_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = TOOLS_DIR.parents[1]
sys.path.insert(0, str(TOOLS_DIR))

from shared_files import SharedFileWriter  # noqa: E402


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("slime", help="path to a built slime binary")
    args = parser.parse_args()
    slime = str(Path(args.slime).resolve())
    with tempfile.TemporaryDirectory(prefix="swarm-slime-lock-check-") as tmp:
        root = Path(tmp)
        package = root / "pkg"
        shutil.copytree(REPO_ROOT / "packages" / "priority_queue", package)
        lib = package / "src" / "lib.slime"
        lib.write_text(
            lib.read_text(encoding="utf-8")
            + "\n// refresh slime.lock integration check\n",
            encoding="utf-8",
        )
        old_lock = (package / "slime.lock").read_text(encoding="utf-8")
        writer = SharedFileWriter(slime=slime, timeout=300)
        changed = writer.apply(
            root, [{"op": "refresh_slime_lock", "package": "pkg"}]
        )
        new_lock = (package / "slime.lock").read_text(encoding="utf-8")
        if changed != ["pkg/slime.lock"]:
            raise SystemExit(f"unexpected changed list: {changed!r}")
        if new_lock == old_lock:
            raise SystemExit("slime.lock did not change after source edit")
        checked = subprocess.run(
            [slime, "check", "pkg", "--locked"],
            cwd=str(root),
            text=True,
            capture_output=True,
        )
        if checked.returncode != 0:
            raise SystemExit(
                f"slime check --locked failed: {checked.stderr or checked.stdout}"
            )
        again = writer.apply(
            root, [{"op": "refresh_slime_lock", "package": "pkg"}]
        )
        if again:
            raise SystemExit(f"second refresh was not idempotent: {again!r}")
        print(
            json.dumps(
                {
                    "changed": changed,
                    "lock_bytes": len(new_lock.encode("utf-8")),
                    "locked_check": "ok",
                    "idempotent": True,
                },
                sort_keys=True,
            )
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
