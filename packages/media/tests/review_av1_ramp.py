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
    words = (94*66*3)//2
    src = b"".join(struct.pack("<H", (k*11+f*27+(k//94)*9)%1024)
                   for f in range(7) for k in range(words))
    subprocess.run(["ffmpeg", "-v", "error", "-f", "rawvideo", "-pix_fmt", "yuv420p10le",
                    "-s", "94x66", "-r", "12", "-i", "-", "-c:v", "libsvtav1", "-preset", "9",
                    "-svtav1-params", "lp=1:pred-struct=1", "-g", "5", "-crf", "20", "-f", "obu",
                    "ramp.obu"], input=src, check=True, **opts)
    ref = subprocess.check_output(["ffmpeg", "-v", "error", "-i", "ramp.obu",
                                    "-pix_fmt", "yuv420p10le", "-f", "rawvideo", "-"], **opts)
    assert len(ref) == len(src)
    assert any(byte & 3 for byte in ref[::2])
    subprocess.run([cli, "av1-main10", "ramp.obu", "out"], check=True, **opts)
    got = (Path(tmp) / "out").read_bytes()
    assert got == ref, (len(got), next((i//2 for i,(a,b) in enumerate(zip(got,ref)) if a != b), None))
