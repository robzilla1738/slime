"""Adaptive cyclic refresh on a moving sharply bounded stripe texture."""
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

cli = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as work:
    opts = dict(cwd=work, timeout=45, env={**os.environ, "SLIME_GRANT_FS_ROOT": work})
    sp.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i",
            "smptebars=s=258x194:r=16,scroll=h=0.014:v=0.018", "-frames:v", "22",
            "-c:v", "libvpx-vp9", "-b:v", "100k", "-minrate", "100k", "-maxrate", "100k",
            "-bufsize", "120k", "-threads", "1", "-deadline", "realtime", "-cpu-used", "5",
            "-aq-mode", "3", "-lag-in-frames", "0", "-g", "15", "clip.ivf"], check=True, **opts)
    expected = sp.check_output(["ffmpeg", "-v", "error", "-c:v", "libvpx-vp9",
                                "-i", "clip.ivf", "-f", "rawvideo", "-"], **opts)
    sp.run([cli, "vp9-ivf", "clip.ivf", "out"], check=True, **opts)
    assert len(expected) == 258*194*22*3//2
    assert (Path(work)/"out").read_bytes() == expected
