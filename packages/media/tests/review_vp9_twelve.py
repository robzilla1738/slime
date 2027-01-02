"""Use a moving twelve-bit ramp in each channel, including the low four bits."""
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

cli = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as tmp:
    opts = dict(cwd=tmp, env={**os.environ, "SLIME_GRANT_FS_ROOT": tmp}, timeout=60)
    words = (94*66*3)//2
    src = b"".join(struct.pack("<H", (k*11+f*27+(k//94)*9)%4096)
                   for f in range(7) for k in range(words))
    subprocess.run(["ffmpeg", "-v", "error", "-f", "rawvideo", "-pix_fmt", "yuv420p12le",
                    "-s", "94x66", "-r", "12", "-i", "-", "-c:v", "libvpx-vp9", "-profile:v", "2",
                    "-threads", "1", "-b:v", "0", "-g", "5", "-crf", "20", "-f", "ivf",
                    "ramp.ivf"], input=src, check=True, **opts)
    ref = subprocess.check_output(["ffmpeg", "-v", "error", "-i", "ramp.ivf",
                                    "-pix_fmt", "yuv420p12le", "-f", "rawvideo", "-"], **opts)
    assert len(ref) == len(src)
    assert any(byte & 15 for byte in ref[::2])
    subprocess.run([cli, "vp9-ivf-12", "ramp.ivf", "out"], check=True, **opts)
    got = (Path(tmp) / "out").read_bytes()
    assert got == ref, (len(got), next((i//2 for i,(a,b) in enumerate(zip(got,ref)) if a != b), None))
