"""Independent 10-bit samples, high-precision motion, display order and depth refusal."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from test_avc_matrices import pack
from test_h264 import decode, ffmpeg
from test_hevc import encode, compare


def verify(cli, path, mode):
    target = path.with_suffix(".raw")
    result = decode(cli, path, target, mode)
    assert result.returncode == 0, (path.name, result)
    actual = target.read_bytes()
    oracle = ffmpeg("-c:v", "hevc", "-i", path, "-fps_mode", "passthrough",
                    "-pix_fmt", "yuv420p10le", "-f", "rawvideo", "-")
    assert len(actual) == len(oracle) > 0
    if actual != oracle:
        at = next(i for i in range(0, len(actual), 2) if actual[i:i+2] != oracle[i:i+2])
        raise AssertionError((path.name, at // 2, actual[at:at+8], oracle[at:at+8],
                              sum(a != b for a, b in zip(actual, oracle))))
    print(path.name, "exact", len(actual) // 2)
    return actual


def reject(cli, root, path, mode):
    out = root / "retained.raw"
    out.write_bytes(b"retain")
    result = decode(cli, path, out, mode)
    assert result.returncode > 0 and out.read_bytes() == b"retain", (path, result)


def negative_qp(path):
    """Code a real negative slice QP without depending on x265's negative qp option."""
    trace = subprocess.run(["ffmpeg", "-i", path, "-c", "copy", "-bsf:v", "trace_headers",
                            "-f", "null", "-"], check=True, text=True, capture_output=True)
    positions = re.findall(r"(\d+)\s+slice_qp_delta\s+([01]+)\s+= -26\b", trace.stderr)
    assert len(positions) == 2
    # A delta of -29 occupies the same 11 bits as -26. Keep all coefficients.
    encoded = bytearray()
    for unit in re.split(rb"\x00\x00\x00?\x01", path.read_bytes())[1:]:
        if unit[0] < 64:
            pos, old = positions.pop(0)
            start = int(pos)
            raw = unit.replace(b"\0\0\3", b"\0\0")
            bits = "".join(f"{byte:08b}" for byte in raw)
            assert bits[start:start+11] == old
            unit = pack(bits[:start] + f"{59:011b}" + bits[start+11:])
        encoded.extend(b"\0\0\0\1" + unit)
    assert not positions
    return encoded


def exercise(cli, root):
    control = root / "control.hevc"
    source = "testsrc2=size=174x106:rate=12"
    encode(control, source, 23, "")
    compare(cli, control)
    off = "no-sao=1:no-deblock=1"
    for name, src, count, flags in [
        ("flat", "color=blue:size=64x64", 1, off),
        ("intra", source, 2, off + ":keyint=1"),
        ("fine", source, 2, "qp=0:aq-mode=0:tskip=1"),
        ("plain", source, 4, off),
        ("video", source, 7, "ref=3:rect=1:scaling-list=default"),
        ("ordered", "testsrc2=size=258x194:rate=17", 13,
         "pools=2:wpp=1:slices=2:ref=3:bframes=3:b-adapt=0"),
    ]:
        path = root / (name + ".hevc")
        params = ("log-level=error:pools=none:frame-threads=1:wpp=0:keyint=30:"
                  "open-gop=0:ref=1:bframes=0:scenecut=0:" + flags)
        ffmpeg("-f", "lavfi", "-i", src + ",format=yuv420p10le", "-pix_fmt", "yuv420p10le",
               "-c:v", "libx265", "-x265-params", params, "-frames:v", str(count),
               "-crf", "23", path)
        actual = verify(cli, path, "hevc-main10")
        if name == "fine":
            changed = root / "negative.hevc"
            changed.write_bytes(negative_qp(path))
            assert verify(cli, changed, "hevc-main10") != actual
        if name == "ordered":
            movie = root / "timed.mp4"
            ffmpeg("-f", "lavfi", "-i", src + ",format=yuv420p10le",
                   "-c:v", "libx265", "-x265-params", params, "-frames:v", str(count),
                   "-crf", "23", "-tag:v", "hvc1", movie)
            verify(cli, movie, "timed-hevc-main10")
        if name == "video":
            assert any(x & 3 for x in actual[::2])
            movie = root / "indexed.mp4"
            ffmpeg("-i", path, "-c", "copy", "-tag:v", "hvc1", movie)
            assert verify(cli, movie, "mp4-hevc-main10") == actual
            reject(cli, root, movie, "mp4-hevc")
    reject(cli, root, control, "hevc-main10")
    reject(cli, root, path, "hevc-video")
    damaged = root / "truncated.hevc"
    damaged.write_bytes(path.read_bytes()[:-120])
    reject(cli, root, damaged, "hevc-main10")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        exercise(str(Path(sys.argv[1]).resolve()), Path(folder))
