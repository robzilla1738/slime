"""Independent downstream clients using the public developer package docs."""
import json
import os
from pathlib import Path
import stat
import subprocess
import tempfile
import unittest
import zlib

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/release/slime")).resolve()


def values(data):
    return "[" + ",".join(f"{b}u8" for b in data) + "]"


def check_bytes(operation, expected):
    checks = "\n".join(f"assert out[{i}usize] == {b}u8" for i, b in enumerate(expected))
    return f"""
        let mut out = [244u8; {len(expected)+1}]
        assert {operation}? == {len(expected)}usize
        {checks}
        assert out[{len(expected)}usize] == 244u8
    """


class DevtoolsEdgeReview(unittest.TestCase):
    def client(self, lib, names, test):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            work = Path(tmp)
            (work / "slime.toml").write_text(f"""
[package]
name = "review_devtools"
version = "0.1.0"
edition = "0.5"
[dependencies]
{lib} = {{ path = "../packages/{lib}", capabilities = [] }}
[lib]
path = "lib.slime"
""")
            (work / "lib.slime").write_text(f'use {lib}.{{{names}}}\ntest "boundary" {{\n{test}\n}}\n')
            result = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                    cwd=work, text=True, capture_output=True, timeout=20)
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            report = json.loads(result.stdout)
            self.assertEqual((report["executed"], report["passed"]), (1, 1))

    def test_adler_rollover(self):
        expected = zlib.adler32(b"\xff" * 5553)
        self.client("adler32", "checksum, update", f"""
            let data = [255u8; 5553]
            let first = checksum(data[0usize..5551usize])
            assert checksum(data) == {expected}u32
            assert update(first, data[5551usize..5553usize]) == {expected}u32
            assert update(first, data[0usize..0usize]) == first
        """)

    def test_byte_dump(self):
        data = bytes([0, 31, 32, 33, 124, 126, 127, 128, 255])
        want = ("ffffffff  " + data.hex(" ").ljust(47) + "  |.. !|~...|").encode()
        self.client("byte_dump", "row", check_bytes(f"row(4294967295u32,{values(data)},mut out)", want)
                    + "assert row(0u32, [3u8;17], mut out).is_err()")

    def test_csi(self):
        data = b"a\x1b[?25h\x1b[1:2;3 $p\x1bX\x1b[mb"
        self.client("csi_filter", "strip", check_bytes(f"strip({values(data)},mut out)", b"a\x1bXb") + """
            assert strip([27u8,91u8,32u8,49u8,65u8], mut out).is_err()
            assert strip([27u8,91u8,48u8,59u8], mut out).is_err()
        """)

    def test_git_object(self):
        expected = b"tag 18446744073709551615\0"
        self.client("git_object", "header, parse_header",
                    check_bytes('header("tag".as_bytes(),18446744073709551615u64,mut out)', expected) + f"""
            let (kind, count) = parse_header({values(expected)})?
            assert kind == 3usize && count == 18446744073709551615u64
            assert parse_header({values(b'tag 18446744073709551616'+bytes([0]))}).is_err()
            assert parse_header({values(b'blob 00'+bytes([0]))}).is_err()
            assert parse_header(out).is_err()
        """)

    def test_intel_last_address(self):
        record = b":01FFFF00AA57"
        self.client("intel_hex", "encode, decode",
                    check_bytes("encode(65535u32,[170u8],mut out)", record) + f"""
            let mut dst = [0u8; 2]
            let (address, count) = decode({values(record.lower())}, mut dst)?
            assert address == 65535u32 && count == 1usize && dst[0usize] == 170u8
            assert encode(65535u32, [170u8, 0u8], mut out).is_err()
            assert decode(":02FFFF00AA0056".as_bytes(), mut dst).is_err()
            assert decode(":01FFFF00AA58".as_bytes(), mut dst).is_err()
        """)

    def test_json_pointer(self):
        data = b"~01~1\0"
        self.client("json_pointer", "escape, unescape",
                    check_bytes(f"unescape({values(data)},mut out)", b"~1/\0") + """
            assert unescape("~2".as_bytes(),mut out).is_err()
            assert escape("~~~".as_bytes(),mut out).is_err()
        """)

    def test_quote(self):
        data = b"'\n'\xff'"
        want = b"'" + data.replace(b"'", b"'\\''") + b"'"
        self.client("shell_quote", "quote", check_bytes(f"quote({values(data)},mut out)", want)
                    + "assert quote([97u8, 0u8], mut out).is_err()")

    def test_vlq(self):
        self.client("source_vlq", "encode, decode", """
            let mut buf = [0u8; 7]
            let min = -2147483648i32
            assert encode(min, mut buf)? == 1usize && buf[0usize] == 66u8
            assert decode("B".as_bytes())? == min
            assert decode("+/////D".as_bytes())? == 2147483647i32
            assert decode("//////D".as_bytes())? == -2147483647i32
            assert decode("ggggggE".as_bytes()).is_err()
            assert decode("hA".as_bytes()).is_err()
            assert decode("BB".as_bytes()).is_err()
        """)

    def test_unix_mode(self):
        mode = 0o7615
        want = stat.filemode(mode)[1:].encode()
        self.client("unix_mode", "format_mode, parse_mode",
                    check_bytes(f"format_mode({mode}u32,mut out)", want) + f"""
            assert parse_mode({values(want)})? == {mode}u32
            assert parse_mode(out).is_err()
            assert parse_mode("--T--S--S".as_bytes()).is_err()
            assert format_mode(4096u32,mut out).is_err()
        """)

    def test_xml(self):
        data = "è&<>\"'&gt;".encode()
        expected = "è&amp;&lt;&gt;&quot;&apos;&amp;gt;".encode()
        self.client("xml_escape", "escape", check_bytes(f"escape({values(data)},mut out)", expected)
                    + "let mut short = [0u8; 3]\nassert escape([62u8], mut short).is_err()")


if __name__ == "__main__":
    unittest.main()
