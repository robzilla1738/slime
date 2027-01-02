"""Live WebM with no seek table, emitted to a non-seekable pipe."""
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

cli = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as work:
    opts = dict(cwd=work, timeout=30, env={**os.environ, "SLIME_GRANT_FS_ROOT": work})
    wire = sp.check_output(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
                            "testsrc2=size=172x104:rate=20", "-frames:v", "17",
                            "-c:v", "libvpx-vp9", "-g", "6", "-lag-in-frames", "0",
                            "-threads", "1", "-live", "1", "-cluster_time_limit", "110",
                            "-f", "webm", "pipe:1"], **opts)
    (Path(work)/"wire").write_bytes(wire)
    expected = sp.check_output(["ffmpeg", "-v", "error", "-c:v", "vp9",
                                "-i", "wire", "-f", "rawvideo", "-"], **opts)
    assert len(expected) == 172*104*3*17//2
    sp.run([cli, "webm-vp9", "wire", "frames"], check=True, **opts)
    assert (Path(work)/"frames").read_bytes() == expected
