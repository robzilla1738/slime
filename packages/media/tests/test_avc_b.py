"""Compare display-order Annex B and decode-order MP4 against FFmpeg."""
from pathlib import Path
import json
import subprocess
import sys
import tempfile

from test_h264 import decode, ffmpeg
from test_h264_cabac import encode
from test_mp4_video import compare


def exercise(cli, root):
    source = "testsrc2=size=130x94:rate=12"
    for name, frames, options in [
        ("p", 4, "bframes=0"),
        ("cavlc", 13, "bframes=1:cabac=0:direct=spatial:weightb=0"),
        ("spatial", 17, "bframes=2:direct=spatial:weightb=1:slices=3"),
        ("temporal", 21, "bframes=3:direct=temporal:ref=3:weightb=1"),
        ("refresh", 24, "bframes=2:direct=auto:ref=3:keyint=8:weightp=2"),
        ("hierarchy", 33, "bframes=3:direct=auto:ref=3:b-pyramid=normal:weightp=2"),
    ]:
        path = root / (name + ".h264")
        expected = encode(path, source, frames, "high", "b-adapt=0:b-pyramid=none:" + options)
        info = json.loads(subprocess.check_output([
            "ffprobe", "-v", "error", "-select_streams", "v", "-show_entries",
            "frame=pict_type,pkt_pos", "-of", "json", path]))["frames"]
        assert len(info) == frames
        assert any(frame["pict_type"] == "B" for frame in info) == (name != "p")
        compare(cli, path, "h264-video", expected)
        print(name, frames, "exact")
    movie = root / "hierarchy.mp4"
    ffmpeg("-i", path, "-c:v", "copy", movie)
    order = sorted(range(len(info)), key=lambda i: int(info[i]["pkt_pos"]))
    assert order != list(range(frames))
    size = 130 * 94 * 3 // 2
    compare(cli, movie, "mp4-h264", b"".join(expected[i*size:(i+1)*size] for i in order))
    prior = root / "prior.yuv"
    prior.write_bytes(b"prior")
    path.write_bytes(path.read_bytes()[:-51])
    assert decode(cli, path, prior, "h264-video").returncode == 1
    assert prior.read_bytes() == b"prior"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
