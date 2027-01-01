"""Adapt contexts across an odd-sized scrolling texture in both axes across the keyframe boundary."""
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

cli = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as work:
    opts = dict(cwd=work, timeout=30, env={**os.environ, "SLIME_GRANT_FS_ROOT": work})
    for w, h in ((93, 59), (139, 131)):
        src = bytearray()
        for t in range(15):
            for p in range(3):
                for y in range((h + 1)//2 if p else h):
                    for x in range((w + 1)//2 if p else w):
                        a = (x + 3*t) % 47
                        b = (y - t) % 29
                        src.append(((a*11) ^ (b*7 + 43*p)) & 255)
        sp.run(["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "yuv420p",
                "-s", f"{w}x{h}", "-i", "-", "-c:v", "libvpx-vp9", "-g", "9", "-lag-in-frames", "0",
                "-frame-parallel", "0", "-crf", "28", "-b:v", "0", "-threads", "1", "clip.ivf"], input=src, check=True, **opts)
        expected = sp.check_output(["ffmpeg", "-v", "error", "-c:v", "vp9",
                                    "-i", "clip.ivf", "-f", "rawvideo", "-"], **opts)
        sp.run([cli, "vp9-ivf", "clip.ivf", "frames"], check=True, **opts)
        result = (Path(work)/"frames").read_bytes()
        assert len(result) == len(expected) == len(src)
        assert result == expected, (w, h, next(i for i, (a,b) in enumerate(zip(result,expected)) if a != b))
        print(w, h, len(result), "matched")
