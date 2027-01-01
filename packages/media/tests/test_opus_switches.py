"""Build continuous mode switches with the independent encoder and decoder."""
import ctypes as ct
from ctypes.util import find_library
import math
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

from test_opus_framing import page
from test_opus_silk import reference


def encode_transition():
    lib = ct.CDLL(find_library("opus"))
    lib.opus_encoder_create.argtypes = [ct.c_int, ct.c_int, ct.c_int, ct.POINTER(ct.c_int)]
    lib.opus_encoder_create.restype = ct.c_void_p
    lib.opus_encoder_destroy.argtypes = [ct.c_void_p]
    lib.opus_encoder_ctl.argtypes = [ct.c_void_p, ct.c_int]
    lib.opus_encode_float.argtypes = [ct.c_void_p, ct.POINTER(ct.c_float), ct.c_int,
                                      ct.POINTER(ct.c_ubyte), ct.c_int]
    err = ct.c_int()
    handle = lib.opus_encoder_create(48000, 1, 2048, ct.byref(err))
    assert err.value == 0 and handle
    audio = []
    try:
        # Each group of four 20 ms frames changes bitrate, bandwidth or signal type.
        settings = [(24000, 1105, 3001), (96000, 1105, 3002), (24000, 1105, 3001),
                    (18000, 1103, 3001), (24000, 1105, 3001), (16000, 1101, 3001),
                    (20000, 1102, 3001), (96000, 1105, 3002)]
        for i in range(4 * len(settings)):
            bps, bandwidth, signal = settings[i // 4]
            for key, value in [(4002, bps), (4008, bandwidth), (4024, signal)]:
                assert lib.opus_encoder_ctl(handle, key, value) == 0
            buf = (ct.c_ubyte * 1276)()
            samples = (ct.c_float * 960)(*(0.14 * math.sin((i * 960 + j) * 440 * math.tau / 48000)
                                          for j in range(960)))
            length = lib.opus_encode_float(handle, samples, 960, buf, len(buf))
            assert length > 0
            audio.append(bytes(buf[:length]))
    finally:
        lib.opus_encoder_destroy(handle)
    configs = {p[0] >> 3 for p in audio}
    assert min(configs) < 12 and max(configs) >= 16 and any(12 <= v < 16 for v in configs)
    head = b"OpusHead" + struct.pack("<BBHIhB", 1, 1, 312, 48000, 0, 0)
    data = bytearray(page(head, 0, 2) + page(b"OpusTags" + bytes(8), 1, 0))
    for i, packet in enumerate(audio):
        data.extend(page(packet, i + 2, 4 if i == len(audio) - 1 else 0, (i + 1) * 960))
    return bytes(data)


def check(cli, root):
    data = encode_transition()
    (root / "transition.ogg").write_bytes(data)
    expected = reference(data, 48000, 1, "mixed")
    result = subprocess.run([cli, "opus-decode", "transition.ogg", "out.f32"], cwd=root,
                            env={**os.environ, "SLIME_GRANT_FS_ROOT": str(root)}, capture_output=True)
    assert result.returncode == 0, result
    actual = struct.unpack(f"<{len(expected)}f", (root / "out.f32").read_bytes())
    assert all(-1 <= x <= 1 for x in actual)
    snr = 10 * math.log10(sum(y*y for y in expected) /
                          max(1e-20, sum((x-y)**2 for x, y in zip(actual, expected))))
    print("32 packets with SILK, CELT and Hybrid transitions", round(snr, 2), "dB")
    assert snr >= 30


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        check(Path(sys.argv[1]).resolve(), Path(folder))
