"""Measure a streamed 1 GiB file with checked output counts and a process RSS gate."""
from pathlib import Path
import json
import os
import subprocess
import sys
import tempfile
import time

binary = Path(sys.argv[1])
rows = 1 << 23
with tempfile.TemporaryFile() as fixture:
    lines = []
    for i in range(4096):
        record = ('{"ts_ms":%d,"level":"%s","component":"storage","msg":"'
                  % (i * 4, "ERROR" if i % 4 == 0 else "INFO")).encode()
        lines.append(record + b"x" * (125 - len(record)) + b'"}\n')
    block = b"".join(lines)
    for _ in range(rows // 4096):
        fixture.write(block)
    assert fixture.tell() == 1 << 30
    fixture.seek(0)
    start = time.monotonic()
    with subprocess.Popen([binary, "--level", "ERROR", "--component", "storage"],
                          stdin=fixture, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE) as child:
        _, status, usage = os.wait4(child.pid, 0)
        child.returncode = os.waitstatus_to_exitcode(status)
        elapsed = time.monotonic() - start
        log = child.stderr.read()
        assert child.returncode == 0, log
        summary = json.loads(log)
    assert summary["valid"] == rows and summary["invalid"] == 0
    assert summary["matched_rows"] == rows // 4
    assert summary["matched_export_bytes"] == 1 << 28
    rss = usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024)
    print(json.dumps(dict(bytes=1 << 30, seconds=elapsed, rss=rss, summary=summary)))
    assert rss <= 64 << 20
