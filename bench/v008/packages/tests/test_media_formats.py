"""Replay independent binary layouts and timing references through external packages."""
from bisect import bisect_right
import json
import os
from pathlib import Path
import random
import struct
import subprocess
import tempfile
import unittest
import zlib

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {
    "midi_status": "expand",
    "smpte_bcd": "frames",
    "iff_chunks": "chunks",
    "bmp_pixels": "decode",
    "cue_lookup": "active",
    "frame_table": "lookup",
    "id3_synchsafe": "pack, unpack",
    "id3v1_fields": "ranges",
    "wave_format": "pcm_format, parse_pcm",
    "flac_streaminfo": "properties",
    "png_chunks": "chunks",
    "gif_blocks": "join, split",
    "exif_ifd": "locate",
    "y4m_header": "parse",
    "adts_frames": "payloads",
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


def reference(name, n, rng):
    raw = bytearray()
    out = []
    if name == "midi_status":
        prior = 0
        for i in range(n):
            status = prior if i % 3 else rng.randrange(128,240)
            payload = [rng.randrange(128) for _ in range(1 if 192 <= status < 224 else 2)]
            out += [status, *payload]
            raw.extend(([status] if not i % 3 else []) + payload)
            prior = status
        return result(f"expand({data(raw)}, mut dst)", out)
    if name == "smpte_bcd":
        fps = rng.choice([24,25,30])
        for _ in range(n):
            h,m,s,f = [rng.randrange(bound) for bound in [24,60,60,fps]]
            out.append(((h*60+m)*60+s)*fps+f)
            raw.extend(bytes.fromhex(f"{h:02}{m:02}{s:02}{f:02}"))
        return result(f"frames({data(raw)}, {fps}u8, mut dst)", out, "u32")
    if name in ("iff_chunks", "png_chunks"):
        for i in range(n):
            buf = rng.randbytes(i % 5)
            out.extend([len(raw)+8, len(buf)])
            if name == "iff_chunks":
                raw.extend(struct.pack(">4sI",b"NAME",len(buf)) + buf + bytes(len(buf)%2))
            else:
                body = rng.choice([b"tEXt",b"IDAT",b"iTXt"]) + buf
                raw.extend(struct.pack(">I",len(buf))+body+struct.pack(">I",zlib.crc32(body)))
        return result(f"chunks({data(raw)}, mut dst)", out, "usize")
    if name == "bmp_pixels":
        rows = [[rng.randbytes(3) for _ in range(n)] for _ in range(3)]
        inverted = n % 3 != 0
        for row in (rows[::-1] if inverted else rows):
            raw.extend(b"".join(p[::-1] for p in row)+rng.randbytes((-3*n)%4))
        out = [b for row in rows for p in row for b in p]
        return result(f"decode({data(raw)}, {n}usize, {str(inverted).lower()}, mut dst)",out)
    if name == "cue_lookup":
        pairs = [sorted(rng.sample(range(100),2)) for _ in range(n)]
        tick = pairs[0][0]
        out = [i for i,(a,b) in enumerate(pairs) if tick in range(a,b)]
        return result(f"active({data(sum(pairs,[]),'u32')}, {tick}u32, mut dst)",out,"usize")
    if name == "frame_table":
        durations = [rng.randrange(1,1<<32) for _ in range(n)]
        ends = [sum(durations[:i+1]) for i in range(n)]
        ticks = sorted([0,*ends,ends[-1]+1] + [t-1 for t in ends])
        out = [bisect_right(ends,x) for x in ticks]
        return result(f"lookup({data(durations,'u32')}, {data(ticks,'u64')}, mut dst)",out,"usize")
    if name == "id3_synchsafe":
        values = [rng.randrange(1<<28) for _ in range(n)]
        raw = [(x>>n) % 128 for x in values for n in [21,14,7,0]]
        return result(f"pack({data(values,'u32')}, mut dst)",raw) + result(
            f"unpack({data(raw)}, mut values)",values,"u32","values")
    if name == "id3v1_fields":
        raw.extend(b"TAG")
        track = n if n%3 else 0
        for length in [30,30,30,4,28 if track else 30]:
            text = b"A"*min(n,length)
            out.extend([len(raw),len(text)])
            raw.extend(text.ljust(length,rng.choice([b" ",b"\0"])))
        if track:
            raw.extend([0,track])
        raw.append(199)
        return result(f"ranges({data(raw)}, mut dst)",out+[track,199],"usize")
    if name == "wave_format":
        rate = 44100*n
        channels = 1+n%6
        bits = rng.choice([8,16,24,32])
        size = channels * bits // 8
        raw = struct.pack("<HHIIHH",1,channels,rate,size*rate,size,bits)
        return result(f"pcm_format({channels}u16,{rate}u32,{bits}u16,mut dst)",raw) + (
            f"let (a,b,c) = parse_pcm({data(raw)})?\n"
            f"assert a == {channels}u16 && b == {rate}u32 && c == {bits}u16")
    if name == "flac_streaminfo":
        rate, channels, bits = 16000*n, rng.randrange(1,9), rng.randrange(4,33)
        samples = rng.randrange(1<<36)
        packed = (rate<<44) | ((channels-1)<<41) | ((bits-1)<<36) | samples
        raw = struct.pack(">HH6xQ",512,2048,packed) + rng.randbytes(16)
        return (f"let (rate,ch,bits,count) = properties({data(raw)})?\n"
                f"assert rate == {rate}u32 && ch == {channels}u8 && bits == {bits}u8 && count == {samples}u64")
    if name == "gif_blocks":
        pixels = rng.randbytes(3*n)
        blocks = b"".join(bytes([len(pixels[i:i+3])])+pixels[i:i+3] for i in range(0,len(pixels),3))+b"\0"
        return result(f"join({data(blocks)}, mut dst)",pixels)+result(
            f"split({data(pixels)}, mut coded)",bytes([len(pixels)])+pixels+b"\0","u8","coded")
    if name == "exif_ifd":
        order = ">" if n % 3 else "<"
        raw = bytearray(b"MM" if order == ">" else b"II")
        raw.extend(struct.pack(order+"HIH",42,8,n))
        for i in range(n):
            raw.extend(struct.pack(order+"HHII",257+i,4,1,i))
        raw.extend(bytes(4))
        return (f"let (pos,size) = locate({data(raw)}, {256+n}u16)?\n"
                f"assert pos == {10+12*(n-1)+8}usize && size == 4usize")
    if name == "y4m_header":
        tokens = [f"W{16*n}",f"H{11*n}",f"F{n*1000}:1001","C420jpeg","Ip","A1:1"]
        rng.shuffle(tokens)
        line = "YUV4MPEG2 " + " ".join(tokens)
        return (f'let (w,h,p,q) = parse("{line}")?\n'
                f"assert w == {16*n}u32 && h == {11*n}u32 && p == {n*1000}u32 && q == 1001u32")
    if name == "adts_frames":
        for i in range(n):
            crc = b"\x12\x34" if i%2 else b""
            payload = rng.randbytes(i%7+1)
            size = 7+len(crc)+len(payload)
            out.extend([len(raw)+7+len(crc),len(payload)])
            packed = (0xfff<<44) | ((not crc)<<40) | (1<<38) | (4<<34) | (2<<30) | (size<<13) | (2047<<2)
            raw.extend(packed.to_bytes(7,"big")+crc+payload)
        return result(f"payloads({data(raw)},mut dst)",out,"usize")
    raise AssertionError(name)


SIZES = (1, 2, 3, 4, 7, 11, 19, 31)
def cases(name):
    rng = random.Random(773109)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in SIZES:
        checks = reference(name, n, rng)
        text.extend([f'test "input {n}" {{', checks, '}'])
    return "\n".join(text)


class FormatClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "formats_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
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
