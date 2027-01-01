"""Check actual AV1 temporal motion fields against an independent decoder."""
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile

from test_av1_video import compare


def check(cli, root, source, preset, frames):
    path = root / "stream.ivf"
    sp.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", source, "-frames:v", str(frames),
            "-c:v", "libsvtav1", "-preset", str(preset), "-g", "64", "-crf", "30",
            "-svtav1-params", "pred-struct=1:enable-restoration=0:enable-tf=0",
            "-pix_fmt", "yuv420p", "-y", path], capture_output=True, check=True)
    trace = sp.run(["ffmpeg", "-i", path, "-c:v", "copy", "-bsf:v", "trace_headers",
                    "-f", "null", "-"], capture_output=True, text=True, check=True).stderr
    if preset == 10:
        assert re.search(r"use_ref_frame_mvs\s+1 = 1", trace)
    compare(cli, path, "av1-ivf")
    print(source, preset, frames, "exact")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        cli = Path(sys.argv[1]).resolve()
        root = Path(tmp)
        check(cli, root, "color=blue:s=176x112:r=24", 11, 5)
        check(cli, root, "color=blue:s=176x112:r=24", 10, 7)
        check(cli, root, "testsrc2=s=176x112:r=24", 10, 12)
        check(cli, root, "testsrc=size=160x96,scroll=h=0.015:v=0.011", 10, 9)
