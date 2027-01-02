"""Compare gapless sample boundaries with FFmpeg after LAME and Lavc encodes."""
from pathlib import Path
import math
import random
import struct
import subprocess
import sys
import tempfile
from test_mp3_lsf import write_wav_s16
from test_h264 import ffmpeg, decode


def exercise(cli, root):
    for rate, channels, options in ((44100, 2, ["-V4"]), (16000, 1, ["-b", "64"]),
                                    (11025, 1, ["-b", "40"]), (44100, 2, ["-p", "-b", "192"]),
                                    (48000, 2, None)):
        rng = random.Random(rate)
        source, path, out = root / "noise.wav", root / "audio.mp3", root / "audio.f32"
        write_wav_s16(source, rate, channels,
                      [rng.randint(-8000, 8000) for _ in range(8429 * channels)])
        if options:
            subprocess.run(["lame", "--silent", *options, source, path], check=True)
        else:
            ffmpeg("-y", "-i", source, "-c:a", "libmp3lame", "-b:a", "160k", path)
        encoded = path.read_bytes()
        start = max(encoded.find(b"Xing"), encoded.find(b"Info"))
        assert start > 0 and encoded[start+4:start+8] == bytes([0, 0, 0, 15])
        expected = ffmpeg("-c:a", "mp3float", "-i", path, "-f", "f32le", "-")
        assert len(expected) == 8429 * 4 * channels
        control = decode(cli, path, out, "mp3-decode")
        assert control.returncode == 0, control
        raw = out.read_bytes()
        assert len(raw) > len(expected)
        print("whole-granule control", len(raw) // (4 * channels), flush=True)
        result = decode(cli, path, out, "mp3-gapless")
        assert result.returncode == 0, result
        got = out.read_bytes()
        assert len(got) == len(expected) and b"frames=8429" in result.stdout
        a = struct.unpack(f"<{8429 * channels}f", got)
        b = struct.unpack(f"<{8429 * channels}f", expected)
        error = math.sqrt(sum((x-y)**2 for x,y in zip(a,b,strict=True)) / sum(y*y for y in b))
        assert error < 0.001, (rate, channels, error)
        print(rate, channels, options, "nrmse", error)
        for offset, bad in [(8, bytes(4)), (4, b"\x40"), (141, bytes([255, 240, 1]))]:
            broken = bytearray(encoded)
            broken[start + offset:start + offset + len(bad)] = bad
            path.write_bytes(broken)
            r = decode(cli, path, out, "mp3-gapless")
            assert r.returncode == 1 and b"ERR " in r.stderr, r
            assert out.read_bytes() == got
    ffmpeg("-y", "-i", source, "-c:a", "libmp3lame", "-write_xing", "0", path)
    assert decode(cli, path, out, "mp3-decode").returncode == 0
    raw = out.read_bytes()
    assert decode(cli, path, out, "mp3-gapless").returncode == 0
    assert out.read_bytes() == raw


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
