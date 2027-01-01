"""Compare CELT and Hybrid PCM at 48 kHz without any signal alignment."""
import math
import os
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

from test_opus_silk import packets, reference


def encode(name, ms, mode):
    sources = {
        "tone": "sine=frequency=570:sample_rate=48000",
        "noise": "anoisesrc=color=pink:seed=15:sample_rate=48000",
        "stereo": "aevalsrc=0.12*sin(2*PI*470*t)|0.15*sin(2*PI*610*t):s=48000",
    }
    celt = mode == "celt"
    data = subprocess.check_output([
        "ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", sources[name], "-t", "0.15",
        "-c:a", "libopus", "-application", "lowdelay" if celt else "voip",
        "-b:a", "96000" if celt else "32000" if ms == 10 else "24000",
        "-frame_duration", str(ms), "-f", "ogg", "pipe:1"])
    configs = {p[0] >> 3 for p in list(packets(data))[2:]}
    assert configs and all(c >= 16 if celt else 12 <= c < 16 for c in configs), configs
    return data


def compare(cli, root, name, ms, mode):
    data = encode(name, ms, mode)
    channels = 2 if name == "stereo" else 1
    expected = reference(data, 48000, channels, mode)
    assert len(expected) == channels * 7200
    path = root / f"{mode}-{name}-{ms}.ogg"
    path.write_bytes(data)
    result = subprocess.run([cli, "opus-decode", path.name, "out.f32"], cwd=root,
                            env={**os.environ, "SLIME_GRANT_FS_ROOT": str(root)}, capture_output=True)
    assert result.returncode == 0, (path.name, result)
    actual = struct.unpack(f"<{len(expected)}f", (root / "out.f32").read_bytes())
    assert all(-1 <= v <= 1 for v in actual)
    error = sum((x-y)**2 for x, y in zip(actual, expected))
    energy = sum(y*y for y in expected)
    snr = 10 * math.log10(energy / max(1e-20, error))
    print(path.name, round(snr, 2), "dB")
    assert snr >= 30, (path.name, snr)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        for mode in ("celt", "hybrid"):
            for name in ("tone", "noise", "stereo"):
                for duration in ((2.5, 5, 10, 20) if mode == "celt" else (10, 20)):
                    compare(Path(sys.argv[1]).resolve(), Path(folder), name, duration, mode)
