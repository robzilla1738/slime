"""Independent wire examples consumed through each package's public API."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = os.environ.get("SLIME_BIN", ROOT / "target/release/slime")
# (payload, wire bytes, malformed wire bytes)
CASES = {
    "hex_base64": (b"abc", b"616263", b"fg"),
    "cobs": (b"a\0b\0", b"\x02a\x02b\x01", b"\x03a"),
    "slip": (b"a\xc0\xdb", b"a\xdb\xdc\xdb\xdd\xc0", b"\xdb\xc0"),
    "netstring": (b"hello world!", b"12:hello world!,", b"01:a,"),
    "packbits": (b"aaabcc", b"\xfea\x02bcc", b"\x01a"),
    "percent_codec": (b"a+ ~/", b"a%2B%20~%2F", b"%2G"),
    "ascii85": (b"Man is distinguished", b"9jqo^BlbD-BleB1DJ+*+F(f,q", b"uuuuu"),
    "base58": (b"\0\0Hello World", b"11JxF12TrwUP45BMd", b"1OIl"),
    "base45": (b"Hello!!", b"%69 VD92EX0", b":::"),
    "utf16le": ("a🍎".encode(), b"a\0\x3c\xd8\x4e\xdf", b"\0\xdc"),
    "dns_name": (b"www.example.com.", b"\x03www\x07example\x03com\0", b"\xc0\0"),
}


def literal(data):
    return "[" + ", ".join(f"{v}u8" for v in data) + "]"


class ConsumerTests(unittest.TestCase):
    def exercise(self, name):
        plain, wire, bad = CASES[name]
        suffix = "hex" if name == "hex_base64" else name
        encode, decode = f"encode_{suffix}", f"decode_{suffix}"
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "src").mkdir()
            (root / "slime.toml").write_text(f"""[package]
name = "wire_client"
version = "0.1.0"
edition = "0.5"

[dependencies]
{name} = {{ path = "{ROOT / 'packages' / name}" }}
""")
            (root / "src/main.slime").write_text(f"""use {name}.{{{encode}, {decode}}}

test "wire bytes and exact capacities" {{
    let payload = {literal(plain)}
    let expected = {literal(wire)}
    let mut frame = [0u8; {len(wire)}]
    let mut decoded = [0u8; {len(plain)}]
    assert {encode}(payload, mut frame)? == expected.len()
    for i in 0usize..expected.len() {{ assert frame[i] == expected[i] }}
    assert {decode}(expected, mut decoded)? == payload.len()
    for i in 0usize..payload.len() {{ assert decoded[i] == payload[i] }}
    let mut small = [0u8; 1]
    assert {encode}(payload, mut small).is_err()
    assert {decode}(expected, mut small).is_err()
    assert {decode}({literal(bad)}, mut decoded).is_err()
}}
""")
            if name != "hex_base64":
                readme = (ROOT / "packages" / name / "README.md").read_text()
                example = readme.split("```slime\n", 1)[1].split("```", 1)[0]
                main = root / "src/main.slime"
                with main.open("a") as out:
                    out.write(example.removeprefix(f"use {name}.{{{encode}, {decode}}}"))
                    out.write(f"""
test "bounded arbitrary decoder inputs" {{
    let mut input = [0u8; 64]
    let mut out = [0u8; 32]
    let mut state = 7u32
    for i in 0usize..input.len() {{
        state = (state * 25173u32 + 13849u32) % 65536u32
        input[i] = (state >> 8u32).to_u8()
        match {decode}(input[0usize..i], mut out) {{
            .Ok(n) => {{ assert n <= out.len() }},
            .Err(_) => {{}},
        }}
    }}
}}
""")
            result = subprocess.run(
                [SLIME, "test", ".", "--offline", "--no-record", "--json"], cwd=root,
                capture_output=True, text=True, timeout=60,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            report = json.loads(result.stdout)
            expected = 1 if name == "hex_base64" else 3
            self.assertEqual(report["executed"], expected)
            self.assertEqual(report["passed"], expected)

    def test_control(self):
        self.exercise("hex_base64")

    def test_wire_consumers(self):
        for name in sorted(CASES.keys() - {"hex_base64"}):
            with self.subTest(package=name):
                self.exercise(name)


if __name__ == "__main__":
    unittest.main()
