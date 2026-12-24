"""Measure the linked importer directly. The producer is a separate process."""
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import tempfile

binary = Path(sys.argv[1])
rows_per_block = 65536
blocks = 512
template = b"".join(
    f"000000000BLOCK{i:06d},0000000125\n".encode() for i in range(rows_per_block)
)
assert len(template) * blocks == 1 << 30

def sample(mode, workers, source):
    cmd = [binary, "--dedup=" + mode, "--workers", str(workers)]
    start = time.monotonic()
    subprocess.run(cmd + ["--dry-run"], input=b"", capture_output=True, check=True)
    startup_ms = (time.monotonic() - start) * 1000
    start = time.monotonic()
    with subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as child:
        child.stdin.write(b"1,125\n")
        child.stdin.flush()
        assert child.stdout.readline() == b"1,125,Insert,0\n"
        first_ms = (time.monotonic() - start) * 1000
        child.stdin.close()
        assert child.wait() == 0
    source.seek(0)
    start = time.monotonic()
    with subprocess.Popen(cmd + ["--stats", "--dry-run"], stdin=source,
                          stdout=subprocess.DEVNULL, stderr=subprocess.PIPE) as child:
        _, status, usage = os.wait4(child.pid, 0)
        child.returncode = os.waitstatus_to_exitcode(status)
        elapsed = time.monotonic() - start
        log = child.stderr.read()
        assert child.returncode == 0, log
    summary, stats = map(json.loads, log.splitlines())
    assert summary["inserted"] == blocks * rows_per_block
    assert summary["total_cents"] == 125 * blocks * rows_per_block
    rss = usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024)
    print(json.dumps(dict(mode=mode, workers=workers, linked_bytes=binary.stat().st_size,
                          bytes=1 << 30, startup_ms=startup_ms, first_ms=first_ms, elapsed=elapsed, rss=rss,
                          mib_per_second=1024/elapsed, summary=summary, stats=stats)), flush=True)
    assert rss <= 64 << 20, rss

with tempfile.TemporaryFile() as source:
    for block in range(blocks):
        source.write(template.replace(b"BLOCK", f"{block:05d}".encode()))
    assert source.tell() == 1 << 30
    for profile in sys.argv[2:] or ("none:0", "none:4", "sqlite:1", "sqlite:4"):
        mode, workers = profile.split(":")
        sample(mode, int(workers), source)
