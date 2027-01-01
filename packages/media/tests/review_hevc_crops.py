"""Decode moving geometry with a near-boundary crop and repeated IDR headers."""
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

cli = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as work:
    opts = dict(cwd=work, timeout=30, env={**os.environ, "SLIME_GRANT_FS_ROOT": work})
    sp.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=194x126:rate=17",
            "-frames:v", "7", "-c:v", "libx265", "-x265-params",
            "pools=none:frame-threads=1:wpp=0:keyint=1:log-level=error:crf=23",
            "-f", "hevc", "clip.hevc"], check=True, **opts)
    expected = sp.check_output(["ffmpeg", "-v", "error", "-i", "clip.hevc",
                                "-f", "rawvideo", "-"], **opts)
    assert len(expected) == 194*126*3*7//2
    sp.run([cli, "hevc-video", "clip.hevc", "frames"], check=True, **opts)
    actual = (Path(work)/"frames").read_bytes()
    assert len(actual) == len(expected)
    assert actual == expected, (sum(a != b for a,b in zip(actual,expected)),next((i,a,b) for i,(a,b) in enumerate(zip(actual,expected)) if a != b))
