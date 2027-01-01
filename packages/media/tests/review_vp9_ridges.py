"""Odd-sized raw YUV planes with independent moving discontinuities."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def challenge(cli):
    cli = Path(cli).resolve()
    with tempfile.TemporaryDirectory() as work:
        opts = dict(cwd=work, timeout=20, env={**os.environ, "SLIME_GRANT_FS_ROOT": work})
        for w, h in [(9, 3), (65, 127), (129, 73)]:
            src = bytearray()
            for t in range(3):
                for p in range(3):
                    width = (w + 1)//2 if p else w
                    height = (h + 1)//2 if p else h
                    for row in range(height):
                        src.extend(((x * 19 ^ row * (p+1) * 17) + 71*t + 40*p) & 255
                                   for x in range(width))
            subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "yuv420p",
                            "-s", f"{w}x{h}", "-i", "-", "-c:v", "libvpx-vp9", "-g", "1",
                            "-b:v", "0", "-crf", "37", "-threads", "1", "v.ivf"],
                           input=src, check=True, **opts)
            expected = subprocess.check_output(["ffmpeg", "-v", "error", "-c:v", "vp9",
                                                "-i", "v.ivf", "-f", "rawvideo", "-"], **opts)
            subprocess.run([cli, "vp9-ivf", "v.ivf", "pixels"], check=True, **opts)
            got = (Path(work)/"pixels").read_bytes()
            assert len(got) == len(expected) == len(src)
            assert got == expected, (w, h, next(i for i, (a,b) in enumerate(zip(got,expected)) if a != b))
            print(w, h, len(got), "matched")
            ivf = Path(work)/"v.ivf"
            ivf.write_bytes(ivf.read_bytes()[:-1])
            truncated = subprocess.run([cli, "vp9-ivf", "v.ivf", "pixels"], **opts)
            assert truncated.returncode == 1
            assert (Path(work)/"pixels").read_bytes() == got


if __name__ == "__main__":
    challenge(sys.argv[1])
