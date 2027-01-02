"""Use FFmpeg and declared sample counts to check compressed WAV playback."""
from pathlib import Path
import random
import struct
import sys
import tempfile

from test_h264 import decode, ffmpeg
from test_w4g_d09 import write_wav_s16


def compare(cli, path, expected):
    target = path.with_suffix(".f32")
    result = decode(cli, path, target, "wav-decode")
    assert result.returncode == 0, result
    actual = target.read_bytes()
    assert len(actual) == len(expected), (path.name, len(actual), len(expected))
    if actual != expected:
        i = next(i for i,(x,y) in enumerate(zip(actual,expected)) if x != y) // 4
        raise AssertionError((path.name, i, struct.unpack_from("<f", actual, i*4),
                              struct.unpack_from("<f", expected, i*4)))
    print(path.name, len(actual)//4, "exact", flush=True)


def change(raw, where, replacement):
    return raw[:where]+replacement+raw[where+len(replacement):]


def verify(cli, root):
    rng = random.Random(484913)
    broken = []
    for channels in (1,2):
        source = root / f"reference-{channels}.wav"
        samples = [rng.randrange(-32768,32768) for _ in range(3201*channels)]
        write_wav_s16(source, 16000, channels, samples)
        compare(cli, source, ffmpeg("-i", source, "-f", "f32le", "-"))
        for codec in ("pcm_alaw","pcm_mulaw","adpcm_ima_wav","adpcm_ms"):
            path = root / f"{codec}-{channels}.wav"
            ffmpeg("-i", source, "-c:a", codec, path)
            raw = path.read_bytes()
            fact = raw.index(b"fact")+8
            at = raw.index(b"data")+8
            fmt = raw.index(b"fmt ")+8
            assert struct.unpack_from("<I", raw, fact)[0] == 3201
            coded = ffmpeg("-i", path, "-f", "f32le", "-")
            compare(cli, path, coded[:len(samples)*4])
            broken.extend([change(raw,fact,b"\xff"*4), change(raw,fmt+14,b"\x0c\0")])
            if codec.startswith("pcm"):
                # Sweep all 256 code words, including positive and negative zero.
                data = bytes(range(256)) * (len(samples)//256) + raw[at+len(samples)//256*256:]
                path.write_bytes(raw[:at]+data)
                compare(cli, path, ffmpeg("-i", path, "-f", "f32le", "-"))
            else:
                assert len(coded) > len(samples)*4
                path.write_bytes(change(raw, fact-8, b"JUNK"))
                compare(cli, path, coded)
                broken.extend([change(raw,fmt+18,bytes(2)),change(raw,fact,bytes([1,0,0,0]))])
                if codec == "adpcm_ms":
                    broken.extend([change(raw,at,b"\x07"), change(raw,fmt+20,b"\xff\xff")])
                else:
                    broken.append(change(raw,at+2,b"\x59"))
    target = root / "keep"
    target.write_bytes(b"old")
    for damaged in broken:
        path.write_bytes(damaged)
        result = decode(cli, path, target, "wav-decode")
        assert result.returncode == 1 and b"ERR " in result.stderr, result
        assert target.read_bytes() == b"old"
    print(len(broken), "malformed controls rejected")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(sys.argv[1]).resolve(), Path(tmp))
