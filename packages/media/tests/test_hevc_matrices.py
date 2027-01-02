"""Compare default, predicted and explicitly coded HEVC scaling matrices."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from test_avc_matrices import pack
from test_h264 import decode, ffmpeg
from test_hevc import compare
from test_hevc_inter import stream
from test_mp4_video import compare as compare_index


def ue(v):
    bits = f"{v + 1:b}"
    return "0" * (len(bits) - 1) + bits


def se(v):
    return ue(2 * abs(v) - (v > 0))


def lists(seed):
    bits = ""
    for size in range(4):
        for index in range(2 if size == 3 else 6):
            if index in (2, 5):
                bits += "0" + ue(index % 3)
                continue
            if index == 4:
                bits += "0" + ue(0)
                continue
            bits += "1"
            previous = 8
            if size > 1:
                previous = 9 + 3 * index + size + seed
                bits += se(previous - 8)
            for k in range(16 if not size else 64):
                current = 7 + ((k * (index + 1) + seed * size + index) % 30)
                bits += se(current - previous)
                previous = current
    return bits


def rewrite(path, sps=None, pps=None):
    trace = subprocess.run(["ffmpeg", "-i", path, "-c", "copy", "-bsf:v", "trace_headers",
                            "-f", "null", "-"], check=True, text=True, capture_output=True).stderr
    out = bytearray()
    for n in re.split(rb"\x00\x00\x00?\x01", path.read_bytes())[1:]:
        kind = (n[0] >> 1) & 63
        table = {33: sps, 34: pps}.get(kind)
        if table is not None:
            field = ("sps" if kind == 33 else "pps") + "_scaling_list_data_present_flag"
            at = int(re.search(r"(\d+)\s+" + field + r"\s+0 = 0", trace)[1])
            raw = "".join(f"{b:08b}" for b in n.replace(b"\0\0\3", b"\0\0")).rstrip("0")
            n = pack(raw[:at] + "1" + table + raw[at + 1:])
        out += b"\0\0\0\1" + n
    return bytes(out)


def exercise(cli, root):
    source = "testsrc2=size=194x126:rate=12"
    for mode in ("off", "default"):
        path = root / (mode + ".hevc")
        stream(path, source, 9, "scaling-list=" + mode + ":tskip=1:tu-intra-depth=2")
        compare(cli, path)
    inter = root / "bframes.hevc"
    stream(inter, source, 13, "scaling-list=default:bframes=3:ref=3:rect=1")
    compare(cli, inter)
    outputs = {}
    for name, seq, pic in [("sps", lists(3), None), ("pps", None, lists(1)),
                           ("override", lists(3), lists(1)), ("defaults", "01"*20, None)]:
        changed = root / (name + ".hevc")
        changed.write_bytes(rewrite(path, seq, pic))
        compare(cli, changed)
        outputs[name] = changed.with_suffix(".raw").read_bytes()
    assert outputs["defaults"] == path.with_suffix(".raw").read_bytes()
    assert outputs["pps"] == outputs["override"]
    assert len(set(outputs.values())) == 3
    movie = root / "custom.mp4"
    ffmpeg("-i", root / "override.hevc", "-c", "copy", "-tag:v", "hvc1", movie)
    compare_index(cli, movie, "mp4-hevc", outputs["override"])
    target = root / "prior.raw"
    target.write_bytes(b"untouched")
    for payload in ("0" + ue(1), "1" + se(-129), "01"*12 + "1" + se(248),
                    "01"*19 + "0" + ue(2)):
        bad = root / "invalid.hevc"
        bad.write_bytes(rewrite(path, pps=payload))
        assert decode(cli, bad, target, "hevc-video").returncode == 1
        assert target.read_bytes() == b"untouched"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
