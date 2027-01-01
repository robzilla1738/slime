"""Independent offline consumer probes for the ten wire-format libraries."""

import base64
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from urllib.parse import quote_from_bytes

ROOT = Path(__file__).resolve().parents[4]
DNS_LABELS = [b"A" * 63, b"B" * 63, b"0" * 63, b"z" * 61]
UTF = "\ufeff\u0800\uffff\U0010ffff"
ASCII85_BYTES = bytes(4) + bytes([255]) * 4 + b"\x00\x80"
COMPONENT = b"\x00a~+/ %\xff"

# Independent expected wire bytes and malformed inputs. Base45 includes space
# as a significant symbol, the largest word and a final single byte.
VECTORS = {
    "ascii85": (ASCII85_BYTES, base64.a85encode(ASCII85_BYTES), [b"!!!!z", b"s8W-\"", b"z!"]),
    "base45": (b"\x00\x24\xff\xff\xff", b" 00FGWU5", [b"GGW", b"V5", b" 00 "]),
    "base58": (bytes(3) + bytes([255]) * 6, b"1113CUsUpv9t", [b"11I", b"11l", b"11O", b"110"]),
    "cobs": (b"3" * 254 + b"\x00A", b"\xff" + b"3" * 254 + b"\x01\x02A", [b"\x02\0", b"\xff" + b"x" * 253]),
    "dns_name": (
        b".".join(DNS_LABELS) + b".",
        b"".join(bytes([len(label)]) + label for label in DNS_LABELS) + b"\0",
        [b"\x01x\xc0\0", b"\x02x-\0", b"\x40" + b"x" * 64 + b"\0"],
    ),
    "netstring": (b"\0,9:,,", b"6:\0,9:,,,", [b"18446744073709551616:,", b"0:,0:,", b"01:x,"]),
    "packbits": (bytes(range(128)) + b"zzz", b"\x7f" + bytes(range(128)) + b"\xfez", [b"\x80\xff", b"\x01x"]),
    "percent_codec": (COMPONENT, quote_from_bytes(COMPONENT, safe="").encode(), [b"a%ff%0", b"%+0", b"%%0"]),
    "slip": (b"\xdb\xc0\0\xdb", b"\xdb\xdd\xdb\xdc\0\xdb\xdd\xc0", [b"\xdb\xc0", b"\xdb\xdb\xc0", b"\xc0\xc0"]),
    "utf16le": (UTF.encode(), UTF.encode("utf-16le"), [b"\x00\xdc", b"\x00\xd8\x01\xd8", b"\x00\xd8\x00"]),
}


def literal(data):
    return "[" + ", ".join(f"{n}u8" for n in data) + "]"


def case(name, data, wire, invalid):
    rejects = "\n".join(
        f"    assert decode_{name}({literal(bad)}, mut scratch).is_err()" for bad in invalid
    )
    return f'''
test "{name} independent edges" {{
    let input = {literal(data)}
    let expected = {literal(wire)}
    let mut out = [165u8; {len(wire)}]
    let mut restored = [165u8; {len(data)}]
    assert encode_{name}(input, mut out)? == expected.len()
    assert decode_{name}(expected, mut restored)? == input.len()
    for i in 0usize..input.len() {{ assert restored[i] == input[i] }}
    for i in 0usize..expected.len() {{ assert out[i] == expected[i] }}
    let mut short_wire = [0u8; {len(wire) - 1}]
    let mut short_data = [0u8; {len(data) - 1}]
    assert encode_{name}(input, mut short_wire).is_err()
    assert decode_{name}(expected, mut short_data).is_err()
    let mut scratch = [0u8; 512]
{rejects}
}}
'''


class WireConsumerTests(unittest.TestCase):
    def test_independent_wire_vectors_and_rejections(self):
        exe = "slime.exe" if os.name == "nt" else "slime"
        slime = Path(os.environ.get("SLIME_BIN", ROOT / "target/release" / exe)).resolve()
        with tempfile.TemporaryDirectory() as tmp:
            app = Path(tmp)
            (app / "src").mkdir()
            deps = "".join(
                f'{name} = {{ path = "{(ROOT / "packages" / name).as_posix()}" }}\n' for name in VECTORS
            )
            (app / "slime.toml").write_text(
                '[package]\nname = "wire_review"\nversion = "0.1.0"\nedition = "0.5"\n'
                '[lib]\npath = "src/lib.slime"\n[dependencies]\n' + deps, encoding="utf-8"
            )
            imports = "".join(f"use {name}.{{encode_{name}, decode_{name}}}\n" for name in VECTORS)
            cases = "".join(case(name, *vector) for name, vector in VECTORS.items())
            (app / "src/lib.slime").write_text(imports + cases, encoding="utf-8")
            result = subprocess.run(
                [slime, "test", ".", "--offline", "--no-record"], cwd=app,
                capture_output=True, text=True, timeout=90,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            for name in VECTORS:
                self.assertIn(f"{name} independent edges ... ok", result.stdout, result.stdout)


if __name__ == "__main__":
    unittest.main()
