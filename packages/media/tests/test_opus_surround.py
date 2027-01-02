"""Independent 48 kHz reference for mapped Ogg Opus streams."""
import ctypes as ct
from ctypes.util import find_library
import math
import os
from pathlib import Path
import random
import struct
import subprocess
import sys
import tempfile

from test_opus_framing import page
from test_opus_silk import packets


def encode(channels, duration, family=1):
    # Independent band-limited noise per channel, including the bass input.
    rng = random.Random(179)
    values = [0.0] * channels
    signal = bytearray()
    for _ in range(4800):
        for i, prev in enumerate(values):
            values[i] = (0.98 if i == 3 else 0.68) * prev + rng.uniform(-0.03, 0.03)
        signal.extend(struct.pack(f"<{channels}f", *values))
    layout = {2: "stereo", 3: "3.0", 4: "quad", 6: "5.1", 8: "7.1"}[channels]
    return subprocess.check_output([
        "ffmpeg", "-loglevel", "error", "-f", "f32le", "-ar", "48000",
        "-channel_layout", layout, "-i", "pipe:0", "-c:a", "libopus",
        "-application", "lowdelay", "-mapping_family", str(family), "-b:a", str(channels * 64000),
        "-frame_duration", str(duration), "-f", "ogg", "pipe:1"], input=signal)


def reference(data):
    head, _, *audio = packets(data)
    channels = head[9]
    streams, coupled, mapping = (head[19], head[20], head[21:]) if head[18] else (1, 1, bytes([0, 1]))
    lib = ct.CDLL(find_library("opus"))
    create = lib.opus_multistream_decoder_create
    create.argtypes = [ct.c_int] * 4 + [ct.c_char_p, ct.POINTER(ct.c_int)]
    create.restype = ct.c_void_p
    decode = lib.opus_multistream_decode_float
    decode.argtypes = [ct.c_void_p, ct.c_char_p, ct.c_int, ct.POINTER(ct.c_float), ct.c_int, ct.c_int]
    lib.opus_multistream_decoder_destroy.argtypes = [ct.c_void_p]
    err = ct.c_int()
    handle = create(48000, channels, streams, coupled, mapping, ct.byref(err))
    assert handle and err.value == 0
    samples = []
    try:
        for packet in audio:
            output = (ct.c_float * (5760 * channels))()
            count = decode(handle, packet, len(packet), output, 5760, 0)
            assert count > 0
            samples.extend(output[:count * channels])
    finally:
        lib.opus_multistream_decoder_destroy(handle)
    start = struct.unpack_from("<H", head, 10)[0]
    end = struct.unpack_from("<Q", data, data.rindex(b"OggS") + 6)[0]
    return samples[start * channels:end * channels]


def check(cli, root):
    out = root / "decoded.f32"
    path = root / "surround.ogg"

    def run(data):
        path.write_bytes(data)
        return subprocess.run([cli, "opus-decode", path.name, out.name], cwd=root, capture_output=True,
                              env={**os.environ, "SLIME_GRANT_FS_ROOT": str(root)})

    for channels, ms, family in ((2, 20, 0), (6, 20, 1), (3, 5, 1), (4, 40, 1), (8, 60, 1)):
        data = encode(channels, ms, family)
        expected = reference(data)
        assert len(expected) == 4800 * channels
        result = run(data)
        assert result.returncode == 0, result
        actual = struct.unpack(f"<{len(expected)}f", out.read_bytes())
        scores = []
        for i in range(channels):
            target = expected[i::channels]
            error = sum((a-b)**2 for a, b in zip(actual[i::channels], target, strict=True))
            scores.append(10 * math.log10(sum(v*v for v in target) / max(error, 1e-20)))
        print(channels, ms, "minimum channel SNR", min(scores))
        assert min(scores) >= 30, scores

    head, tags, packet, *_ = packets(encode(6, 20))
    assert head[18:21] == bytes([1, 4, 2]) and packet[0] & 3 == 0 and packet[1] >= 252

    def stream(header, payload):
        return page(header, 0, 2) + page(tags, 1, 0) + page(payload, 2, 4, 960)

    remapped = head[:18] + bytes([255, 4, 2, 0, 0, 255, 1, 2, 3])
    assert run(stream(remapped, packet)).returncode == 0
    prior = out.read_bytes()
    pcm = [v for v, in struct.iter_unpack("<f", prior)]
    assert pcm[0::6] == pcm[1::6] and all(x == 0 for x in pcm[2::6])
    # Padding belongs to the first elementary stream, before the next TOC.
    split = 3 + packet[1] + 4 * packet[2]
    padded = bytes([packet[0] | 3, 0x41, 2]) + packet[1:split] + bytes(2) + packet[split:]
    assert run(stream(remapped, padded)).returncode == 0 and out.read_bytes() == prior
    bad_heads = [head[:19] + bytes([0]) + head[20:], head[:20] + bytes([5]) + head[21:],
                 head[:-1] + bytes([6]), head[:-1]]
    for header in bad_heads:
        assert run(stream(header, packet)).returncode != 0 and out.read_bytes() == prior
    # Keep the Ogg checksum valid while corrupting a single elementary stream.
    for broken in (packet[:2], packet[:3], bytes([packet[0] ^ 8]) + packet[1:]):
        assert run(stream(head, broken)).returncode != 0 and out.read_bytes() == prior


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        check(Path(sys.argv[1]).resolve(), Path(tmp))
