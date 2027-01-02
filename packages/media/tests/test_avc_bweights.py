"""Independently insert H.264 B-slice weight tables and compare to FFmpeg."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from test_avc_matrices import pack
from test_h264 import decode, ffmpeg
from test_h264_cabac import encode
from test_hevc_matrices import se, ue
from test_mp4_video import compare


def weight_rows(style):
    if style == "identity":
        return ue(2) + ue(3) + "0000"
    if style == "bad_denom":
        return ue(8) + ue(3) + "0000"
    if style == "bad_offset":
        return ue(2) + ue(3) + "001" + se(4) + se(-129) + "0"
    a = "1" + se(3) + se(-7) + "1" + se(10) + se(4) + se(-2) + se(17)
    b = "1" + se(5) + se(10) + "1" + se(6) + se(-5) + se(14) + se(19)
    return ue(2) + ue(3) + (a if style != "right" else "00") + (b if style != "left" else "00")


def insert(path, style, cabac):
    info = subprocess.run(["ffmpeg", "-i", path, "-c", "copy", "-bsf:v", "trace_headers",
                           "-f", "null", "-"], check=True, text=True, capture_output=True).stderr
    pps = int(re.search(r"(\d+)\s+weighted_bipred_idc\s+00 = 0", info)[1])
    slices = iter(info.split("Slice Header")[1:])
    out = bytearray()
    changed = 0
    for n in re.split(rb"\x00\x00\x00?\x01", path.read_bytes())[1:]:
        kind = n[0] & 31
        if kind in (1, 5, 8):
            bits = "".join(f"{b:08b}" for b in n.replace(b"\0\0\3", b"\0\0"))
            if kind == 8:
                n = pack(bits[:pps] + "01" + bits[pps + 2:])
            else:
                trace = next(slices)
                if re.search(r"slice_type\s+00111 = 6", trace):
                    assert n[0] == 1
                    assert not re.search(r"num_ref_idx_l[01]_active_minus1\s+\d+ = [1-9]", trace)
                    pos = int(re.search(r"(\d+)\s+ref_pic_list_modification_flag_l1\s+0 = 0", trace)[1]) + 1
                    prefix = bits[:pos] + weight_rows(style)
                    if cabac:
                        end = int(re.search(r"(\d+)\s+slice_beta_offset_div2\s+1 = 0", trace)[1]) + 1
                        prefix += bits[pos:end]
                        bits = prefix + "1" * (-len(prefix) % 8) + bits[(end + 7) // 8 * 8:]
                    else:
                        bits = prefix + bits[pos:].rstrip("0")
                    n = pack(bits)
                    changed += 1
        out += b"\0\0\0\1" + n
    assert changed > 0
    return bytes(out)


def exercise(cli, root):
    for cabac in (1, 0):
        source = root / f"base-{cabac}.h264"
        options = f"weightb=0:bframes=2:b-adapt=0:b-pyramid=none:ref=1:slices=2:cabac={cabac}"
        original = encode(source, "testsrc2=size=162x98:rate=15", 7, "high", options)
        compare(cli, source, "h264-video", original)
        print("control exact", cabac)
        seen = set()
        for style in ("identity", "both", "left", "right"):
            path = root / (style + ".h264")
            path.write_bytes(insert(source, style, cabac))
            raw = ffmpeg("-c:v", "h264", "-i", path, "-fps_mode", "passthrough", "-pix_fmt",
                         "yuv420p", "-f", "rawvideo", "-")
            assert len(raw) == len(original) and (raw == original) == (style == "identity")
            assert raw not in seen
            seen.add(raw)
            compare(cli, path, "h264-video", raw)
            print(style, cabac, "exact")
        prior = root / "prior.yuv"
        prior.write_bytes(b"retained")
        for style in ("bad_denom", "bad_offset"):
            path.write_bytes(insert(source, style, cabac))
            assert decode(cli, path, prior, "h264-video").returncode == 1
            assert prior.read_bytes() == b"retained"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        exercise(Path(sys.argv[1]).resolve(), Path(tmp))
