"""SILK waveform comparison using synthetic signals and native-rate libopus."""
import ctypes as ct
from ctypes.util import find_library
import math
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile


def packets(data):
    page = 0
    pending = b""
    while page < len(data):
        count = data[page + 26]
        sizes = data[page + 27:page + 27 + count]
        page += 27 + count
        for n in sizes:
            pending += data[page:page + n]
            page += n
            if n != 255:
                yield pending
                pending = b""
    assert not pending


def reference(data, rate, channels=1, mode="silk"):
    # Test oracle only. The package and CLI have no native codec dependencies.
    lib = ct.CDLL(find_library("opus"))
    lib.opus_decoder_create.argtypes = [ct.c_int, ct.c_int, ct.POINTER(ct.c_int)]
    lib.opus_decoder_create.restype = ct.c_void_p
    lib.opus_decoder_destroy.argtypes = [ct.c_void_p]
    lib.opus_decode_float.argtypes = [ct.c_void_p, ct.c_char_p, ct.c_int,
                                      ct.POINTER(ct.c_float), ct.c_int, ct.c_int]
    err = ct.c_int()
    handle = lib.opus_decoder_create(rate, channels, ct.byref(err))
    assert err.value == 0 and handle
    head, tags, *audio = packets(data)
    assert tags.startswith(b"OpusTags")
    skip = int.from_bytes(head[10:12], "little")
    end = struct.unpack_from("<Q", data, data.rindex(b"OggS") + 6)[0]
    pcm = []
    try:
        for packet in audio:
            config = packet[0] >> 3
            assert {"silk": config < 12, "hybrid": 12 <= config < 16, "celt": config >= 16, "mixed": 0 <= config <= 31}[mode]
            output = (ct.c_float * (5760 * channels))()
            n = lib.opus_decode_float(handle, packet, len(packet), output, 5760, 0)
            assert n > 0
            pcm.extend(output[:n * channels])
    finally:
        lib.opus_decoder_destroy(handle)
    return pcm[skip * rate // 48000 * channels:end * rate // 48000 * channels]


def check(cli, root, name, source, rate, ms, channels=1, fec=False):
    path = root / f"{name}-{rate}-{ms}.ogg"
    target = path.with_suffix(".f32")
    subprocess.run(["ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", source + str(rate),
                    "-t", "0.30", "-c:a", "libopus", "-application", "voip",
                    "-b:a", f"{channels * (14 if fec else 12)}k", "-frame_duration", str(ms), "-vbr", "on",
                    *(["-fec", "1", "-packet_loss", "8"] if fec else []), str(path)], check=True)
    if fec:
        audio = list(packets(path.read_bytes()))[2:]
        assert all((p[0] & 3) == 0 for p in audio)
        assert any(p[1] & (1 << (7 - max(1, ms // 20))) for p in audio)
    expected = reference(path.read_bytes(), rate, channels)
    assert len(expected) == 3 * rate // 10 * channels
    env = {**os.environ, "SLIME_GRANT_FS_ROOT": str(root)}
    for command in ("opus-probe", "opus-decode"):
        result = subprocess.run([cli, command, path.name, target.name],
                                cwd=root, env=env, capture_output=True)
        assert result.returncode == 0, (path.name, command, result)
    actual = struct.unpack(f"<{len(expected)}f", target.read_bytes())
    assert all(math.isfinite(x) and -1 <= x <= 1 for x in actual)
    error = sum((x-y)**2 for x, y in zip(actual, expected))
    energy = sum(y*y for y in expected)
    snr = 10 * math.log10(energy / max(1e-20, error))
    print(path.name, "SNR", round(snr, 2), "dB")
    assert snr >= 30, (path.name, snr)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        for hz in (8000, 12000, 16000):
            for duration in (10, 20, 40, 60):
                check(Path(sys.argv[1]).resolve(), Path(folder), "noise",
                      "anoisesrc=color=pink:seed=12:sample_rate=", hz, duration)
                check(Path(sys.argv[1]).resolve(), Path(folder), "tone",
                      "sine=frequency=571:sample_rate=", hz, duration)
            check(Path(sys.argv[1]).resolve(), Path(folder), "stereo",
                  "aevalsrc=0.13*sin(2*PI*510*t)|0.11*sin(2*PI*700*t):s=", hz, 20, 2)
            for duration in (20, 40, 60):
                check(Path(sys.argv[1]).resolve(), Path(folder), "stereo-fec",
                      "aevalsrc=0.13*sin(2*PI*510*t)|0.11*sin(2*PI*700*t):s=", hz, duration, 2, True)
