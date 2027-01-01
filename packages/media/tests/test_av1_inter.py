"""Cross-check displayed low-delay AV1 pictures against libdav1d."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from test_av1_video import compare, encode, run


def low_delay(path, source, frames):
    subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", source,
                    "-frames:v", str(frames), "-c:v", "libsvtav1", "-preset", "11",
                    "-crf", "32", "-g", "32", "-svtav1-params", "pred-struct=1:enable-restoration=0",
                    "-pix_fmt", "yuv420p", "-f", "obu", "-y", path],
                   check=True, capture_output=True)
    trace = subprocess.run(["ffmpeg", "-i", path, "-c:v", "copy", "-bsf:v", "trace_headers",
                            "-f", "null", "-"], check=True, text=True, capture_output=True).stderr
    assert len(re.findall(r"frame_type\s+01 = 1", trace)) == frames - 1


def exercise(cli, root):
    control = root / "control.obu"
    encode(control, "128x96", 2)
    compare(cli, control, "av1-video")
    print("intra control exact")
    for name, source, count in [
        ("solid", "color=red:size=128x96", 8),
        ("crop", "testsrc2=size=130x94:rate=8", 4),
        ("motion", "testsrc2=size=128x96:rate=8", 7),
        ("refresh", "testsrc2=size=194x126:rate=12", 14),
        ("scroll", "testsrc=size=160x96,scroll=h=0.015:v=0.011", 5),
    ]:
        path = root / (name + ".obu")
        low_delay(path, source, count)
        compare(cli, path, "av1-video")
        print(name, count, "exact")
    for ext, mode in [("ivf", "av1-ivf"), ("webm", "webm-av1"), ("mp4", "mp4-av1")]:
        movie = root / ("scroll." + ext)
        subprocess.run(["ffmpeg", "-loglevel", "error", "-i", path, "-c:v", "copy", movie], check=True)
        compare(cli, movie, mode)
    original = (root / "out.raw").read_bytes()
    # Remove just the keyframe OBU, preserving the sequence header. The
    # first inter frame must fail before looking up a reference picture.
    data = path.read_bytes()
    assert data.startswith(bytes([18, 0, 10])) and data[3] < 128
    start = 4 + data[3]
    second = data.index(bytes([18, 0]), start)
    for damaged in (data[:-5], data[:start] + data[second:]):
        path.write_bytes(damaged)
        assert run(cli, path, "av1-video").returncode == 1
        assert (root / "out.raw").read_bytes() == original


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
