"""Compare safe Slime HEVC intra pictures against FFmpeg's independent decoder."""
from pathlib import Path
import subprocess
import sys
import tempfile

from test_h264 import decode, ffmpeg


def encode(path, source, qp, options, frames=1):
    params = f"log-level=error:pools=none:frame-threads=1:wpp=0:keyint=1:qp={qp}:{options}"
    ffmpeg("-f", "lavfi", "-i", source, "-pix_fmt", "yuv420p", "-c:v", "libx265",
           "-x265-params", params, "-frames:v", str(frames), "-y", path)


def compare(cli, path):
    result = decode(cli, path, path.with_suffix(".raw"), "hevc-video")
    assert result.returncode == 0, (path.name, result)
    expected = ffmpeg("-c:v", "hevc", "-i", path, "-fps_mode", "passthrough", "-pix_fmt",
                      "yuv420p", "-f", "rawvideo", "-")
    actual = path.with_suffix(".raw").read_bytes()
    assert len(actual) == len(expected)
    if actual != expected:
        first = next(i for i, (a, b) in enumerate(zip(actual, expected)) if a != b)
        raise AssertionError((path.name, first, actual[first], expected[first],
                              sum(a != b for a, b in zip(actual, expected))))
    print(path.stem, "exact", len(actual))


def exercise(cli, root):
    control = root / "control.h264"
    ffmpeg("-f", "lavfi", "-i", "color=red:size=48x48", "-c:v", "libx264", "-profile:v",
           "baseline", "-frames:v", "1", "-y", control)
    assert decode(cli, control, root / "control.raw", "h264-video").returncode == 0
    off = "no-deblock=1:no-sao=1"
    for name, source, qp, opts, frames in [
        ("red", "color=red:size=16x16", 24, off, 1),
        ("gray", "color=gray:size=64x64", 31, off, 1),
        ("gradient", "testsrc=size=64x64", 14, off, 1),
        ("chart", "testsrc2=size=96x80", 24, off + ":ctu=32", 1),
        ("crop", "testsrc2=size=126x82", 30, off + ":tu-intra-depth=3", 1),
        ("transform_skip", "testsrc2=size=108x74", 23, "tskip=1:tskip-fast=0", 1),
        ("lossless", "testsrc2=size=108x74", 23, "lossless=1", 1),
        ("deblock", "testsrc2=size=128x96", 23, "no-sao=1", 1),
        ("filters", "testsrc=size=128x96", 17, "deblock=1,-1", 1),
        ("multiple", "testsrc2=size=130x98:rate=5", 28, "ctu=32", 4),
    ]:
        path = root / (name + ".hevc")
        encode(path, source, qp, opts, frames)
        compare(cli, path)
    data = path.read_bytes()
    for size in (16, 32):
        groups = root / f"group{size}.hevc"
        ffmpeg("-f", "lavfi", "-i", "testsrc2=size=180x118:rate=9", "-pix_fmt", "yuv420p",
               "-c:v", "libx265", "-x265-params", "log-level=error:pools=none:frame-threads=1:wpp=0:"
               f"keyint=1:ctu=64:qg-size={size}", "-crf", "24", "-frames:v", "5", groups)
        compare(cli, groups)
    bad = root / "invalid.hevc"
    target = root / "prior.raw"
    target.write_bytes(b"prior")
    padded = root / "padded.hevc"
    padded.write_bytes(data + b"\x00\x00\x03" * 2)
    compare(cli, padded)
    for broken in (data + b"\x80", data[:-25], data[:90], data[7:], bytes([193]) + data[1:], control.read_bytes()):
        bad.write_bytes(broken)
        result = decode(cli, bad, target, "hevc-video")
        assert result.returncode == 1 and b"ERR " in result.stderr, result
        assert target.read_bytes() == b"prior"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
