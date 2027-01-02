"""Exercise AVC High profile matrix prediction and inverse scaling against FFmpeg."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from test_h264 import decode, ffmpeg
from test_h264_cabac import encode
from test_mp4_video import compare


def matrix(n, seed):
    return ",".join(str(9 + (seed * i + seed) % 20) for i in range(n))


def pack(bits):
    out = bytearray()
    for i in range(0, len(bits), 8):
        byte = int(bits[i:i + 8].ljust(8, "0"), 2)
        if byte < 4 and out.endswith(bytes(2)):
            out.append(3)
        out.append(byte)
    return bytes(out)


def relocate(path, invalid=False, flags="0"):
    trace = subprocess.run(["ffmpeg", "-i", path, "-c:v", "copy", "-bsf:v", "trace_headers",
                            "-f", "null", "-"], check=True, text=True, capture_output=True).stderr

    def position(field):
        return int(re.search(r"(\d+)\s+" + field + r"\s+", trace)[1])

    sps = position("seq_scaling_matrix_present_flag")
    pps = position("pic_scaling_matrix_present_flag")
    end = position("second_chroma_qp_index_offset")
    pieces = re.split(rb"\x00\x00\x00?\x01", path.read_bytes())[1:]

    def bits(data):
        return "".join(f"{x:08b}" for x in data.replace(b"\0\0\3", b"\0\0")).rstrip("0")

    seq = bits(next(n for n in pieces if n[0] & 31 == 7))
    pic = bits(next(n for n in pieces if n[0] & 31 == 8))
    assert seq[sps] == "0" and pic[pps:pps+2] == "11" and end > pps + 64
    info = pic[pps:end]
    if invalid:
        # A signed delta of +128 cannot be represented by a legal scaling list.
        info = "11" + "0" * 8 + f"{256:09b}" + info[2:]
    result = bytearray()
    for n in pieces:
        if n[0] & 31 == 7:
            n = pack(seq[:sps] + info + seq[sps + 1:])
        elif n[0] & 31 == 8:
            n = pack(pic[:pps] + flags + pic[end:])
        result += b"\x00\x00\x00\x01" + n
    return bytes(result)


def verify(cli, root):
    custom = ":".join(f"cqm{name}={matrix(size, seed)}" for name, size, seed in [
        ("4iy", 16, 1), ("4ic", 16, 3), ("4py", 16, 7), ("4pc", 16, 9),
        ("8i", 64, 11), ("8p", 64, 13)])
    for name, flags in [
        ("flat", "cqm=flat"), ("defaults", "cqm=jvt"), ("small", "cqm=jvt:8x8dct=0"), ("inter", "cqm=jvt:bframes=3:b-adapt=0"),
        ("cavlc", "cabac=0:slices=3:" + custom), ("cabac", "cabac=1:" + custom),
    ]:
        path = root / f"{name}.h264"
        raw = encode(path, "testsrc2=size=194x126:rate=12", 11, "high", "8x8dct=1:" + flags)
        compare(cli, path, "h264-video", raw)
        print(name, "exact")
    sps = root / "sequence.h264"
    sps.write_bytes(relocate(path))
    assert ffmpeg("-i", sps, "-fps_mode", "passthrough", "-f", "rawvideo", "-") == raw
    compare(cli, sps, "h264-video", raw)
    movie = root / "sequence.mp4"
    ffmpeg("-i", sps, "-c", "copy", movie)
    compare(cli, movie, "mp4-h264", raw)
    for label, flags in [("inherited", "1" + "0"*8),
                         ("explicit-default", "1" + ("1" + "000010001")*8)]:
        alternative = root / f"{label}.h264"
        alternative.write_bytes(relocate(path, flags=flags))
        reference = ffmpeg("-i", alternative, "-fps_mode", "passthrough", "-f", "rawvideo", "-")
        assert len(reference) == len(raw) and reference != raw
        compare(cli, alternative, "h264-video", reference)
    bad = root / "bad.h264"
    prior = root / "prior.raw"
    prior.write_bytes(b"retained")
    for payload in [relocate(path, True), sps.read_bytes()[:24]]:
        bad.write_bytes(payload)
        result = decode(cli, bad, prior, "h264-video")
        assert result.returncode == 1 and b"ERR " in result.stderr, result
        assert prior.read_bytes() == b"retained"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(sys.argv[1]).resolve(), Path(tmp))
