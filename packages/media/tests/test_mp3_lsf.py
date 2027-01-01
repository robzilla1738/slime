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


def intensity(cli, root):
    # MPEG-2 22.05 kHz, no CRC, 64 kbit/s, intensity only. Channel 0
    # has one nonzero pair (Huffman table 1). Channel 1 has seven 2-bit
    # scalefactors in partition 1 and no transmitted spectral values.
    def granule(bits, pairs, scf):
        return f"{bits:012b}{pairs:09b}{160:08b}{scf:09b}0{1:05b}" + "0" * 19

    def frame(step, position, bits=14):
        side = "0" * 10 + granule(3, 1, 0) + granule(bits, 0, 144 + step)
        assert len(side) == 136
        data = side + "010" + f"{position:02b}" + "0" * 12
        return bytes.fromhex("fff38050") + int(data.ljust(204 * 8, "0"), 2).to_bytes(204, "big")

    src = root / "intensity.mp3"
    pcm = src.with_suffix(".pcm")
    src.write_bytes(frame(0, 0) * 4)
    ref = ffmpeg("-c:a", "mp3float", "-i", src, "-f", "f32le", "-")
    left = struct.unpack("<4608f", ref)[::2]
    assert max(left) > 0.00001
    for step in (0, 1):
        attenuation = 2 ** (-(step + 1) / 4)
        # ISO/IEC 13818-3 §2.4 reserves the maximum position. With MS
        # disabled this must preserve separate channels (a silent right).
        gains = [(1, 1), (attenuation, 1), (1, attenuation), (1, 0)]
        for position, (lscale, rscale) in enumerate(gains):
            src.write_bytes(frame(step, position) * 4)
            run = decode(cli, src, pcm, "mp3-decode")
            assert run.returncode == 0, run.stderr
            actual = struct.unpack("<4608f", pcm.read_bytes())
            for i, value in enumerate(left):
                assert abs(actual[i * 2] - lscale * value) < 1e-9
                assert abs(actual[i * 2 + 1] - rscale * value) < 1e-9
    prior = pcm.read_bytes()
    src.write_bytes(frame(0, 0, 13) * 4)
    assert decode(cli, src, pcm, "mp3-decode").returncode == 1
    assert pcm.read_bytes() == prior


def exercise(cli, root):
    for rate, channels, kbps in [(44100, 1, 128), (22050, 1, 64), (24000, 2, 80),
                                 (16000, 2, 48), (11025, 2, 40), (12000, 1, 32), (8000, 2, 24)]:
        compare(cli, root, rate, channels, str(kbps) + "k")
    intensity(cli, root)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
