"""Multiple short-term H.264 reference pictures and L0 list changes."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from test_h264 import decode, ffmpeg
from test_h264_cabac import encode
from test_mp4_video import compare


def exercise(cli, root):
    source = "testsrc2=size=194x126:rate=12"
    for name, profile, frames, options in [
        ("one", "main", 4, "ref=1:cabac=1"),
        ("two", "baseline", 20, "ref=2:cabac=0"),
        ("four", "high", 20, "cabac=0:8x8dct=1:ref=4"),
        ("slices", "high", 20, "cabac=1:8x8dct=1:ref=4:slices=3"),
        ("reset", "high", 19, "cabac=1:ref=3:keyint=8"),
        ("weighted", "high", 20, "ref=3:8x8dct=1:weightp=2"),
    ]:
        path = root / (name + ".h264")
        expected = encode(path, source, frames, profile, options)
        trace = subprocess.run(["ffmpeg", "-i", path, "-c:v", "copy", "-bsf:v", "trace_headers",
                                "-f", "null", "-"], text=True, capture_output=True, check=True).stderr
        limit = int(re.search(r"max_num_ref_frames\s+\d+ = (\d+)", trace)[1])
        assert limit == int(re.search(r"ref=(\d+)", options)[1])
        if name == "weighted":
            assert re.search(r"ref_pic_list_modification_flag_l0\s+1 = 1", trace)
        compare(cli, path, "h264-video", expected)
        print(name, frames, "exact")
    movie = root / "weighted.mp4"
    ffmpeg("-i", path, "-c:v", "copy", movie)
    compare(cli, movie, "mp4-h264", expected)
    previous = root / "output.raw"
    previous.write_bytes(b"prior")
    path.write_bytes(path.read_bytes()[:-43])
    assert decode(cli, path, previous, "h264-video").returncode == 1
    assert previous.read_bytes() == b"prior"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
