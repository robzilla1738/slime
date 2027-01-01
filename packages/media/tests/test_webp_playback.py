"""WebP timing, bounded frame retention and nested RIFF accounting."""
import io
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

from PIL import Image


def chunk(tag, payload):
    return tag + struct.pack("<I", len(payload)) + payload + bytes(len(payload) % 2)


def container(*parts):
    return chunk(b"RIFF", b"WEBP" + b"".join(parts))


def u24(n):
    return n.to_bytes(3, "little")


def run(cli, root):
    source = root / "clip.webp"
    target = root / "result.rgba"
    width, height = 24, 12
    frame_bytes = width * height * 4
    header = chunk(b"VP8X", b"\x02\0\0\0" + u24(width - 1) + u24(height - 1))
    animation = chunk(b"ANIM", struct.pack("<IH", 0xFF102030, 769))
    parts = []
    expected = bytearray()
    for tick in [0, 258, 70119]:
        image = Image.new("RGB", (width, height), (tick % 251, 130, 88))
        stream = io.BytesIO()
        image.save(stream, "WEBP", lossless=True)
        image_data = stream.getvalue()[12:]
        assert image_data[:4] == b"VP8L"
        prefix = bytes(6) + u24(width - 1) + u24(height - 1) + u24(tick) + b"\x02"
        parts.append(chunk(b"ANMF", prefix + chunk(b"note", b"x") + image_data))
        expected += image.convert("RGBA").tobytes()
    complete = container(header, animation, *parts)
    source.write_bytes(complete)

    def invoke(command="webp-anim", budget=len(expected), frames=3, chunks=11):
        return subprocess.run([cli, command, source.name, target.name,
                               str(frames), str(budget), str(chunks)],
                              env={**os.environ, "SLIME_GRANT_FS_ROOT": str(root)},
                              cwd=root, capture_output=True)

    result = invoke()
    assert result.returncode == 0 and target.read_bytes() == expected, result
    assert result.stdout.strip() == b"OK frames=3 24x12@0 24x12@258 24x12@70119"
    print("full animation exact", flush=True)
    for limit in (dict(budget=len(expected) - 1), dict(chunks=10), dict(frames=2)):
        result = invoke(**limit)
        assert result.returncode == 1 and b"LimitExceeded" in result.stderr, result
        assert target.read_bytes() == expected
    result = invoke("webp-playback")
    assert result.stdout.strip() == b"OK loops=769 argb=4279246896", result
    assert invoke("webp-decode", frame_bytes).returncode == 0
    assert target.read_bytes() == expected[:frame_bytes]
    assert invoke("webp-decode", frame_bytes - 1).returncode == 1
    for damaged in [
        container(header, *parts),
        container(header, parts[0], animation, parts[1]),
        container(header, animation, animation, *parts),
        container(header, animation, image_data, *parts),
        container(header, animation, *parts, chunk(b"ANMF", prefix + image_data * 2)),
        container(header, animation, chunk(b"ANMF", prefix + image_data + chunk(b"note", b"x")[:-1])),
        container(header, animation, chunk(b"ANMF", prefix + image_data + chunk(b"ALPH", b"x"))),
    ]:
        source.write_bytes(damaged)
        result = invoke(budget=frame_bytes * 8, frames=8, chunks=32)
        assert result.returncode == 1 and b"ERR " in result.stderr, result
        assert target.read_bytes() == expected[:frame_bytes]


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        run(Path(sys.argv[1]).resolve(), Path(tmp))
