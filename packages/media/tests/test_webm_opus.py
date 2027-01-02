"""Real WebM soundtracks and laced packets against libopus multistream."""
from pathlib import Path
import math
import struct
import subprocess
import sys
import tempfile

from test_h264 import decode
from test_opus_surround import encode, packets, page, reference


def remux(data, video):
    options = (["-f", "lavfi", "-i", "testsrc2=size=80x64:rate=10:duration=0.1",
                "-map", "1:v", "-map", "0:a", "-c:v", "libvpx", "-threads", "1"] if video else [])
    return subprocess.check_output(["ffmpeg", "-loglevel", "error", "-f", "ogg", "-i", "pipe:0",
                                    *options, "-c:a", "copy", "-f", "webm", "pipe:1"], input=data)


def vint(size):
    for width in range(1, 9):
        top = 1 << (width * 7)
        if 0 <= size < top - 1:
            return (top | size).to_bytes(width, "big")
    raise ValueError(size)


def elem(tag, body):
    return bytes.fromhex(tag) + vint(len(body)) + body


def block(head, lace, body, discard=17500000):
    frame = b"\x81\0\0" + bytes([lace]) + body
    group = elem("a1", frame) + elem("75a2", struct.pack(">i", discard))
    return head + elem("1f43b675", elem("e7", b"\0") + elem("a0", group))


def xiph(size):
    return b"\xff" * (size // 255) + bytes([size % 255])


def check(cli, root):
    path = root / "track.webm"
    out = root / "decoded.f32"

    def compare(data, expected, mode="webm-opus"):
        path.write_bytes(data)
        r = decode(cli, path, out, mode)
        assert r.returncode == 0, r
        pcm = struct.unpack(f"<{len(expected)}f", out.read_bytes())
        error = sum((a - b)**2 for a, b in zip(pcm, expected, strict=True))
        snr = 10 * math.log10(sum(v*v for v in expected) / max(1e-18, error))
        assert snr > 30, snr
        print(mode, len(expected), "samples", round(snr, 2), "dB")

    data = encode(2, 20, 0)
    expected = reference(data)
    assert len(expected) == 9600
    compare(data, expected, "opus-decode")
    plain = remux(data, False)
    compare(plain, expected)
    compare(remux(data, True), expected)
    surround = encode(6, 20, 1)
    compare(remux(surround, True), reference(surround))
    head, tags, *audio = packets(data)
    assert len(audio) == 6
    prefix = plain[:plain.index(bytes.fromhex("1f43b675"))]
    sizes = list(map(len, audio))
    count = bytes([len(audio) - 1])
    payload = b"".join(audio)
    x = count + b"".join(map(xiph, sizes[:-1])) + payload
    compare(block(prefix, 2, x), expected)
    signed = b"".join((0x4000 + 8191 + b - a).to_bytes(2, "big")
                      for a, b in zip(sizes, sizes[1:-1]))
    ebml = count + vint(sizes[0]) + signed + payload
    compare(block(prefix, 6, ebml), expected)
    fixed = page(head, 0, 2) + page(tags, 1, 0)
    for i in range(6):
        fixed += page(audio[0], 2 + i, 4 if i == 5 else 0, 4920 if i == 5 else (i + 1) * 960)
    # Repetition intentionally drives some libopus float samples outside
    # [-1,1]. Retain the raw SNR check, then check the driver's PCM contract.
    unbounded = reference(fixed)
    compare(block(prefix, 4, count + audio[0] * 6), unbounded)
    before = out.read_bytes()
    actual = struct.unpack(f"<{len(unbounded)}f", before)
    assert max(abs(a - max(-1, min(b, 1))) for a, b in zip(actual, unbounded, strict=True)) < 0.0001
    compare(fixed, unbounded, "opus-decode")
    assert out.read_bytes() == before
    bad_delay = plain.replace(bytes.fromhex("56aa832625a0"), bytes.fromhex("56aa83000001"))
    assert bad_delay != plain
    for bad in (bad_delay, plain[:-1], plain.replace(b"OpusHead", b"OpusXead"), plain.replace(b"A_OPUS", b"A_FLAC"),
                block(prefix, 4, count + b"1234567"), block(prefix, 6, count + b"\x81\x80"),
                block(prefix, 6, count + b"\x81\x81" + bytes(32)), block(prefix, 2, b"\x01\xff"),
                block(prefix, 2, x, 150000000), block(prefix, 2, x, -20000000)):
        path.write_bytes(bad)
        r = decode(cli, path, out, "webm-opus")
        assert r.returncode == 1 and b"ERR " in r.stderr, r
        assert out.read_bytes() == before


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(sys.argv[1]).resolve(), Path(tmp))
