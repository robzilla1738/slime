"""Move x265 short-term lists into equivalent HEVC sequence and predictive syntax."""
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from test_h264 import decode, ffmpeg
from test_hevc import compare
from test_hevc_inter import stream


def ue(n):
    return "0" * ((n + 1).bit_length() - 1) + f"{n+1:b}"


def escape(bits):
    value = int(bits.ljust((len(bits) + 7) // 8 * 8, "0"), 2)
    data = value.to_bytes((len(bits) + 7) // 8, "big")
    out = bytearray()
    for byte in data:
        if byte <= 3 and out.endswith(b"\x00\x00"):
            out.append(3)
        out.append(byte)
    return bytes(out)


def distances(values):
    return sorted(values, key=lambda x: (x > 0, abs(x)))


def direct(refs):
    negative = sum(x < 0 for x in refs)
    bits = ue(negative) + ue(len(refs) - negative)
    prev = 0
    for x in distances(refs):
        if x > 0 and prev < 0:
            prev = 0
        bits += ue(abs(x - prev) - 1) + str(refs[x])
        prev = x
    return bits


def prediction(refs):
    # Express one target via deltaRps itself, the rest by shifting a
    # synthetic predictor. Use both signs where bidirectional lists permit.
    delta = max(refs)
    base = {x - delta: 1 for x in refs if x != delta}
    if len(base) < 2:
        base[16] = 1  # predictor not retained in the result
    fields = str(int(delta < 0)) + ue(abs(delta) - 1)
    for d in distances(base) + [0]:
        fields += {1: "1", 0: "01", None: "00"}[refs.get(d + delta)]
    return direct(base), fields


def syntax(source):
    text = subprocess.run(["ffmpeg", "-i", source, "-c", "copy", "-bsf:v", "trace_headers",
                           "-f", "null", "-"], capture_output=True, check=True, text=True).stderr
    at = int(re.search(r"(\d+)\s+num_short_term_ref_pic_sets\s+1 = 0", text)[1])
    rows = []
    for header in text.split("Slice Segment Header")[1:]:
        fields = {key: (int(pos), int(value)) for pos, key, value in
                  re.findall(r"(\d+)\s+(\S+)\s+[01]+ = (\d+)", header.split("Packet:")[0])}
        if "short_term_ref_pic_set_sps_flag" not in fields:
            continue
        refs = {}
        for side, group in enumerate(["negative", "positive"]):
            d = 0
            for i in range(fields[f"num_{group}_pics"][1]):
                d += (fields[f"delta_poc_s{side}_minus1[{i}]"][1] + 1) * (2 * side - 1)
                refs[d] = fields[f"used_by_curr_pic_s{side}_flag[{i}]"][1]
        rows.append((fields["short_term_ref_pic_set_sps_flag"][0], refs,
                     fields["alignment_bit_equal_to_one"][0]))
    return at, rows


def rewrite(source, mode):
    pos, rows = syntax(source)
    total = len(rows) * 2
    sets = ue(65 if mode == "overflow" else total)
    for i, (_, refs, _) in enumerate(rows):
        base, predicted = prediction(refs)
        sets += ("0" if i else "") + base + "1" + predicted
    if mode == "single":
        assert all(refs == rows[-1][1] for _, refs, _ in rows[1:])
        sets = ue(1) + direct(rows[-1][1])
    result = bytearray()
    i = 0
    for nal in re.split(rb"\x00\x00\x00?\x01", source.read_bytes())[1:]:
        kind = nal[0] >> 1
        rbsp = nal.replace(b"\x00\x00\x03", b"\x00\x00")
        bits = "".join(f"{x:08b}" for x in rbsp)
        if kind == 33:
            assert bits[pos] == "1"
            bits = bits[:pos] + sets + bits[pos + 1:].rstrip("0")
        if kind in (0, 1):
            start, refs, end = rows[i]
            old = "0" + direct(refs)
            assert bits.startswith(old, start) and bits[end] == "1"
            index = total if mode == "invalid" else 2*i + 1
            value = "1" + format(index, f"0{(total - 1).bit_length()}b")
            if mode in ("inline", "missing"):
                back = total if mode == "missing" else total - 2*i - 1
                value = "01" + ue(back) + prediction(refs)[1]
            if mode == "single":
                # No index bits when SPS stores only one set.
                value = "1" if refs == rows[-1][1] else "00" + direct(refs)
            if mode == "explicit":
                value = "00" + direct(refs)
            header = bits[:start] + value + bits[start + len(old):end + 1]
            bits = header + "0" * (-len(header) % 8) + bits[end // 8 * 8 + 8:]
            i += 1
        result += b"\x00\x00\x00\x01" + escape(bits)
    assert len(rows) == i == 10
    return bytes(result)


def verify(cli, root):
    for bframes in [0, 3]:
        source = root / f"base{bframes}.hevc"
        stream(source, "testsrc2=size=160x96:rate=12", 11, f"ref=3:bframes={bframes}:b-adapt=0")
        compare(cli, source)
        raw = source.with_suffix(".raw").read_bytes()
        for mode in ("indexed", "inline", "explicit"):
            path = root / f"{mode}{bframes}.hevc"
            path.write_bytes(rewrite(source, mode))
            assert ffmpeg("-c:v", "hevc", "-i", path, "-f", "rawvideo", "-") == raw
            compare(cli, path)
    one = root / "one.hevc"
    stream(one, "testsrc2=size=160x96:rate=12", 11, "ref=1")
    single = rewrite(one, "single")
    assert single != one.read_bytes()
    reset = root / "reset.hevc"
    reset.write_bytes((root / "indexed3.hevc").read_bytes() + single + source.read_bytes())
    compare(cli, reset)
    assert reset.with_suffix(".raw").read_bytes() == raw + ffmpeg("-i", one, "-f", "rawvideo", "-") + raw
    prior = root / "prior.raw"
    prior.write_bytes(b"retained")
    for mode in ("overflow", "invalid", "missing"):
        bad = root / "bad.hevc"
        bad.write_bytes(rewrite(source, mode))
        result = decode(cli, bad, prior, "hevc-video")
        assert result.returncode == 1 and b"ERR " in result.stderr
        assert prior.read_bytes() == b"retained"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        verify(Path(sys.argv[1]).resolve(), Path(tmp))
