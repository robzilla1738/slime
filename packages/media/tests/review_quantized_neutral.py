"""Independent check of luma reconstruction over tiny and odd superblock boundaries."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from PIL import Image


def check(binary):
    exe = Path(binary).resolve()
    with tempfile.TemporaryDirectory() as d:
        opts = dict(cwd=d, env={**os.environ, "SLIME_GRANT_FS_ROOT": d}, timeout=15)
        for w, h, quality in [(5, 7, 18), (63, 65, 55), (131, 21, 84), (65, 133, 40)]:
            # Dense ripples alternating with near-flat runs expose in-loop filter errors.
            y = bytes(((x * x ^ r * 27) if (x // 17 + r // 5) % 3 else 55 + r // 8) % 256
                      for r in range(h) for x in range(w))
            src = Path(d) / "ripples.avif"
            Image.frombytes("L", (w, h), y).convert("RGB").save(
                src, quality=quality, speed=6, subsampling="4:4:4")
            expected = subprocess.check_output([
                "ffmpeg", "-v", "error", "-c:v", "libdav1d", "-i", src.name,
                "-pix_fmt", "rgba", "-f", "rawvideo", "-"], **opts)
            dest = src.with_suffix(".rgba")
            subprocess.run([exe, "avif-decode", src.name, dest.name], check=True, **opts)
            got = dest.read_bytes()
            assert len(got) == len(expected) == w * h * 4
            assert got == expected, (w, h, max(abs(a - b) for a, b in zip(expected, got)))


if __name__ == "__main__":
    check(sys.argv[1])
