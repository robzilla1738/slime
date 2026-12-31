"""Run the real S07 binary with a tracing Clang driver on Unix hosts."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

CASE = "select_timeout_fires_and_far_timeout_wakes_promptly"
ENTRIES = ["select_timeout_short", "select_timeout_short_in_task", "select_far_timeout_wakes"]
DRIVER = r"""#!/usr/bin/env python3
import os
from pathlib import Path
import subprocess
import sys
import time

args = sys.argv[1:]
cc = os.environ["REVIEW_CC"]
if not any(arg.endswith("slime_cap_clock.c") for arg in args):
    os.execv(cc, [cc, *args])
with open(os.environ["REVIEW_TRACE"], "a") as log:
    print("compile", file=log)
mode = os.environ["REVIEW_MODE"]
if mode == "bad-compile":
    sys.exit(47)
if mode == "delayed-compile":
    time.sleep(5.1)
idx = args.index("-o") + 1
exe = Path(args[idx])
args[idx] += ".review"
subprocess.run([cc, *args], check=True)
if mode == "real":
    # Keep these additional argument checks outside the timed dispatch.
    os.link(args[idx], os.environ["REVIEW_PROBE"])
exe.write_text('''#!/bin/sh
set -eu
echo "dispatch $$ $*" >> "$REVIEW_TRACE"
if [ "$1" = select_far_timeout_wakes ]; then
    case "$REVIEW_MODE" in
        bad-exit) exit 47 ;;
        malformed) echo invalid; exit 0 ;;
        wrong-result) echo 17; exit 0 ;;
        delayed-child) sleep 5.1 ;;
    esac
fi
exec "$0.review" "$@"
''')
exe.chmod(0o755)
"""


def main(binary):
    with tempfile.TemporaryDirectory(prefix="S07 clock review ") as tmp:
        root = Path(tmp)
        cc = root / "clang"
        cc.write_text(DRIVER)
        cc.chmod(0o755)
        probe = root / "probe"
        env = dict(os.environ, REVIEW_CC=shutil.which("clang"), REVIEW_PROBE=str(probe),
                   PATH=tmp + os.pathsep + os.environ["PATH"])
        expectations = {
            "real": "1 passed",
            "bad-compile": "clang failed",
            "bad-exit": "select_far_timeout_wakes exit",
            "malformed": "parse select_far_timeout_wakes",
            "wrong-result": "left: 17",
            "delayed-compile": "native hung",
            "delayed-child": "native hung",
        }
        for mode, expected in expectations.items():
            trace = root / mode
            result = subprocess.run(
                [binary, "--exact", CASE, "--nocapture"], timeout=60, text=True,
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                env=dict(env, REVIEW_MODE=mode, REVIEW_TRACE=str(trace)),
            )
            calls = trace.read_text().splitlines()
            assert calls.count("compile") == 1, calls
            if mode == "bad-compile":
                assert calls == ["compile"], calls
            else:
                assert [c.split()[2] for c in calls[1:]] == ENTRIES, calls
                assert len({c.split()[1] for c in calls[1:]}) == 3, calls
            assert expected in result.stdout, result.stdout
            if mode == "real":
                assert result.returncode == 0, result.stdout
                for args, status in [([], 2), (["unknown_case"], 3)]:
                    rejected = subprocess.run([probe, *args], capture_output=True, timeout=5)
                    assert rejected.returncode == status and not rejected.stdout, rejected
            else:
                assert result.returncode != 0 and "1 failed" in result.stdout, result.stdout
            print(mode, calls, result.returncode, flush=True)


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(strict=True))
