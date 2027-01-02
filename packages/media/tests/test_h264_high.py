"""Independent libx264 High profile streams, with both entropy modes and MP4."""
from pathlib import Path
import sys
import tempfile

from test_h264 import decode, ffmpeg
from test_h264_cabac import encode
from test_mp4_video import compare


def exercise(cli, root):
    control = root / "main.h264"
    compare(cli, control, "h264-video", encode(control, "testsrc2=size=96x80", 3, "main", "cabac=1"))
    print("Main control exact")
    for name, source, frames, options in [
        ("flat", "color=red:size=32x32", 1, "cabac=1"),
        ("intra", "testsrc=size=162x90", 1, "cabac=1:partitions=i8x8"),
        ("cavlc", "testsrc2=size=194x126", 9, "cabac=0:partitions=all"),
        ("scroll", "testsrc=size=174x90,scroll=h=0.025:v=0.016", 7, "cabac=1:cabac-idc=1"),
        ("refresh", "testsrc2=size=192x128", 11, "cabac=1:cabac-idc=2:keyint=5:slices=3"),
    ]:
        path = root / (name + ".h264")
        expected = encode(path, source, frames, "high", options + ":8x8dct=1")
        data = path.read_bytes()
        assert bytes([0, 0, 1, 103, 100]) in data
        pps = data.index(bytes([0, 0, 1, 104])) + 4
        assert bool(data[pps] & 32) == ("cabac=1" in options)
        compare(cli, path, "h264-video", expected)
        if frames == 1:
            compare(cli, path, "h264-idr", expected)
        print(name, "exact", len(expected))
    movie = root / "indexed.mp4"
    ffmpeg("-i", path, "-c:v", "copy", movie)
    compare(cli, movie, "mp4-h264", expected)
    # The avcC extension must agree with the 8-bit 4:2:0 bitstream.
    content = bytearray(movie.read_bytes())
    config = content.index(b"avcC")
    end = config - 4 + int.from_bytes(content[config - 4:config], "big")
    assert content[end - 4:end] == bytes([253, 248, 248, 0])
    content[end - 3] |= 2
    movie.write_bytes(content)
    previous = root / "prior.yuv"
    previous.write_bytes(b"prior")
    assert decode(cli, movie, previous, "mp4-h264").returncode == 1
    path.write_bytes(data[:-48])
    assert decode(cli, path, previous, "h264-video").returncode == 1
    assert previous.read_bytes() == b"prior"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
