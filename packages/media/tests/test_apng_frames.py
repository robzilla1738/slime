"""Animated PNG playback, disposal and table validation with real CRCs."""
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import zlib

from PIL import Image
from test_h264 import ffmpeg


def chunk(tag, body):
    return struct.pack(">I", len(body)) + tag + body + struct.pack(">I", zlib.crc32(tag + body))


def pack(frames, hidden=False, change=None):
    parts = [(b"IHDR", struct.pack(">IIBBBBB", 6, 4, 8, 6, 0, 0, 0)),
             (b"acTL", struct.pack(">II", len(frames), 7))]
    seq = 0
    if hidden:
        parts.append((b"IDAT", zlib.compress((b"\0" + b"\xff" * 24) * 4)))
    for i, (x, y, w, h, rgba, dispose, blend) in enumerate(frames):
        control = struct.pack(">IIIIIHHBB", seq, w, h, x, y, i + 1, 0 if i == 0 else 50, dispose, blend)
        parts.append((b"fcTL", control))
        seq += 1
        payload = zlib.compress((b"\0" + bytes(rgba) * w) * h)
        for part in [payload[:4], payload[4:]]:
            if i or hidden:
                parts.append((b"fdAT", struct.pack(">I", seq) + part))
                seq += 1
            else:
                parts.append((b"IDAT", part))
    parts.append((b"IEND", b""))
    if change:
        change(parts)
    return b"\x89PNG\r\n\x1a\n" + b"".join(chunk(*p) for p in parts)


def check(cli, root):
    source = root / "film.png"
    out = root / "pixels.rgba"
    pieces = [(0, 0, 6, 4, (10, 20, 30, 255), 0, 0),
              (1, 0, 3, 3, (242, 0, 4, 128), 2, 1),
              (3, 2, 3, 2, (100, 0, 33, 255), 1, 0),
              (3, 2, 2, 1, (11, 44, 160, 128), 0, 1)]

    def run(command, cap=4, budget=384):
        return subprocess.run([cli, command, source.name, out.name, str(cap), str(budget)],
                              env={**os.environ, "SLIME_GRANT_FS_ROOT": str(root)}, cwd=root,
                              capture_output=True)

    original = pack(pieces)
    source.write_bytes(original)
    assert run("png-decode").returncode == 0
    assert out.read_bytes() == bytes(pieces[0][4]) * 24
    print("default image exact", flush=True)
    for hidden in (False, True):
        source.write_bytes(pack(pieces, hidden))
        result = run("apng-decode")
        assert result.returncode == 0, result
        assert result.stdout.strip() == b"OK plays=7 1/100 2/50 3/50 4/50", result
        actual = out.read_bytes()
        assert len(actual) == 384
        expected = ffmpeg("-i", source, "-fps_mode", "passthrough", "-pix_fmt", "rgba",
                          "-f", "rawvideo", "-")
        assert len(expected) == len(actual)
        assert max(abs(x - y) for x, y in zip(expected, actual)) <= 1
        assert actual[192:204] == bytes(pieces[0][4]) * 3
        assert actual[348:356] == bytes(pieces[3][4]) * 2
        assert actual[356:360] == bytes(4)
    for cap, budget in [(3, 384), (4, 383)]:
        assert run("apng-decode", cap, budget).returncode == 1
        assert out.read_bytes() == actual
    for field, value in [(0, 99), (1, 0), (2, 9), (3, 1), (4, 2), (7, 3), (8, 2)]:
        def damage(parts):
            row = list(struct.unpack(">IIIIIHHBB", parts[2][1]))
            row[field] = value
            parts[2] = b"fcTL", struct.pack(">IIIIIHHBB", *row)
        source.write_bytes(pack(pieces, change=damage))
        result = run("apng-decode")
        assert result.returncode == 1 and b"ERR " in result.stderr
        assert out.read_bytes() == actual
    for damage in (lambda p: p.pop(1), lambda p: p.pop(6), lambda p: p.insert(2, p[1]),
                   lambda p: p.__setitem__(1, (b"acTL", struct.pack(">II", 3, 0))),
                   lambda p: p.__setitem__(6, (b"fdAT", bytes(2)))):
        source.write_bytes(pack(pieces, change=damage))
        assert run("apng-decode").returncode == 1
        assert out.read_bytes() == actual
    # Palette, transparency, frame cropping and compression from an unrelated encoder.
    images = []
    for i in range(4):
        im = Image.new("P", (6, 4))
        im.putpalette([0, 0, 0, 255, 128, 0] + [0] * 762)
        im.putpixel((i + 1, 2), 1)
        images.append(im)
    images[0].save(source, save_all=True, append_images=images[1:], duration=80, loop=0, transparency=0)
    result = run("apng-decode")
    assert result.returncode == 0, result
    with Image.open(source) as image:
        reference = bytearray()
        for i in range(image.n_frames):
            image.seek(i)
            reference += image.convert("RGBA").tobytes()
    assert out.read_bytes() == bytes(reference)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(sys.argv[1]).resolve(), Path(tmp))
