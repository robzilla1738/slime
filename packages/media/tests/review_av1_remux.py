"""Check a moving diagonal gradient both before and after remuxing into WebM."""
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

cli = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as work:
    opts = dict(cwd=work, timeout=30, env={**os.environ, "SLIME_GRANT_FS_ROOT": work})
    w, h = 126, 82
    planes = bytes((x*7 + y*5 + t*29 + p*60) % 256 for t in range(5) for p in range(3)
                   for y in range(h//2 if p else h) for x in range(w//2 if p else w))
    sp.run(["ffmpeg", "-v", "error", "-f", "rawvideo", "-pix_fmt", "yuv420p",
            "-s", f"{w}x{h}", "-i", "-", "-c:v", "libsvtav1", "-g", "1",
            "-preset", "6", "-crf", "24", "-threads", "1", "clip.ivf"],
           input=planes, check=True, **opts)
    sp.run(["ffmpeg", "-v", "error", "-i", "clip.ivf", "-c:v", "copy",
            "-cluster_time_limit", "30", "clip.webm"], check=True, **opts)
    expected = sp.check_output(["ffmpeg", "-v", "error", "-c:v", "libdav1d",
                                "-i", "clip.ivf", "-f", "rawvideo", "-"], **opts)
    assert len(expected) == len(planes)
    for command, ext in (("av1-ivf", "ivf"), ("webm-av1", "webm")):
        sp.run([cli, command, "clip."+ext, "out."+ext], check=True, **opts)
        assert (Path(work)/("out."+ext)).read_bytes() == expected
