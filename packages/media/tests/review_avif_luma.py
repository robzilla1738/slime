"""Use a limited-range ten-bit grayscale ramp, including the low two bits."""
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
                   for f in range(1) for k in range(94*66)) + struct.pack("<H", 512)*(words-94*66)
    subprocess.run(["ffmpeg", "-v", "error", "-f", "rawvideo", "-pix_fmt", "yuv420p10le",
                    "-s", "94x66", "-r", "12", "-i", "-", "-c:v", "libsvtav1", "-preset", "9",
                    "-svtav1-params", "lp=1:pred-struct=1:matrix-coefficients=6", "-crf", "20", "-f", "avif",
                    "ramp.avif"], input=src, check=True, **opts)
    ref = subprocess.check_output(["ffmpeg", "-v", "error", "-i", "ramp.avif",
                                    "-pix_fmt", "yuv420p10le", "-f", "rawvideo", "-"], **opts)
    assert len(ref) == len(src)
    samples = struct.unpack("<%dH" % words, ref)
    assert all(abs(c - 512) <= 3 for c in samples[94*66:])
    assert any(y & 3 for y in samples)
    expected = bytearray()
    # ITU-R BT.601 limited-range inverse matrix in exact rational arithmetic.
    from fractions import Fraction
    for i in range(94*66):
        offset = (i//188)*47 + i%94//2
        cb = Fraction(samples[94*66 + offset] - 512, 896)
        cr = Fraction(samples[94*66*5//4 + offset] - 512, 896)
        y = Fraction(samples[i]-64, 876)
        r = y + cr*1402/1000
        b = y + cb*1772/1000
        g = (1000*y - 299*r - 114*b)/587
        expected.extend(min(255, max(0, int(v*255 + Fraction(1, 2)))) for v in (r,g,b))
        expected.append(255)
    subprocess.run([cli, "avif-decode", "ramp.avif", "out"], check=True, **opts)
    got = (Path(tmp) / "out").read_bytes()
    assert got == expected
