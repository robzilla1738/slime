"""VP9 spatial, temporal and retained segment maps, compared across decoders."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from test_vp9_video import check


def test(cli, root):
    for mode in ["none", "variance", "complexity", "cyclic", "equator360"]:
        args = ["-aq-mode", mode, "-lag-in-frames", "0", "-auto-alt-ref", "0"]
        if mode == "cyclic":
            args += ["-deadline", "realtime", "-cpu-used", "6", "-b:v", "120k",
                     "-maxrate", "120k", "-minrate", "120k", "-bufsize", "120k"]
        check(cli, root, "testsrc2=size=194x126:rate=12", 10, args)
        trace = subprocess.run(["ffmpeg", "-i", root / "video.ivf", "-c:v", "copy",
                                "-bsf:v", "trace_headers", "-f", "null", "-"],
                               check=True, text=True, capture_output=True).stderr
        enabled = re.search(r"segmentation_enabled\s+1 = 1", trace)
        assert bool(enabled) == (mode != "none")
        if mode == "cyclic":
            assert re.search(r"segmentation_temporal_update\s+1 = 1", trace)
        print(mode, "exact")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        test(Path(sys.argv[1]).resolve(), Path(tmp))
