"""Use a moving ten-bit ramp in each channel, including the low two bits."""
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

cli = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as tmp:
    opts = dict(cwd=tmp, env={**os.environ, "SLIME_GRANT_FS_ROOT": tmp}, timeout=60)
    words = (102*70*3)//2
    src = b"".join(struct.pack("<H", (k*5+f*123+(k//102)*9)%1024)
                   for f in range(7) for k in range(words))
    subprocess.run(["ffmpeg", "-v", "error", "-f", "rawvideo", "-pix_fmt", "yuv420p10le",
                    "-s", "102x70", "-r", "12", "-i", "-", "-c:v", "libx265",
                    "-x265-params", "log-level=error:pools=none:frame-threads=1:keyint=4:bframes=1:open-gop=0:qp=17",
                    "ramp.hevc"], input=src, check=True, **opts)
    ref = subprocess.check_output(["ffmpeg", "-v", "error", "-i", "ramp.hevc",
                                    "-pix_fmt", "yuv420p10le", "-f", "rawvideo", "-"], **opts)
    assert len(ref) == len(src)
    assert any(byte & 3 for byte in ref[::2])
    subprocess.run([cli, "hevc-main10", "ramp.hevc", "out"], check=True, **opts)
    got = (Path(tmp) / "out").read_bytes()
    assert got == ref, (len(got), next((i//2 for i,(a,b) in enumerate(zip(got,ref)) if a != b), None))
