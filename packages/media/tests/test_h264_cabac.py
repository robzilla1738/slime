"""Decode x264 Main-profile CABAC video with intra and motion partitions."""
from pathlib import Path
import sys
import tempfile

from test_h264 import decode, ffmpeg
from test_mp4_video import compare


def encode(path, source, frames, profile, options):
    params = "bframes=0:weightp=0:ref=1:scenecut=0:" + options
    ffmpeg("-f", "lavfi", "-i", source, "-pix_fmt", "yuv420p", "-frames:v", str(frames),
           "-threads", "1", "-c:v", "libx264", "-profile:v", profile, "-x264-params", params,
           "-crf", "22", "-y", path)
    data = path.read_bytes()
    if profile == "main":
        assert b"\x00\x00\x01\x67\x4d" in data
        pos = data.index(b"\x00\x00\x01\x68") + 4
        assert data[pos] & 0xe0 == 0xe0, "PPS must signal entropy_coding_mode_flag = 1"
    return ffmpeg("-c:v", "h264", "-i", path, "-fps_mode", "passthrough", "-pix_fmt", "yuv420p",
                  "-f", "rawvideo", "-")


def exercise(cli, root):
    control = root / "baseline.h264"
    compare(cli, control, "h264-video", encode(control, "testsrc2=size=96x80", 3, "baseline", "cabac=0"))
    for name, source, options, frames in [
        ("red", "color=red:size=16x16", "", 1),
        ("chart", "testsrc2=size=128x96", "keyint=1", 1),
        ("crop", "testsrc=size=130x94", "slices=3:keyint=1", 1),
        ("static", "color=yellow:size=64x64", "", 7),
        ("motion", "testsrc2=size=130x94:rate=13", "partitions=all", 8),
        ("fractional", "testsrc=size=158x82,scroll=h=0.021:v=0.017", "cabac-idc=1", 7),
        ("refresh", "testsrc2=size=176x112:rate=12", "cabac-idc=2:slices=3:keyint=4", 10),
    ]:
        path = root / (name + ".h264")
        expected = encode(path, source, frames, "main", "cabac=1:" + options)
        compare(cli, path, "h264-video", expected)
        if frames == 1:
            compare(cli, path, "h264-idr", expected)
        print(name, "exact", len(expected))
    movie = root / "indexed.mp4"
    ffmpeg("-i", path, "-c:v", "copy", movie)
    compare(cli, movie, "mp4-h264", expected)
    data = path.read_bytes()
    bad = root / "bad.h264"
    prior = root / "prior.yuv"
    prior.write_bytes(b"prior")
    for payload in (data[12:], data[:-22], data[:data.index(b"\x00\x00\x01\x65") + 8]):
        bad.write_bytes(payload)
        result = decode(cli, bad, prior, "h264-video")
        assert result.returncode == 1 and b"ERR " in result.stderr, result
        assert prior.read_bytes() == b"prior"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
