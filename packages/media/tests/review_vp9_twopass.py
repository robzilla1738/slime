"""Verify a two-pass VP9 packet sequence with serial adaptation and hidden slots."""
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

cli = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as work:
    opts = dict(cwd=work, timeout=45, env={**os.environ, "SLIME_GRANT_FS_ROOT": work})
    command = ["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
               "testsrc2=size=180x134:rate=20,scroll=h=0.007:v=0.012", "-frames:v", "35",
               "-c:v", "libvpx-vp9", "-b:v", "180k", "-threads", "1", "-frame-parallel", "0",
               "-auto-alt-ref", "1", "-lag-in-frames", "20", "-g", "35", "-pass"]
    sp.run([*command, "1", "-f", "null", "-"], check=True, **opts)
    sp.run([*command, "2", "clip.ivf"], check=True, **opts)
    root = Path(work)
    clip = (root/"clip.ivf").read_bytes()
    offset = 32
    hidden = 0
    while offset < len(clip):
        n = int.from_bytes(clip[offset:offset+4], "little")
        offset += 12 + n
        marker = clip[offset-1]
        if marker & 224 == 192:
            count = (marker & 7) + 1
            width = 1 + ((marker >> 3) & 3)
            if clip[offset-2-count*width] == marker:
                hidden += count-1
    assert hidden > 0
    expected = sp.check_output(["ffmpeg", "-v", "error", "-c:v", "vp9",
                                "-i", "clip.ivf", "-f", "rawvideo", "-"], **opts)
    sp.run([cli, "vp9-ivf", "clip.ivf", "out"], check=True, **opts)
    assert len(expected) == 180*134*35*3//2
    assert (root/"out").read_bytes() == expected
    print(hidden, "hidden and 35 displayed")
