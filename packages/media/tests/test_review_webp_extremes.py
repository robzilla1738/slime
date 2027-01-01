"""Build the mux by hand to keep maximum timing fields and a partial second frame."""
from io import BytesIO
import os
from pathlib import Path
from struct import pack
import subprocess
import sys
import tempfile

from PIL import Image


def u24(n):
    return n.to_bytes(3, "little")


def chunk(tag, data):
    return tag + pack("<I", len(data)) + data + bytes(len(data) & 1)


def frame(x, width, rgb, duration):
    out = BytesIO()
    Image.new("RGB", (width, 2), rgb).save(out, format="WEBP", lossless=True)
    image = out.getvalue()[12:]
    assert image[:4] == b"VP8L"
    bounds = u24(x // 2) + u24(0) + u24(width - 1) + u24(1)
    return chunk(b"ANMF", bounds + u24(duration) + bytes([2]) + image)


def movie(x):
    header = chunk(b"VP8X", bytes([2, 0, 0, 0]) + u24(3) + u24(1))
    limits = chunk(b"ANIM", pack("<IH", 0xFFEEDDCC, 65535))
    first = frame(0, 4, (1, 122, 251), 0)
    last = frame(x, 2, (15, 33, 47), 0xFFFFFF)
    return chunk(b"RIFF", b"WEBP" + header + limits + first + last)


def run(cli, root):
    def decode(*args):
        return subprocess.run([cli, *args], cwd=root, capture_output=True, text=True, timeout=10,
                              env=dict(os.environ, SLIME_GRANT_FS_ROOT=str(root)))

    src, dst = root / "in.webp", root / "out.rgba"
    src.write_bytes(movie(2))
    meta = decode("webp-playback", src.name)
    assert meta.stdout.strip() == f"OK loops=65535 argb={0xFFEEDDCC}", meta
    args = ("webp-anim", src.name, dst.name)
    good = decode(*args, "2", "64", "6")
    assert good.stdout.strip() == "OK frames=2 4x2@0 4x2@16777215", good
    a = bytes([1, 122, 251, 255])
    b = bytes([15, 33, 47, 255])
    expected = a * 8 + (a * 2 + b * 2) * 2
    assert dst.read_bytes() == expected
    for start, count, size, chunks in [(2, 2, 63, 6), (2, 1, 64, 6), (2, 2, 64, 5), (4, 2, 64, 6)]:
        src.write_bytes(movie(start))
        dst.write_bytes(b"untouched")
        error = decode(*args, str(count), str(size), str(chunks))
        assert error.returncode == 1, error
        assert dst.read_bytes() == b"untouched"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as temp:
        run(Path(sys.argv[1]).resolve(), Path(temp))
