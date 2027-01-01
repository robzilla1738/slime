"""HEVC short-term list selection, temporal scaling and B pictures."""
import json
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
    src = "testsrc2=size=194x126:rate=12"
    cases = [
        ("one", src, 4, "ref=1"),
        ("multi", src, 13, "ref=4:temporal-mvp=0"),
        ("temporal", src, 17, "ref=3:rect=1:amp=1"),
        ("weights", src + ",fade=t=in:s=0:n=11", 15, "ref=4:weightp=1"),
        ("low", src, 11, "ref=1:bframes=1:b-adapt=0:b-pyramid=0:temporal-mvp=0"),
        ("hierarchy", src, 19, "ref=3:bframes=4:b-adapt=0:b-pyramid=1"),
        ("scroll", "testsrc=size=158x98,scroll=h=0.02:v=0.01", 15, "ref=3:bframes=3:rect=1"),
        ("open", src, 37, "ref=3:bframes=4:open-gop=1:keyint=12"),
        ("refresh", src, 24, "ref=3:bframes=3:weightb=1:keyint=11:pools=2:wpp=1"),
    ]
    for name, source, frames, opts in cases:
        path = root / (name + ".hevc")
        stream(path, source, frames, opts)
        trace = subprocess.run(["ffmpeg", "-i", path, "-c", "copy", "-bsf:v", "trace_headers",
                                "-f", "null", "-"], check=True, text=True, capture_output=True).stderr
        if name == "multi":
            assert re.search(r"num_ref_idx_l0_active_minus1\s+\d+ = 3", trace)
        if name == "open":
            assert re.search(r"nal_unit_type\s+\d+ = 21", trace)
        if "bframes" in opts:
            assert re.search(r"slice_type\s+1 = 0", trace)
        compare(cli, path)
    movie = root / "refresh.mp4"
    ffmpeg("-i", path, "-c", "copy", "-tag:v", "hev1", movie)
    positions = json.loads(subprocess.check_output([
        "ffprobe", "-v", "error", "-show_entries", "frame=pkt_pos", "-of", "json", path]))["frames"]
    order = sorted(range(frames), key=lambda i: int(positions[i]["pkt_pos"]))
    assert len(positions) == frames and order != list(range(frames))
    raw = path.with_suffix(".raw").read_bytes()
    size = 194 * 126 * 3 // 2
    compare_index(cli, movie, "mp4-hevc", b"".join(raw[i*size:(i+1)*size] for i in order))
    original = path.read_bytes()
    path.write_bytes(original[:-35])
    target = root / "prior.raw"
    target.write_bytes(b"untouched")
    assert decode(cli, path, target, "hevc-video").returncode == 1
    assert target.read_bytes() == b"untouched"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
