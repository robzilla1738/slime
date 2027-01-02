"""Independent Ogg construction to exercise packed SILK and rejection paths."""
import math
import os
from pathlib import Path
import random
import struct
import subprocess
import sys
import tempfile

from test_opus_silk import packets, reference


def page(payload, n, flags, granule=0):
    segs = [255] * (len(payload) // 255) + [len(payload) % 255]
    data = bytearray(b"OggS\0" + bytes([flags]) + struct.pack("<QIIIB", granule, 27, n, 0, len(segs))
                     + bytes(segs) + payload)
    crc = 0
    for b in data:
        crc ^= b << 24
        for _ in range(8):
            crc = ((crc << 1) ^ (0x04c11db7 if crc >> 31 else 0)) & 0xffffffff
    struct.pack_into("<I", data, 22, crc)
    return bytes(data)


def check(cli, root):
    data = subprocess.check_output(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i",
                                    "anoisesrc=color=pink:seed=12:sample_rate=8000",
                                    "-t", "0.3", "-c:a", "libopus", "-application", "voip",
                                    "-b:a", "12k", "-frame_duration", "20", "-f", "ogg", "pipe:1"])
    head, tags, *audio = packets(data)
    assert all(a[0] == 8 and len(a) < 252 for a in audio)
    a, b, c = (x[1:] for x in audio[:3])
    path = root / "test.ogg"
    out = root / "test.f32"

    def stream(packet, n=2, flags=4, granule=1920, gain=0):
        header = head[:16] + struct.pack("<h", gain) + head[18:]
        return page(header, 0, 2) + page(tags, 1, 0) + page(packet, n, flags, granule)

    def run(blob):
        path.write_bytes(blob)
        return subprocess.run([cli, "opus-decode", path.name, out.name], cwd=root,
                              env={**os.environ, "SLIME_GRANT_FS_ROOT": str(root)}, capture_output=True)

    for packet, count, gain in [
        (b"\x09" + a + a, 2, -768),
        (b"\x0a" + bytes([len(a)]) + a + b, 2, 0),
        (b"\x0b\x43\xff\x06" + a * 3 + bytes(260), 3, 0),
        (b"\x0b\x83" + bytes([len(a), len(b)]) + a + b + c, 3, 0),
    ]:
        blob = stream(packet, granule=960 * count, gain=gain)
        expected = [x * 10**(gain / 5120) for x in reference(blob, 8000)]
        result = run(blob)
        assert result.returncode == 0, result
        actual = struct.unpack(f"<{len(expected)}f", out.read_bytes())
        error = sum((x-y)**2 for x, y in zip(expected, actual))
        assert 10 * math.log10(sum(x*x for x in expected) / max(1e-20, error)) >= 30

    valid = b"\x09" + a + a
    damaged = stream(valid)
    invalid = [damaged[:-1], damaged[:-1] + bytes([damaged[-1] ^ 1]),
               stream(b"\x09" + a + a + b"1"), stream(b"\x0a\xf0" + a),
               stream(b"\x0b\x07" + a * 7), stream(b"\x0b\x41\xff"),
               stream(b"\x0b\x82\xfc"), stream(b"\x08" + bytes(1276)),
               stream(b"\x78" + a), stream(b"\xf8" + a),
               stream(valid, granule=1921), stream(valid, granule=1),
               stream(valid, n=3), stream(valid, flags=5), stream(valid, flags=0)]
    for index, blob in enumerate(invalid):
        result = run(blob)
        assert result.returncode == 1 and b"ERR" in result.stderr, (index, result)
    # Exercise malformed entropy payloads inside correctly framed, checksummed
    # streams. SILK pads the final range with zeros and defines a waveform
    # for any symbol sequence. Check bounds and duration, not fidelity.
    rng = random.Random(1121)
    skip = int.from_bytes(head[10:12], "little")
    for band, hz in enumerate((8000, 12000, 16000)):
        blob = bytearray(page(head, 0, 2) + page(tags, 1, 0))
        ticks = 0
        for n in range(768):
            duration = rng.randrange(4)
            length = rng.randint(2, 128)
            toc = band * 32 + 8 * duration + rng.randrange(2) * 4
            ticks += (480, 960, 1920, 2880)[duration]
            blob.extend(page(bytes([toc]) + rng.randbytes(length), n + 2, 4 if n == 767 else 0, ticks))
        result = run(blob)
        assert result.returncode == 0, result
        count = (ticks - skip) * hz // 48000
        assert all(-1 <= v <= 1 for v in struct.unpack(f"<{count}f", out.read_bytes()))
    print("4 packed streams,", len(invalid), "rejections and 2304 seeded entropy packets passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        check(Path(sys.argv[1]).resolve(), Path(folder))
