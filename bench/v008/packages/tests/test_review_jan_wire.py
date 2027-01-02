"""Independent Slime consumer of the public Q06 wire package interfaces."""
import base64
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from urllib.parse import quote_from_bytes

ROOT = Path(__file__).resolve().parents[4]


def digits(value, alphabet, length=0):
    result = bytearray()
    while value or len(result) < length:
        value, i = divmod(value, len(alphabet))
        result.append(alphabet[i])
    return bytes(result)


def vectors():
    raw = bytes(4) + bytes(range(255, 248, -1))
    yield "ascii85", raw, base64.a85encode(raw), b"!!!!z"
    alphabet = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:"
    raw = b"\xff\xff\x00\x24\x00"
    wire = b"".join(digits(int.from_bytes(raw[i:i+2], "big"), alphabet,
                           len(raw[i:i+2]) + 1) for i in range(0, len(raw), 2))
    yield "base45", raw, wire, b"ZZZ"
    alphabet = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz"
    raw = b"\0" * 3 + bytes(range(240, 256))
    yield "base58", raw, b"111" + digits(int.from_bytes(raw, "big"), alphabet)[::-1], b"111I"
    block = bytes(range(1, 255))
    yield "cobs", block + b"\0\x09", b"\xff" + block + b"\x01\x02\x09", b"\x03\xff\0"
    labels = [b"A" * 63] * 3 + [b"7" * 61]
    wire = b"".join(bytes([len(label)]) + label for label in labels) + b"\0"
    yield "dns_name", b".".join(labels) + b".", wire, b"\x03a-b\xc0\x00"
    raw = b"\x00:," * 34
    yield "netstring", raw, b"102:" + raw + b",", b"18446744073709551616:,"
    yield "packbits", b"x" * 131 + b"a", b"\x81x\xfex\x00a", b"\x02aa"
    raw = b"\xff/%++*~\x00"
    yield "percent_codec", raw, quote_from_bytes(raw, safe="").encode(), b"%00%0g"
    yield "slip", b"\xdb\xc0\x00", b"\xdb\xdd\xdb\xdc\x00\xc0", b"\xdb\xdc\xc0\xc0"
    text = "\ufeff\ud7ff\U00010000\U0010ffff\ue000"
    yield "utf16le", text.encode(), text.encode("utf-16le"), b"\xff\xdb\x00\x00"


def array(data):
    return "[" + ",".join(f"{byte}u8" for byte in data) + "]"


def program(name, raw, wire, invalid):
    return f"""
test "independent {name} bytes and short destinations" {{
    let payload = {array(raw)}
    let expected = {array(wire)}
    let mut frame = [0u8; {len(wire)}]
    assert encode_{name}(payload, mut frame)? == expected.len()
    for i in 0usize..expected.len() {{ assert frame[i] == expected[i] }}
    let mut result = [0u8; {len(raw)}]
    assert decode_{name}(expected, mut result)? == payload.len()
    for i in 0usize..payload.len() {{ assert result[i] == payload[i] }}
    let mut short_frame = [0u8; {len(wire)-1}]
    assert encode_{name}(payload, mut short_frame).is_err()
    let mut short_result = [0u8; {len(raw)-1}]
    assert decode_{name}(expected, mut short_result).is_err()
    let bad = {array(invalid)}
    assert decode_{name}(bad, mut result).is_err()
}}
"""


class WireReview(unittest.TestCase):
    def test_wire_packages(self):
        with tempfile.TemporaryDirectory() as work:
            path = Path(work).resolve()
            (path / "src").mkdir()
            manifest = ['[package]', 'name = "wire_review"', 'version = "0.1.0"',
                        'edition = "2026"', '[lib]', 'path = "src/lib.slime"', '[dependencies]']
            imports, programs = [], []
            for name, raw, wire, bad in vectors():
                dep = (ROOT / "packages" / name).as_posix()
                manifest.append(f'{name} = {{ path = "{dep}", capabilities = [] }}')
                imports.append(f"use {name}.{{encode_{name}, decode_{name}}}")
                programs.append(program(name, raw, wire, bad))
            (path / "slime.toml").write_text("\n".join(manifest) + "\n")
            (path / "src/lib.slime").write_text("\n".join(imports + programs))
            result = subprocess.run([os.environ.get("SLIME_BIN", ROOT / "target/release/slime"), "test", str(path),
                                     "--offline", "--no-record", "--json"],
                                    text=True, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            self.assertEqual(json.loads(result.stdout)["passed"], 10)


if __name__ == "__main__":
    unittest.main()
