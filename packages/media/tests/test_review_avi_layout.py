"""Hand-assembled AVI stream with nonzero padding, ignored X bytes and exact caps."""
import io
import os
from pathlib import Path
from struct import pack
import subprocess
import sys
import tempfile

from PIL import Image


def chunk(kind, body):
    return kind + pack("<I", len(body)) + body + b"\xe7" * (len(body) % 2)


def movie(width, height, bits, codec, frames):
    size = len(frames[0])
    count = len(frames)
    main = pack("<14I", 40000, 0, 0, 0, count, 0, 1, size, width, abs(height), 0, 0, 0, 0)
    stream = pack("<4s4sIHH8I4h", b"vids", codec, 0, 0, 0, 0, 1, 25, 0, count, size,
                  0xffffffff, 0, 0, 0, width, abs(height))
    dib = pack("<IiiHH4sI4i", 40, width, height, 1, bits, codec, size, 0, 0, 0, 0)
    track = chunk(b"LIST", b"strl" + chunk(b"strh", stream) + chunk(b"strf", dib))
    headers = chunk(b"LIST", b"hdrl" + chunk(b"avih", main) + track)
    tag = b"00dc" if codec == b"MJPG" else b"00db"
    filler = chunk(b"JUNK", tag + b"\xff" * 5)
    data = filler.join(chunk(tag, frame) for frame in frames)
    return chunk(b"RIFF", b"AVI " + headers + chunk(b"LIST", b"movi" + data))


def check(cli, root, avi, expected, count, cap):
    src, dst = root / "test.avi", root / "out.rgba"
    src.write_bytes(avi)
    dst.write_bytes(b"untouched")
    cmd = [cli, "avi-video", src.name, dst.name, str(count), str(cap)]
    proc = subprocess.run(cmd, cwd=root, env=dict(os.environ, SLIME_GRANT_FS_ROOT=str(root)),
                          timeout=8, capture_output=True)
    if expected is None:
        assert proc.returncode == 1, proc
        assert dst.read_bytes() == b"untouched"
    else:
        assert proc.returncode == 0, proc
        assert dst.read_bytes() == expected, dst.read_bytes()[:32]


def run(cli, root):
    for bits, height in [(24, 2), (32, -2)]:
        rows = [[(255, 0, 1), (0, 254, 2), (1, 2, 253)],
                [(13, 122, 24), (5, 7, 19), (0, 0, 0)]]
        expected = b"".join(bytes((*pixel, 255)) for row in rows for pixel in row)
        raw = b""
        for row in rows if height < 0 else rows[::-1]:
            raw += b"".join(bytes(pixel[::-1]) + (b"\x17" if bits == 32 else b"") for pixel in row)
            raw += b"\xfa" * (-len(raw) % 4)
        avi = movie(3, height, bits, bytes(4), [raw, raw])
        check(cli, root, avi, expected * 2, 2, 48)
        check(cli, root, avi, None, 2, 47)
        check(cli, root, movie(3, height, bits, bytes(4), [raw, raw[:-1]]), None, 2, 48)

    frames = []
    for color in ("white", "black"):
        image = Image.new("RGB", (9, 7), color)
        buf = io.BytesIO()
        image.save(buf, "JPEG", quality=100, subsampling=0)
        frames.append(buf.getvalue())
    avi = movie(9, 7, 24, b"MJPG", frames)
    pixels = b"\xff" * 252 + b"\x00\x00\x00\xff" * 63
    check(cli, root, avi, pixels, 2, 504)
    check(cli, root, avi, None, 1, 504)
    check(cli, root, movie(8, 7, 24, b"MJPG", frames), None, 2, 504)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(Path(sys.argv[1]).resolve(), Path(tmp))
