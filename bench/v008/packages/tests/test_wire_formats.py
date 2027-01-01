"""Generate wire format clients and compare bytes with independent reference encoders."""
import itertools
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {name: "encode, decode" for name in (
    "midi_vlq", "ebml_vint", "tbcd", "utf32", "modified_utf8",
    "pcx_rle", "png_filter", "z85", "quoted_printable", "pbm_row",
)}


def literal(seq, ty="u8"):
    return "[" + ", ".join(f"{v}{ty}" for v in seq) + "]"


def reference(name, n, rng):
    data = bytes(rng.randbytes(n))
    if name in ("midi_vlq", "ebml_vint"):
        size = 4 if name == "midi_vlq" else 8
        values = [rng.randrange((1 << (7*rng.randint(1, size))) - 1) for _ in data]
        wire = bytearray()
        for value in values:
            if name == "midi_vlq":
                bits = f"{value:b}"
                bits = bits.zfill((len(bits)+6)//7*7)
                for i in range(0, len(bits), 7):
                    wire.append(int(bits[i:i+7], 2) + (128 if i+7 < len(bits) else 0))
            else:
                width = next(w for w in range(1, 9) if value < (1 << (7*w))-1)
                wire.extend((value | (1 << (width*7))).to_bytes(width, "big"))
        return values, wire, "u32" if size == 4 else "u64", "", ""
    if name == "tbcd":
        table = b"0123456789*#abc"
        indices = [rng.randrange(15) for _ in data]
        data = bytes(table[i] for i in indices)
        indices.append(15)
        wire = bytes(lo+hi*16 for lo,hi in zip(indices[::2],indices[1::2]))
    if name in ("utf32", "modified_utf8"):
        text = "".join(rng.choice("\0xé☀🌊𐐷\u07ff\u0800\ud7ff\ue000") for _ in data)
        data = text.encode()
        if name == "utf32":
            le = n%3 == 2
            return data, text.encode("utf-32-le" if le else "utf-32-be"), "u8", f", {str(le).lower()}", ""
        wide = text.encode("utf-16-be")
        units = "".join(chr(a*256+b) for a,b in zip(wide[::2],wide[1::2]))
        wire = units.encode("utf8","surrogatepass").replace(b"\0", b"\xc0\x80")
    if name == "pcx_rle":
        data = b"".join(bytes([v])*rng.randrange(1,5) for v in data)
        wire = bytearray()
        for v, group in itertools.groupby(data):
            count = len(list(group))
            while count:
                step = min(count,63)
                if step > 1 or v >= 192:
                    wire.append(step + 192)
                wire.append(v)
                count -= step
    if name == "png_filter":
        prev = rng.randbytes(n)
        step = rng.choice((1,2,3,4,6,8))
        mode = [0,1,2,3,4,4,4][(1,2,3,5,11,23,45).index(n)]
        wire = bytearray()
        for i, x in enumerate(data):
            a,b,c = data[i-step] if i>=step else 0, prev[i], prev[i-step] if i>=step else 0
            paeth = min((a,b,c), key=lambda v: abs(a+b-c-v))
            wire.append((x-[0,a,b,(a+b)//2,paeth][mode]) % 256)
        return data, wire, "u8", f", prev, {step}usize, {mode}u8", f"let prev = {literal(prev)}\n"
    if name == "z85":
        alphabet = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ.-:+=^!/*?&<>()[]{}@%$#"
        data = rng.randbytes(4*n)
        wire = bytes(alphabet[int.from_bytes(data[j:j+4], "big") // 85**k % 85]
                     for j in range(0,len(data),4) for k in reversed(range(5)))
    if name == "quoted_printable":
        chunks = [bytes([v]) if 33 <= v <= 126 and v != 61 else f"={v:02X}".encode() for v in data]
        lines = [b""]
        for chunk in chunks:
            if len(lines[-1])+len(chunk)>75:
                lines.append(b"")
            lines[-1] += chunk
        wire = b"=\r\n".join(lines)
    if name == "pbm_row":
        data = bytes(v%2 for v in data)
        bits = "".join(str(v) for v in data).ljust((n+7)//8*8, "0")
        wire = int(bits, 2).to_bytes(len(bits)//8, "big")
    return data, wire, "u8", "", ""


def oracle(name, n, rng):
    data, wire, ty, args, setup = reference(name,n,rng)
    return setup+f"""let input = {literal(data,ty)}
let expected = {literal(wire)}
let mut wire = [0u8; {len(wire)}]
let mut out = [0{ty}; {len(data)}]
assert encode(input{args}, mut wire)? == expected.len()
for i in 0usize..wire.len() {{ assert wire[i] == expected[i] }}
assert decode(expected{args}, mut out)? == input.len()
for i in 0usize..out.len() {{ assert out[i] == input[i] }}"""

def cases(name):
    rng = random.Random(91074)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in (1, 2, 3, 5, 11, 23, 45):
        checks = oracle(name, n, rng)
        text.extend([f'test "input {n}" {{', checks, '}'])
    return "\n".join(text)


class WireClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "wire_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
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
