"""Compare indexed MP4 pictures with FFmpeg's H.264 decoder and libdav1d."""
from pathlib import Path
import struct
import sys
import tempfile

from test_h264 import decode, ffmpeg
from test_av1_video import encode


def be(n):
    return struct.pack(">I", n)


def word(data, i):
    return struct.unpack_from(">I", data, i)[0]


def replace(data, pos, value):
    return data[:pos] + value + data[pos + len(value):]


def wide_offsets(data):
    # A single video track with trailing moov. Grow stco and each enclosing box.
    pos = data.index(b"stco")
    count = word(data, pos + 8)
    assert 0 < count and data.index(b"moov") > data.index(b"mdat")
    for tag in (b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"):
        i = data.index(tag) - 4
        data = replace(data, i, be(word(data, i) + 4 * count))
    payload = pos + 12
    entries = b"".join(bytes(4) + data[i:i + 4] for i in range(payload, payload + count * 4, 4))
    return data[:pos] + b"co64" + data[pos + 4:payload] + entries + data[payload + count * 4:]


def shorten_prefix(data, width):
    # One chunk of samples before moov. Strip optional SEI so the small
    # solid-color control fits in a single length byte.
    mdat = data.index(b"mdat")
    sizes = data.index(b"stsz")
    config = data.index(b"avcC")
    assert data.index(b"moov") > mdat and word(data, sizes + 8) == 0
    assert word(data, data.index(b"stco") + 8) == 1
    assert word(data, data.index(b"stco") + 12) == mdat + 4
    start = mdat + 4
    payload = bytearray()
    for i in range(word(data, sizes + 12)):
        offset = sizes + 16 + i * 4
        end = start + word(data, offset)
        previous = len(payload)
        while start < end:
            length = word(data, start)
            start += 4
            if data[start] & 31 != 6:
                payload.extend(length.to_bytes(width, "big"))
                payload.extend(data[start:start + length])
            start += length
        assert start == end and len(payload) > previous
        data = replace(data, offset, be(len(payload) - previous))
    assert start == mdat - 4 + word(data, mdat - 4)
    data = replace(data, config + 8, bytes([251 + width]))
    return data[:mdat - 4] + be(len(payload) + 8) + b"mdat" + payload + data[start:]


def compare(cli, source, command, expected):
    output = source.with_suffix(".yuv")
    result = decode(cli, source, output, command)
    assert result.returncode == 0, (source.name, result)
    assert output.read_bytes() == expected


def exercise(cli, root):
    movie = root / "indexed.mp4"
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=126x82:rate=8", "-f", "lavfi", "-i",
           "anullsrc=r=48000:cl=mono", "-t", "1.5", "-map", "1:a", "-map", "0:v",
           "-c:a", "aac", "-c:v", "libx264", "-profile:v", "baseline", "-threads", "1",
           "-qp", "23", "-x264-params", "slices=3:ref=1:keyint=5:scenecut=0",
           "-movflags", "+faststart", movie)
    data = movie.read_bytes()
    assert data.index(b"soun") < data.index(b"vide") and data.index(b"moov") < data.index(b"mdat")
    assert word(data, data.rindex(b"stco") + 8) > 1
    expected = ffmpeg("-c:v", "h264", "-i", movie, "-map", "0:v", "-fps_mode",
                      "passthrough", "-pix_fmt", "yuv420p", "-f", "rawvideo", "-")
    assert len(expected) == 12 * 126 * 82 * 3 // 2
    raw = root / "control.h264"
    ffmpeg("-i", movie, "-map", "0:v", "-c:v", "copy", "-bsf:v", "h264_mp4toannexb", raw)
    compare(cli, raw, "h264-video", expected)
    compare(cli, movie, "mp4-h264", expected)
    single = root / "video.mp4"
    ffmpeg("-i", movie, "-map", "0:v", "-c:v", "copy", single)
    compact = single.read_bytes()
    assert word(compact, compact.index(b"stsc") + 16) == 12
    compare(cli, single, "mp4-h264", expected)
    wide = root / "wide.mp4"
    wide.write_bytes(wide_offsets(compact))
    compare(cli, wide, "mp4-h264", expected)
    narrow = root / "narrow.mp4"
    narrow.write_bytes(shorten_prefix(compact, 2))
    compare(cli, narrow, "mp4-h264", expected)
    tiny = root / "tiny.mp4"
    ffmpeg("-f", "lavfi", "-i", "color=blue:size=16x16", "-frames:v", "4", "-c:v",
           "libx264", "-profile:v", "baseline", "-x264-params", "ref=1", tiny)
    tiny_reference = ffmpeg("-i", tiny, "-f", "rawvideo", "-")
    assert len(tiny_reference) == 4 * 16 * 16 * 3 // 2
    narrow.write_bytes(shorten_prefix(tiny.read_bytes(), 1))
    compare(cli, narrow, "mp4-h264", tiny_reference)
    bad = root / "invalid.mp4"
    target = bad.with_suffix(".yuv")
    target.write_bytes(b"prior output")
    first = word(data, data.rindex(b"stco") + 12)
    for broken in (data[:-1], replace(data, first, be(0)), replace(data, first, be(0xffffffff)),
                   replace(data, data.rindex(b"stsc") + 12, be(2)),
                   replace(data, data.rindex(b"stsc") + 16, be(0)),
                   replace(data, data.rindex(b"stsc") + 20, be(2)),
                   replace(data, data.rindex(b"stco") + 12, be(data.index(b"moov"))),
                   replace(data, data.rindex(b"stco") + 16, be(first)),
                   replace(data, data.rindex(b"stsz") + 12, be(11)),
                   replace(data, data.index(b"avcC") + 8, bytes([254])),
                   replace(data, data.index(b"avcC") + 10, bytes([255, 255])),
                   replace(data, data.index(b"avcC") + 5, bytes([100])),
                   replace(data, data.index(b"avcC"), b"free"),
                   replace(data, data.index(b"mdat"), b"free"),
                   replace(wide.read_bytes(), wide.read_bytes().index(b"co64") + 12, be(1))):
        bad.write_bytes(broken)
        result = decode(cli, bad, target, "mp4-h264")
        assert result.returncode == 1 and b"ERR " in result.stderr, result
        assert target.read_bytes() == b"prior output"
    av1 = root / "av1.obu"
    encode(av1, "128x96", 3)
    other = root / "av1.mp4"
    ffmpeg("-i", av1, "-c:v", "copy", other)
    planes = ffmpeg("-c:v", "libdav1d", "-i", other, "-fps_mode", "passthrough", "-f", "rawvideo", "-")
    assert len(planes) == 3 * 128 * 96 * 3 // 2
    compare(cli, other, "mp4-av1", planes)
    assert decode(cli, other, target, "mp4-h264").returncode == 1
    assert decode(cli, movie, target, "mp4-av1").returncode == 1


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
