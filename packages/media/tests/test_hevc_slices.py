"""Independent row slices with uneven boundaries, filtering and reordered pictures."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from test_h264 import decode, ffmpeg
from test_hevc import compare
from test_hevc_inter import stream
from test_mp4_video import compare as compare_index


def exercise(cli, root):
    for name, frames, count, flags in [
        ("whole", 3, 1, ""),
        ("plain", 5, 2, ":no-deblock=1:no-sao=1:aq-mode=0"),
        ("intra", 4, 3, ":keyint=1"),
        ("inter", 9, 3, ":scaling-list=default:ref=3"),
        ("hierarchy", 13, 4, ":ctu=32:ref=3:bframes=3:b-adapt=0"),
        ("rows", 8, 5, ":rect=1:amp=1:ref=3"),
    ]:
        path = root / (name + ".hevc")
        stream(path, "testsrc2=size=238x270:rate=15", frames,
               f"pools=2:wpp=1:slices={count}" + flags)
        info = subprocess.run(["ffmpeg", "-i", path, "-c", "copy", "-bsf:v", "trace_headers",
                               "-f", "null", "-"], check=True, text=True, capture_output=True)
        assert info.stderr.count("slice_segment_address") == frames * (count - 1)
        compare(cli, path)
    raw = path.with_suffix(".raw").read_bytes()
    mp4 = root / "rows.mp4"
    ffmpeg("-i", path, "-c", "copy", "-tag:v", "hvc1", mp4)
    compare_index(cli, mp4, "mp4-hevc", raw)
    units = re.split(rb"\x00\x00\x00?\x01", path.read_bytes())[1:]
    start = next(i for i, n in enumerate(units) if n[0] // 2 < 32)
    old = root / "prior.raw"
    old.write_bytes(b"unchanged")
    for item in [units[:-1], units[:start+1] + units[start+2:],
                 units[:start+2] + units[start+1:], units[:start] + units[start+1:]]:
        bad = root / "broken.hevc"
        bad.write_bytes(b"".join(b"\0\0\0\1" + unit for unit in item))
        assert decode(cli, bad, old, "hevc-video").returncode == 1
        assert old.read_bytes() == b"unchanged"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
