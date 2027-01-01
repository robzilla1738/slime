"""External clients compare compression transforms with reference bytes."""
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {key: "encode, decode" for key in ["block_sort","byte_shuffle","bit_plane","zero_runs","lzss","group_varint","elias_gamma","rice_codes","pcm_delta","prefix_block"]}


def literal(data, kind="u8"):
    return "[" + ", ".join(f"{x}{kind}" for x in data) + "]"


def reference(name, n, rng):
    src = bytes(rng.choices(range(8), k=n))
    arg, extra, kind = "", "", "u8"
    if name == "block_sort":
        rows = sorted(range(n), key=lambda i: src[i:]+src[:i])
        wire = bytes(src[i-1] for i in rows)
        return f"""let data = {literal(src)}
let mut buf = [0u8; {n}]
let mut out = [0u8; {n}]
let mut work = [0usize; {n}]
let primary = encode(data, mut buf, mut work)?
assert primary == {rows.index(0)}usize
let expected = {literal(wire)}
decode(buf, primary, mut out, mut work)?
for i in 0usize..{n}usize {{
    assert buf[i] == expected[i] && out[i] == data[i]
}}"""
    if name == "byte_shuffle":
        width = rng.choice((2, 3, 4, 8))
        src = rng.randbytes(width*n)
        wire = b"".join(src[i::width] for i in range(width))
        arg = extra = f"{width}usize, "
    elif name == "bit_plane":
        src = rng.randbytes(8*n)
        bits = "".join(f"{x:08b}" for x in src)
        wire = int("".join(bits[i::8] for i in range(8)), 2).to_bytes(len(src),"big")
    elif name == "zero_runs":
        src = bytes(rng.choices([0, 0, 0, 0, 1, 255], k=n))
        wire = bytearray()
        i = 0
        while i < n:
            if src[i] != 0:
                wire.append(src[i])
                i += 1
                continue
            end = i+1
            while end < n and src[end] == 0 and end-i < 255:
                end += 1
            wire.extend([0,end-i])
            i = end
    elif name == "lzss":
        src = bytes(rng.choices(b'AAB', k=n))
        wire = bytearray()
        i = 0
        while i < n:
            flag = len(wire)
            wire.append(0)
            for bit in range(8):
                if i == n:
                    break
                best, dist = 2, 0
                for back in range(1, min(i,4095)+1):
                    length = 0
                    while length < min(18,n-i) and src[i+length] == src[i-back+length]:
                        length += 1
                    if length > best:
                        best, dist = length, back
                if dist:
                    wire[flag] |= 1 << bit
                    wire.extend(((dist<<4) | (best-3)).to_bytes(2,'big'))
                    i += best
                else:
                    wire.append(src[i])
                    i += 1
    elif name == "prefix_block":
        prev = rng.randbytes(n+2)
        same = rng.randrange(n+1)
        src = prev[:same] + src[same:]
        common = next((i for i in range(n) if src[i] != prev[i]), n)
        wire = common.to_bytes(2,"big")+src[common:]
        arg = extra = f"{literal(prev)}, "
    elif name == "pcm_delta":
        kind = "i16"
        src = [rng.randint(-32768,32767) for _ in range(n)]
        wire = bytearray()
        for x, prev in zip(src,[0]+src):
            delta = x-prev
            val = delta*2 if delta >= 0 else -delta*2-1
            while val >= 128:
                wire.append(128 | val & 127)
                val >>= 7
            wire.append(val)
    elif name == "group_varint":
        kind = "u32"
        src = [rng.getrandbits(rng.choice([1,8,12,20,32])) for _ in range(n*4)]
        wire = bytearray()
        for i in range(0,len(src),4):
            sizes = [max(1,(x.bit_length()+7)//8) for x in src[i:i+4]]
            wire.append(sum((w-1) << (2*j) for j,w in enumerate(sizes)))
            for x,w in zip(src[i:i+4],sizes):
                wire.extend(x.to_bytes(w,"little"))
    else:
        kind = "u32"
        if name == "elias_gamma":
            src = [rng.randrange(1,2**32) for _ in range(n)]
            bits = "".join("0"*(x.bit_length()-1) + f"{x:b}" for x in src)
        elif name == "rice_codes":
            k = rng.randrange(1,8)
            src = [rng.randrange(8<<k) for _ in range(n)]
            bits = "".join("0"*(x>>k)+"1"+f"{x%(1<<k):0{k}b}" for x in src)
            arg = extra = f"{k}u32, "
        else:
            raise ValueError(name)
        wire = int(bits.ljust((len(bits)+7)//8*8,"0"),2).to_bytes((len(bits)+7)//8,"big")
        extra += f"{len(bits)}usize, "
    size = len(bits) if name in ("elias_gamma","rice_codes") else len(wire)
    return f"""let data = {literal(src,kind)}
let mut buf = [255u8; {len(wire)}]
let mut out = [0{kind}; {len(src)}]
let size = encode(data, {arg}mut buf)?
assert size == {size}usize
let expected = {literal(wire)}
for i in 0usize..buf.len() {{ assert buf[i] == expected[i] }}
assert decode(buf, {extra}mut out)? == data.len()
for i in 0usize..out.len() {{ assert out[i] == data[i] }}"""


def cases(name):
    rng = random.Random(57314)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in (1, 2, 3, 5, 11, 23, 45):
        checks = reference(name, n, rng)
        text.extend([f'test "input {n}" {{', checks, '}'])
    return "\n".join(text)


class CompressionClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "compression_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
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
