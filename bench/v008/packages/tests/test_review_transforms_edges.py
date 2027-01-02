"""Offline clients with independent wire bytes and strict destination bounds."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/release/slime")).resolve()


def literal(data, kind="u8"):
    return "[" + ",".join(f"{n}{kind}" for n in data) + "]"


def pack(bits):
    return int(bits.ljust((len(bits)+7)//8*8, "0"), 2).to_bytes((len(bits)+7)//8, "big")


class TransformReview(unittest.TestCase):
    def verify(self, package, values, wire, *, kind="u8", params="", bits=None,
               setup="", reject="", primary=None):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            path = Path(tmp)
            (path / "slime.toml").write_text(f"""
[package]
name = "read_back"
edition = "0.5"
version = "0.1.0"
[lib]
path = "client.slime"
[dependencies]
{package} = {{ path = "../packages/{package}", capabilities = [] }}
""")
            count = len(wire) if bits is None else bits
            decode = params + (f"{bits}usize," if bits is not None else "")
            extra = ""
            if primary is not None:
                count = primary
                decode = f"{primary}usize,"
                extra = ", mut work"
            (path / "client.slime").write_text(f"""
use {package}.{{encode, decode}}
test "exact external wire" {{
    {setup}
    let raw = {literal(values, kind)}
    let wire = {literal(wire)}
    let mut buf = [249u8; {len(wire)+1}]
    let mut out = [17{kind}; {len(values)+1}]
    assert encode(raw, {params} mut buf{extra})? == {count}usize
    for i in 0usize..wire.len() {{ assert buf[i] == wire[i] }}
    assert buf[wire.len()] == 249u8
    assert decode(wire, {decode} mut out{extra})? == raw.len()
    for i in 0usize..raw.len() {{ assert out[i] == raw[i] }}
    assert out[raw.len()] == 17{kind}
    let mut tiny = [0u8; {len(wire)-1}]
    let mut short = [0{kind}; {len(values)-1}]
    assert encode(raw, {params} mut tiny{extra}).is_err()
    assert decode(wire, {decode} mut short{extra}).is_err()
    {reject}
}}
""")
            run = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                 cwd=tmp, text=True, capture_output=True, timeout=20)
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
            result = json.loads(run.stdout)
            self.assertEqual((result["passed"], result["executed"]), (1, 1))

    def test_bit_plane(self):
        data = [(91*i+53) % 256 for i in range(24)]
        wire = pack("".join(f"{n:08b}"[bit] for bit in range(8) for n in data))
        self.verify("bit_plane", data, wire)

    def test_periodic_rotations(self):
        data = b"\xfe\0\x01\0" * 3
        order = sorted(range(len(data)), key=lambda i: data[i:] + data[:i])
        self.verify("block_sort", data, [data[i-1] for i in order],
                    setup="let mut work = [0usize; 12]", primary=order.index(0))

    def test_byte_shuffle(self):
        data = list(range(35))
        self.verify("byte_shuffle", data, [n for lane in range(7) for n in data[lane::7]],
                    params="7usize,", reject="assert encode(raw, 0usize, mut buf).is_err()")

    def test_elias_gamma(self):
        values = [1, 1 << 31, 5, 2**32-1, 2]
        bits = "".join("0"*(n.bit_length()-1) + f"{n:b}" for n in values)
        self.verify("elias_gamma", values, pack(bits), kind="u32", bits=len(bits),
                    reject="assert decode([0u8; 4], 32usize, mut out).is_err()")

    def test_group_varint(self):
        values = [2**32-1, 0, 2**16, 2**8, 1, 255, 65535, 2**24]
        wire = []
        for start in (0, 4):
            chunks = [x.to_bytes(max(1, (x.bit_length()+7)//8), "little")
                      for x in values[start:start+4]]
            wire.append(sum((len(chunk)-1) << 2*i for i, chunk in enumerate(chunks)))
            wire.extend(b"".join(chunks))
        self.verify("group_varint", values, wire, kind="u32",
                    reject="assert decode([64u8,1u8,2u8,3u8,4u8,0u8], mut out).is_err()")

    def test_lzss(self):
        # Eight literals, then a repeat with distance 8. The last abc has
        # equal three-byte matches at distances 4 and 12. The nearer wins.
        data = b"abcXdefYabcZabcQ"
        self.verify("lzss", data, b"\x00abcXdefY\x05\x00\x80Z\x00\x40Q",
                    reject="assert decode([128u8,42u8], mut out).is_err()")

    def test_pcm_delta(self):
        values = [-32768, 32767, -32768, 0, -64, -64, 32767]
        wire = []
        for x, prev in zip(values, [0] + values):
            diff = x-prev
            word = 2*diff if diff >= 0 else -2*diff-1
            while word >= 128:
                wire.append(128 | (word & 127))
                word >>= 7
            wire.append(word)
        self.verify("pcm_delta", values, wire, kind="i16",
                    reject="assert decode([128u8,128u8,4u8], mut out).is_err()")

    def test_prefix_block(self):
        self.verify("prefix_block", [11]*257+[12], [1,1,12], params="last,",
                    setup="let last = [11u8; 258]",
                    reject="assert decode([1u8,3u8], last, mut out).is_err()")

    def test_rice_codes(self):
        values = [0, 2**31, 2**31-1, 2**32-1, 2**30]
        bits = "".join("0"*(n >> 31) + "1" + f"{n % 2**31:031b}" for n in values)
        self.verify("rice_codes", values, pack(bits), kind="u32", params="31u32,", bits=len(bits),
                    reject="assert decode([32u8; 5], 31u32, 34usize, mut out).is_err()")

    def test_zero_runs(self):
        self.verify("zero_runs", [0]*511+[1,0], [0,255,0,255,0,1,1,0,1],
                    reject="assert decode([0u8,0u8], mut out).is_err()")


if __name__ == "__main__":
    unittest.main()
