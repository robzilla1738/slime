"""Hand-built two-bit animation, including split subframes and nonzero x offsets."""
import os
from pathlib import Path
from struct import pack
import subprocess
import sys
import tempfile
import zlib


def chunk(tag, data):
    return pack(">I", len(data)) + tag + data + pack(">I", zlib.crc32(tag + data))


def animation(bad_sequence=False, bad_palette=False):
    prefix = b"\x89PNG\r\n\x1a\n"
    prefix += chunk(b"IHDR", pack(">IIBBBBB", 4, 1, 2, 3, 0, 0, 0))
    prefix += chunk(b"acTL", pack(">II", 4, 7))
    prefix += chunk(b"PLTE", bytes.fromhex("ff0000 00ff00 0000ff 000000"))
    prefix += chunk(b"tRNS", bytes([255, 255, 255, 0]))
    parts = [prefix]
    seq = 0
    for width, offset, dispose, blend, packed in [
        (4, 0, 0, 0, 0b00010001),
        (2, 1, 2, 0, 0b10110000),
        (2, 0, 1, 1, 0b11100000),
        (1, 3, 0, 0, 0),
    ]:
        control = pack(">IIIIIHHBB", seq, width, 1, offset, 0, seq + 1, 0, dispose, blend)
        parts.append(chunk(b"fcTL", control))
        seq += 1
        payload = zlib.compress(bytes([0, packed]))
        if seq == 1:
            parts.append(chunk(b"IDAT", payload))
            continue
        if bad_palette and seq == 2:
            parts.append(chunk(b"PLTE", bytes.fromhex("0000ff")))
        for piece in (payload[:1], payload[1:]):
            serial = 77 if bad_sequence and seq == 6 else seq
            parts.append(chunk(b"fdAT", pack(">I", serial) + piece))
            seq += 1
    return b"".join(parts) + chunk(b"IEND", b"")


def check(cli, root, source, cap, ok):
    (root / "movie.png").write_bytes(source)
    result = root / "pixels.rgba"
    result.write_bytes(b"untouched")
    run = subprocess.run([cli, "apng-decode", "movie.png", result.name, "4", str(cap)],
                         cwd=root, capture_output=True, text=True, timeout=8,
                         env=dict(os.environ, SLIME_GRANT_FS_ROOT=str(root)))
    if not ok:
        assert run.returncode == 1, run
        assert result.read_bytes() == b"untouched"
        return
    assert run.returncode == 0, run
    assert run.stdout.strip() == "OK plays=7 1/100 2/100 5/100 8/100", run
    palette = ("ff0000ff", "00ff00ff", "0000ffff", "00000000")
    expected = bytes.fromhex("".join(palette[int(x)] for x in "0101" "0231" "0201" "3300"))
    assert result.read_bytes() == expected, result.read_bytes().hex()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        args = Path(sys.argv[1]).resolve(), Path(folder)
        check(*args, animation(), 64, True)
        check(*args, animation(), 63, False)
        check(*args, animation(bad_sequence=True), 64, False)
        check(*args, animation(bad_palette=True), 64, False)
