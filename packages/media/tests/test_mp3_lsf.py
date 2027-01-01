"""Frame-accurate PCM checks at all six low sampling frequencies."""
import math
from pathlib import Path
import random
import struct
import sys
import tempfile

from test_h264 import decode, ffmpeg
from test_w4g_d09 import write_wav_s16


def compare(cli, root, rate, channels, bitrate):
    source = root / f"noise{rate}.wav"
    coded = source.with_suffix(".mp3")
    result = source.with_suffix(".pcm")
    rng = random.Random(rate)
    # Deterministic broadband transients and a quiet interval between bursts.
    samples = [rng.randint(-11000, 11000) if (i // channels) % 2111 < 1400 else 0
               for i in range(8400 * channels)]
    write_wav_s16(source, rate, channels, samples)
    ffmpeg("-y", "-i", source, "-c:a", "libmp3lame", "-b:a", bitrate,
           "-write_xing", "0", "-id3v2_version", "0", coded)
    ref = ffmpeg("-c:a", "mp3float", "-i", coded, "-f", "f32le", "-")
    run = decode(cli, coded, result, "mp3-decode")
    assert run.returncode == 0, (rate, run.stderr)
    assert f"sr={rate}".encode() in run.stdout and f"ch={channels}".encode() in run.stdout
    actual = result.read_bytes()
    assert len(actual) == len(ref) and len(ref) >= 4 * len(samples)
    assert len(ref) % (4 * channels * 576) == 0
    values = list(struct.iter_unpack("<f", actual))
    target = list(struct.iter_unpack("<f", ref))
    error = sum((a[0] - b[0])**2 for a, b in zip(values, target))
    nrmse = math.sqrt(error / sum(b[0]**2 for b in target))
    assert nrmse < 0.001, (rate, channels, nrmse)
    print(rate, channels, len(ref) // (4 * channels), f"nrmse {nrmse:.8g}")
    if rate == 44100:
        return
    data = bytearray(coded.read_bytes())
    # The first backpointer cannot precede the start of the stream.
    assert data[0] == 255 and data[4] == 0
    data[4] = 255
    coded.write_bytes(data)
    assert decode(cli, coded, result, "mp3-decode").returncode == 1
    assert result.read_bytes() == actual


def exercise(cli, root):
    for rate, channels, kbps in [(44100, 1, 128), (22050, 1, 64), (24000, 2, 80),
                                 (16000, 2, 48), (11025, 2, 40), (12000, 1, 32), (8000, 2, 24)]:
        compare(cli, root, rate, channels, str(kbps) + "k")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
