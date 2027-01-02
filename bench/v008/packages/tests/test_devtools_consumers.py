"""Independent expected bytes for developer tools in separate offline clients."""
import html
import json
import os
from pathlib import Path
import random
import stat
import subprocess
import tempfile
import unittest
import zlib

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {
    "source_vlq": "encode, decode",
    "json_pointer": "escape, unescape",
    "shell_quote": "quote",
    "unix_mode": "format_mode, parse_mode",
    "intel_hex": "encode, decode",
    "csi_filter": "strip",
    "git_object": "header, parse_header",
    "xml_escape": "escape",
    "adler32": "checksum, update",
    "byte_dump": "row"
}


def literal(data):
    return "[" + ", ".join(f"{x}u8" for x in data) + "]"


def oracle(name, n, rng):
    src = rng.randbytes(n)
    arg = literal(src)
    if name == "adler32":
        return f"""let data = {arg}
let partial = checksum(data[0usize..{n//2}usize])
assert update(partial, data[{n//2}usize..{n}usize]) == {zlib.adler32(src)}u32
assert checksum(data) == {zlib.adler32(src)}u32"""
    if name == "unix_mode":
        mode = rng.randrange(4096)
        want = stat.filemode(mode)[1:].encode()
        return f"""let mut buf = [0u8; 9]
format_mode({mode}u32, mut buf)?
assert parse_mode(buf)? == {mode}u32
let want = {literal(want)}
for j in 0usize..9usize {{ assert buf[j] == want[j] }}"""
    if name == "source_vlq":
        alphabet = b'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/'
        val = rng.randint(-2147483647, 2147483647)
        code = abs(val)*2 + (val < 0)
        wire = bytearray()
        while True:
            wire.append(alphabet[(code & 31) + (32 if code >= 32 else 0)])
            code >>= 5
            if not code:
                break
        call = f"encode({val}i32, mut buf)"
        extra = f"assert decode(buf[0usize..size])? == {val}i32"
    elif name == "intel_hex":
        addr = rng.randrange(65536-n)
        raw = bytes([n, addr >> 8, addr & 255, 0]) + src
        wire = b":" + (raw + bytes([-sum(raw) % 256])).hex().upper().encode()
        call = f"encode({addr}u32, {arg}, mut buf)"
        extra = f"""let mut data = [0u8; {n}]
let (addr, count) = decode(buf[0usize..size], mut data)?
assert addr == {addr}u32 && count == {n}usize
let original = {arg}
for j in 0usize..count {{ assert data[j] == original[j] }}"""
    elif name == "git_object":
        kind = rng.choice([b'blob', b'tree', b'commit', b'tag'])
        wire = kind + b' ' + str(n).encode() + b'\0'
        call = f"header({literal(kind)}, {n}u64, mut buf)"
        extra = f"""let (kind_end, length) = parse_header(buf[0usize..size])?
assert kind_end == {len(kind)}usize && length == {n}u64"""
    elif name == "byte_dump":
        src = src[:16]
        wire = f"{n:08x}  ".encode()+src.hex(" ").ljust(47).encode()+b'  |'+bytes(
            x if 32 <= x <= 126 else 46 for x in src)+b'|'
        call, extra = f"row({n}u32, {literal(src)}, mut buf)", ""
    else:
        text = "".join(rng.choices("az X?~<&>\n\t'\"/@", k=n))
        data = text.encode()
        extra = ""
        if name == "json_pointer":
            wire = data.replace(b'~',b'~0').replace(b'/',b'~1')
            call = f"escape({literal(data)}, mut buf)"
            extra = f"""let mut token = [0u8; {n}]
assert unescape(buf[0usize..size], mut token)? == {n}usize
let orig = {literal(data)}
for j in 0usize..{n}usize {{ assert token[j] == orig[j] }}"""
        elif name == "shell_quote":
            wire = b"'" + data.replace(b"'",b"'\\''") + b"'"
            call = f"quote({literal(data)}, mut buf)"
        elif name == "xml_escape":
            wire = html.escape(text).replace("&#x27;", "&apos;").encode()
            call = f"escape({literal(data)}, mut buf)"
        elif name == "csi_filter":
            wire = data
            colored = b"\x1b[1;32m"+data[:n//2]+b"\x1b[0m"+data[n//2:]
            call = f"strip({literal(colored)}, mut buf)"
        else:
            raise ValueError(name)
    return f"""let mut buf = [0u8; {len(wire)}]
let size = {call}?
let want = {literal(wire)}
assert size == want.len()
for j in 0usize..size {{ assert buf[j] == want[j] }}
{extra}"""


def cases(name):
    rng = random.Random(30417)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in (1, 2, 3, 5, 11, 23, 45):
        checks = oracle(name, n, rng)
        text.extend([f'test "input {n}" {{', checks, '}'])
    return "\n".join(text)


class ToolClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "tools_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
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
