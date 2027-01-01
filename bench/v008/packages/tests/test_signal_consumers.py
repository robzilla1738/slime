"""External signal clients use independent integer reference implementations."""
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {"channel_matrix":"mix","pcm24le":"pack, unpack","peak_pyramid":"build","sample_rate":"resample","silence_gate":"gate","mid_side":"split, join","wave_trigger":"edges","pulse_distance":"decode","sample_debounce":"clean","dc_block":"remove"}


def literal(data, kind="i16"):
    return "[" + ", ".join(f"{x}{kind}" for x in data) + "]"


def trunc(n, d):
    return (abs(n)//d) * (-1 if n < 0 else 1)


def reference(name, n, rng):
    samples = [rng.randint(-32768, 32767) for _ in range(n)]
    kind = "i16"
    if name == "channel_matrix":
        channels, rows = rng.randrange(1,6), rng.randrange(1,5)
        data = samples*channels
        weights = [rng.randint(-32768,32767) for _ in range(channels*rows)]
        out = []
        for i in range(n):
            frame = data[i*channels:(i+1)*channels]
            for r in range(rows):
                coeff = weights[r*channels:(r+1)*channels]
                value = trunc(sum(x*y for x,y in zip(frame,coeff)),32768)
                out.append(max(-32768,min(32767,value)))
        call = f"mix({literal(data)}, {channels}usize, {literal(weights)}, mut dst)"
    elif name == "pcm24le":
        data = [rng.randrange(-8388608,8388608) for _ in range(n)]
        wire = b"".join(x.to_bytes(3,"little",signed=True) for x in data)
        return f"""let data = {literal(data,"i32")}
let expected = {literal(wire,"u8")}
let mut bytes = [0u8; {3*n}]
let mut out = [0i32; {n}]
assert pack(data, mut bytes)? == expected.len()
for i in 0usize..expected.len() {{ assert bytes[i] == expected[i] }}
assert unpack(bytes, mut out)? == data.len()
for i in 0usize..data.len() {{ assert out[i] == data[i] }}"""
    elif name == "peak_pyramid":
        out = []
        width = 1
        while True:
            for i in range(0,n,width):
                section = samples[i:i+width]
                out.extend((min(section), max(section)))
            if width >= n:
                break
            width *= 2
        call = f"build({literal(samples)}, mut dst)"
    elif name == "sample_rate":
        a,b = rng.randint(1,29),rng.randint(1,29)
        out = []
        for i in range((n-1)*b//a+1):
            t,frac = divmod(i*a,b)
            out.append(trunc(samples[t]*(b-frac) + samples[min(t+1,n-1)]*frac, b))
        call = f"resample({literal(samples)}, {a}u32, {b}u32, mut dst)"
    elif name == "silence_gate":
        threshold, hold = 17500, 2
        out = [x if any(abs(v) >= threshold for v in samples[max(0,i-hold):i+1]) else 0
               for i,x in enumerate(samples)]
        call = f"gate({literal(samples)}, {threshold}u32, {hold}usize, mut dst)"
    elif name == "mid_side":
        right = samples[::-1]
        mid = [(l+r)//2 for l,r in zip(samples,right)]
        side = [l-r for l,r in zip(samples,right)]
        return f"""let a = {literal(samples)}
let b = {literal(right)}
let mut left = [0i16; {n}]
let mut right = [0i16; {n}]
let mut m = [0i16; {n}]
let mut s = [0i32; {n}]
assert split(a, b, mut m, mut s)? == {n}usize
let mid = {literal(mid)}
let side = {literal(side,"i32")}
for i in 0usize..a.len() {{ assert m[i] == mid[i] && s[i] == side[i] }}
assert join(m, s, mut left, mut right)? == {n}usize
for i in 0usize..a.len() {{ assert left[i] == a[i] && right[i] == b[i] }}"""
    elif name == "wave_trigger":
        kind = "usize"
        out = []
        armed, earliest = False, 0
        for i,x in enumerate(samples):
            if x <= -7000:
                armed = True
            if armed and x >= 7000:
                if i >= earliest:
                    out.append(i)
                    earliest = i + 4
                armed = False
        call = f"edges({literal(samples)}, -7000i16, 7000i16, 4usize, mut dst)"
    elif name == "pulse_distance":
        kind = "u8"
        out = list(rng.randbytes(n))
        durations = [d for x in out for b in f"{x:08b}"
                     for d in (rng.randint(45,55), (150 if b=="1" else 50)+rng.randint(-5,5))]
        call = f"decode({literal(durations,'u32')}, 50u32, 50u32, 150u32, 5u32, mut dst)"
    elif name == "sample_debounce":
        kind = "u8"
        data = rng.choices([0,1],k=n)
        out = []
        state = 0
        for i in range(n):
            if i>=2 and len(set(data[i-2:i+1])) == 1:
                state = data[i]
            out.append(state)
        call = f"clean({literal(data,'u8')}, 3usize, 0u8, mut dst)"
    elif name == "dc_block":
        out = []
        for i,x in enumerate(samples):
            high = x - (samples[i-1] if i else 0) + trunc((out[-1] if out else 0)*32113,32768)
            out.append(max(-32768,min(32767,high)))
        call = f"remove({literal(samples)}, 32113u32, mut dst)"
    else:
        raise ValueError(name)
    return f"""let mut dst = [0{kind}; {len(out)+1}]
let expected = {literal(out+[0],kind)}
assert {call}? == {len(out)}usize
for i in 0usize..expected.len() {{ assert dst[i] == expected[i] }}"""

def cases(name):
    rng = random.Random(258032)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in (1, 2, 3, 5, 11, 23, 45):
        checks = reference(name, n, rng)
        text.extend([f'test "input {n}" {{', checks, '}'])
    return "\n".join(text)


class SignalClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "signal_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
                    f'[dependencies]\n{name} = {{ path = "{package}" }}\n')
                self.assertTrue((package / "slime.toml").is_file(), name)
                example = (package / "README.md").read_text().split("```slime\n",1)[1].split("```",1)[0]
                inputs = [(example, 1)]
                if name in LIBS:
                    inputs.append((cases(name), 7))
                for code, count in inputs:
                    (root / "src/main.slime").write_text(code)
                    result = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                            cwd=root, text=True, capture_output=True, timeout=45)
                    self.assertEqual(result.returncode, 0, result.stderr+result.stdout)
                    report = json.loads(result.stdout)
                    self.assertEqual((report["executed"], report["passed"]), (count, count))


if __name__ == "__main__":
    unittest.main()
