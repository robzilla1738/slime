"""Decode x264 Main-profile CABAC video with intra and motion partitions."""
from pathlib import Path
import sys
import subprocess
import re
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
        ("fade", "testsrc2=size=96x64:rate=10,fade=t=in:s=0:n=10", "weightp=2", 11),
        ("refresh", "testsrc2=size=176x112:rate=12", "cabac-idc=2:slices=3:keyint=4", 10),
    ]:
        path = root / (name + ".h264")
        expected = encode(path, source, frames, "main", "cabac=1:" + options)
        compare(cli, path, "h264-video", expected)
        if frames == 1:
            compare(cli, path, "h264-idr", expected)
        if name in ("fade", "fractional", "refresh"):
            trace = subprocess.run(["ffmpeg", "-i", path, "-c:v", "copy", "-bsf:v", "trace_headers",
                                    "-f", "null", "-"], text=True, capture_output=True, check=True).stderr
            if name == "fade":
                assert re.search(r"luma_weight_l0_flag\[0\]\s+1 = 1", trace)
            else:
                table = 1 if name == "fractional" else 2
                assert re.search(rf"cabac_init_idc\s+[01]+ = {table}", trace)
        print(name, "exact", len(expected))
    movie = root / "indexed.mp4"
    ffmpeg("-i", path, "-c:v", "copy", movie)
    compare(cli, movie, "mp4-h264", expected)
    # This remux repeats the parameter sets on refresh. A different level
    # inside a sample must not replace the configuration from avcC.
    inconsistent = bytearray(movie.read_bytes())
    first = int.from_bytes(inconsistent.split(b"stco", 1)[1][8:12], "big")
    assert inconsistent[first + 4] & 31 == 7
    inconsistent[first + 7] ^= 1
    movie.write_bytes(inconsistent)
    assert decode(cli, movie, root / "indexed.yuv", "mp4-h264").returncode == 1
    assert (root / "indexed.yuv").read_bytes() == expected
    data = path.read_bytes()
    padded = root / "padding.h264"
    padded.write_bytes(data + bytes([0, 0, 3, 0, 0, 3]))
    compare(cli, padded, "h264-video", expected)
    bad = root / "bad.h264"
    prior = root / "prior.yuv"
    prior.write_bytes(b"prior")
    wrong_profile = data.replace(bytes([103, 77]), bytes([103, 66]), 1)
    assert wrong_profile != data
    for payload in (wrong_profile, data + bytes([128]), data[12:], data[:-22], data[:data.index(b"\x00\x00\x01\x65") + 8]):
        bad.write_bytes(payload)
        result = decode(cli, bad, prior, "h264-video")
        assert result.returncode == 1 and b"ERR " in result.stderr, result
        assert prior.read_bytes() == b"prior"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
