"""Seeded offline clients for the media packages, with independent reference answers."""
from bisect import bisect_right
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {
    "g711_mulaw": "encode, decode",
    "ima_adpcm": "decode",
    "pcm_crossfade": "mix",
    "rgba_over": "over",
    "rgb565": "pack, unpack",
    "palette_remap": "indices",
    "nv12_planes": "to_nv12, to_i420",
    "image_orientation": "orient",
    "box_blur": "blur",
    "srt_time": "parse, format_range",
}


def data(xs, kind="u8"):
    return "[" + ", ".join(f"{x}{kind}" for x in xs) + "]"


def result(call, expected, kind="u8", label="dst"):
    size = len(expected)
    return f"""let mut {label} = [37{kind}; {size + 1}]
let {label}_expected = {data([*expected, 37], kind)}
assert {call}? == {size}usize
for i in 0usize..{label}_expected.len() {{ assert {label}[i] == {label}_expected[i] }}
"""


def mulaw(sample):
    magnitude = min(8191, abs(sample // 4) + 33)
    band = bisect_right([64, 128, 256, 512, 1024, 2048, 4096], magnitude)
    quantized = magnitude // (2 << band) - 16
    return (127 if sample < 0 else 255) - 16 * band - quantized


def linear(code):
    segment, inner = divmod(127 - (code % 128), 16)
    value = (132 + inner * 8) * (2 ** segment) - 132
    return value if code >= 128 else -value


def adpcm(raw, previous, index):
    steps = [7,8,9,10,11,12,13,14,16,17,19,21,23,25,28,31,34,37,41,45,50,55,60,
             66,73,80,88,97,107,118,130,143,157,173,190,209,230,253,279,307,337,371,
             408,449,494,544,598,658,724,796,876,963,1060,1166,1282,1411,1552,1707,
             1878,2066,2272,2499,2749,3024,3327,3660,4026,4428,4871,5358,5894,6484,
             7132,7845,8630,9493,10442,11487,12635,13899,15289,16818,18500,20350,
             22385,24623,27086,29794,32767]
    for byte in raw:
        for nibble in (byte % 16, byte // 16):
            step = steps[index]
            delta = step // 8 + sum(step // scale for scale in (1,2,4) if nibble & (4 // scale))
            previous = max(-32768, min(32767, previous + (-delta if nibble >= 8 else delta)))
            index = max(0, min(88, index + [-1,-1,-1,-1,2,4,6,8][nibble % 8]))
            yield previous


def blend(fg, bg):
    a, b = fg[3] / 255, bg[3] / 255
    alpha = a + (1-a) * b
    if not alpha:
        return [0]*4
    return [int(0.5 + (x*a + y*b*(1-a))/alpha) for x,y in zip(fg[:3],bg[:3])] + [round(alpha*255)]


def timestamp(ms):
    seconds, milli = divmod(ms, 1000)
    minutes, sec = divmod(seconds, 60)
    hour, minute = divmod(minutes, 60)
    return f"{hour:02}:{minute:02}:{sec:02},{milli:03}"


def reference(name, n, rng):
    def octets(size):
        return list(rng.randbytes(size))

    def audio(size):
        return [rng.randrange(-32768, 32768) for _ in range(size)]

    if name == "g711_mulaw":
        src, codes = audio(n), octets(n)
        return result(f"encode({data(src,'i16')}, mut dst)", list(map(mulaw, src))) + result(
            f"decode({data(codes)}, mut pcm)", list(map(linear, codes)), "i16", "pcm")
    if name == "ima_adpcm":
        raw, start, index = octets(n), audio(1)[0], rng.randrange(89)
        return result(f"decode({data(raw)}, {start}i16, {index}u8, mut dst)",
                      list(adpcm(raw, start, index)), "i16")
    if name == "pcm_crossfade":
        channels = 1 + n % 3
        a, b = audio((n+1)*channels), audio((n+1)*channels)
        values = []
        for i,(x,y) in enumerate(zip(a,b)):
            k = i // channels
            z = (x*(n-k) + y*k) / n
            values.append(int(z + (0.5 if z >= 0 else -0.5)))
        return result(f"mix({data(a,'i16')}, {data(b,'i16')}, {channels}usize, mut dst)", values, "i16")
    if name == "rgba_over":
        a, b = octets(4*n), octets(4*n)
        values = [c for i in range(0,len(a),4) for c in blend(a[i:i+4], b[i:i+4])]
        return result(f"over({data(a)}, {data(b)}, mut dst)", values)
    if name == "rgb565":
        rgb, words = octets(3*n), [rng.randrange(65536) for _ in range(n)]
        packed = [sum(round(v*m/255) << shift for v,m,shift in zip(rgb[i:i+3],(31,63,31),(11,5,0)))
                  for i in range(0,len(rgb),3)]
        expanded = [round(((x >> k) & m)*255/m) for x in words for k,m in [(11,31),(5,63),(0,31)]]
        return result(f"pack({data(rgb)}, mut dst)", packed, "u16") + result(
            f"unpack({data(words,'u16')}, mut back)", expanded, "u8", "back")
    if name == "palette_remap":
        pixels, swatches = [octets(3) for _ in range(n)], [octets(3) for _ in range(n//3+1)]
        nearest = [min(range(len(swatches)),key=lambda i:sum((x-y)**2 for x,y in zip(p,swatches[i])))
                   for p in pixels]
        return result(f"indices({data(sum(pixels,[]))}, {data(sum(swatches,[]))}, mut dst)", nearest)
    if name == "nv12_planes":
        h = 2 + n % 3
        y, u, v = octets(n*h), octets(((n+1)//2)*((h+1)//2)), octets(((n+1)//2)*((h+1)//2))
        planar, semi = y+u+v, y+[c for pair in zip(u,v) for c in pair]
        return result(f"to_nv12({data(planar)}, {n}usize, {h}usize, mut dst)", semi) + result(
            f"to_i420({data(semi)}, {n}usize, {h}usize, mut back)", planar, "u8", "back")
    if name == "image_orientation":
        code = [1,2,3,4,5,6,7,8][SIZES.index(n)]
        src = [[octets(2) for _ in range(n)] for _ in range(3)]
        rows = list(zip(*src)) if code > 4 else src
        if code in (3,4,7,8):
            rows = rows[::-1]
        if code in (2,3,6,7):
            rows = [row[::-1] for row in rows]
        flatten = lambda matrix: [c for row in matrix for pixel in row for c in pixel]
        return result(f"orient({data(flatten(src))}, {n}usize, 2usize, {code}u8, mut dst)", flatten(rows))
    if name == "box_blur":
        pixels, radius = octets(n*5), n % 7
        expected = []
        for i in range(len(pixels)):
            y,x = divmod(i,n)
            patch = [p for j,p in enumerate(pixels)
                     if abs(y-j//n) <= radius and abs(x-j%n) <= radius]
            expected.append((sum(patch)+len(patch)//2)//len(patch))
        return f"let mut sums = [99u64; {n}]\n" + result(
            f"blur({data(pixels)}, {n}usize, {radius}usize, mut sums, mut dst)", expected)
    if name == "srt_time":
        checks = []
        for i in range(n):
            start,end = sorted(rng.sample(range(360000000),2))
            text = timestamp(start) + " --> " + timestamp(end)
            checks.append(f'let (a{i}, b{i}) = parse("{text}")?\nassert a{i} == {start}u64 && b{i} == {end}u64')
            checks.append(result(f"format_range({start}u64, {end}u64, mut out{i})", list(text.encode()),"u8",f"out{i}"))
        return "\n".join(checks)
    raise AssertionError(name)


SIZES = (1, 2, 3, 4, 7, 11, 19, 31)
def cases(name):
    rng = random.Random(972131)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in SIZES:
        checks = reference(name, n, rng)
        text.extend([f'test "input {n}" {{', checks, '}'])
    return "\n".join(text)


class MediaClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "media_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
                    f'[dependencies]\n{name} = {{ path = "{package}" }}\n')
                self.assertTrue((package / "slime.toml").is_file(), name)
                example = (package / "README.md").read_text().split("```slime\n",1)[1].split("```",1)[0]
                inputs = [(example, 1)]
                if name in LIBS:
                    inputs.append((cases(name), len(SIZES)))
                for code, count in inputs:
                    (root / "src/main.slime").write_text(code)
                    result = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                            cwd=root, text=True, capture_output=True, timeout=45)
                    self.assertEqual(result.returncode, 0, result.stderr+result.stdout)
                    report = json.loads(result.stdout)
                    self.assertEqual((report["executed"], report["passed"]), (count, count))


if __name__ == "__main__":
    unittest.main()
