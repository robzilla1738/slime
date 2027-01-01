"""Compare wavefront row decoding and two HEVC MP4 configuration layouts."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from test_h264 import decode, ffmpeg
from test_hevc import encode, compare
from test_mp4_video import replace, word, be, wide_offsets


def exercise(cli, folder):
    control = folder / "control.hevc"
    encode(control, "testsrc2=size=74x60", 21, "ctu=32")
    compare(cli, control)
    stream = folder / "rows.hevc"
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=258x146:rate=3", "-frames:v", "3", "-pix_fmt",
           "yuv420p", "-c:v", "libx265", "-x265-params", "log-level=error:pools=2:frame-threads=1:"
           "wpp=1:ctu=32:keyint=1", "-crf", "21", stream)
    trace = subprocess.run(["ffmpeg", "-i", stream, "-c:v", "copy", "-bsf:v", "trace_headers",
                            "-f", "null", "-"], text=True, check=True, capture_output=True).stderr
    offsets = re.findall(r"(\d+)\s+entry_point_offset_minus1\[0\]\s+([01]+)", trace)
    assert len(offsets) == 3 and len(re.findall(r"num_entry_point_offsets\s+\d+ = 4", trace)) == 3
    compare(cli, stream)
    expected = ffmpeg("-i", stream, "-fps_mode", "passthrough", "-f", "rawvideo", "-")
    assert len(expected) == 258 * 146 * 3 // 2 * 3
    target = folder / "planes.yuv"
    bad = folder / "invalid.mp4"
    for codec in ("hvc1", "hev1"):
        movie = folder / (codec + ".mp4")
        ffmpeg("-i", stream, "-c:v", "copy", "-tag:v", codec, movie)
        data = movie.read_bytes()
        first = word(data, data.index(b"stco") + 12)
        assert (data[first + 4] >> 1 == 32) == (codec == "hev1")
        config = data.index(b"hvcC") + 4
        assert data[config + 22] >= 3
        for contents in (data, wide_offsets(data)):
            movie.write_bytes(contents)
            result = decode(cli, movie, target, "mp4-hevc")
            assert result.returncode == 0, result
            assert target.read_bytes() == expected
        for broken in (replace(data, config, b"\x02"), replace(data, config+16, b"\xff"),
                       replace(data, config+22, bytes([255])), replace(data, config+23, bytes([34])),
                       replace(data, config+26, b"\xff\xff"), replace(data, first, be(0xffffffff)),
                       replace(data, data.index(b"hvcC"), b"free"), data[:-1]):
            bad.write_bytes(broken)
            result = decode(cli, bad, target, "mp4-hevc")
            assert result.returncode == 1 and b"ERR " in result.stderr, result
            assert target.read_bytes() == expected
    # Alter only the entry point, leaving the CABAC data completely intact.
    damaged = bytearray(stream.read_bytes())
    start = re.search(rb"\x00\x00\x01[\x26\x28]\x01", damaged).end() - 2
    bit = int(offsets[0][0]) + len(offsets[0][1]) - 1
    assert b"\0\0\3" not in damaged[start:start + bit // 8 + 1]
    damaged[start + bit // 8] ^= 128 >> (bit % 8)
    assert sum(a != b for a, b in zip(stream.read_bytes(), damaged)) == 1
    bad.write_bytes(damaged)
    altered = subprocess.run(["ffmpeg", "-f", "hevc", "-i", bad, "-c:v", "copy",
                              "-bsf:v", "trace_headers", "-f", "null", "-"],
                             text=True, check=True, capture_output=True).stderr
    changed = re.findall(r"(\d+)\s+entry_point_offset_minus1\[0\]\s+([01]+)", altered)
    assert int(changed[0][1], 2) == (int(offsets[0][1], 2) ^ 1)
    assert changed[1:] == offsets[1:]
    result = decode(cli, bad, target, "hevc-video")
    assert result.returncode == 1 and b"ERR " in result.stderr
    assert target.read_bytes() == expected


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
