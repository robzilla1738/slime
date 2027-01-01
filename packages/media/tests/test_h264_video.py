"""Exact H.264 predictive video output through the standalone media client."""
from pathlib import Path
import sys
import tempfile

from test_h264 import decode, ffmpeg


def check(cli, root, name, source, options, frames=10):
    path = root / (name + ".h264")
    target = root / (name + ".yuv")
    ffmpeg("-f", "lavfi", "-i", source, "-pix_fmt", "yuv420p", "-c:v", "libx264",
           "-threads", "1", "-frames:v", str(frames), "-profile:v", "baseline", "-qp", "23",
           "-x264-params", "ref=1:scenecut=0:" + options, str(path))
    data = path.read_bytes()
    assert b"\x00\x00\x01\x41" in data, "must include predictive slices"
    # Raw Annex B has no container clock. Without passthrough FFmpeg
    # duplicates each 12 fps crop frame to produce 24 fps.
    reference = ffmpeg("-c:v", "h264", "-i", str(path), "-fps_mode", "passthrough",
                       "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
    dims = source.split("size=")[1].split(",")[0].split(":")[0]
    width, height = map(int, dims.split("x"))
    assert len(reference) == width * height * 3 // 2 * frames
    result = decode(cli, path, target, "h264-video")
    assert result.returncode == 0, (name, result)
    actual = target.read_bytes()
    assert len(actual) == len(reference), (name, len(actual), len(reference))
    if actual != reference:
        i = next(i for i, pair in enumerate(zip(actual, reference)) if pair[0] != pair[1])
        raise AssertionError((name, i, actual[i], reference[i]))
    print(name, "exact", len(actual), "bytes")
    return data


def run(cli, root):
    check(cli, root, "static", "color=yellow:size=48x48", "no-deblock=1")
    check(cli, root, "motion", "testsrc2=size=96x80:rate=8", "no-deblock=1")
    check(cli, root, "crop", "testsrc2=size=126x82:rate=12", "deblock=1,1")
    check(cli, root, "fractional", "testsrc2=size=160x96,scroll=h=0.021:v=0.017", "partitions=all")
    data = check(cli, root, "refresh", "testsrc2=size=128x96", "slices=3:keyint=5", 14)
    bad = root / "bad.h264"
    for sample in [data[6:], data[:-10], data[:data.index(b"\x00\x00\x01\x65")]]:
        bad.write_bytes(sample)
        result = decode(cli, bad, root / "bad.yuv", "h264-video")
        assert result.returncode == 1 and b"ERR " in result.stderr, result
    print("invalid streams rejected")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(Path(sys.argv[1]).resolve(), Path(tmp))
