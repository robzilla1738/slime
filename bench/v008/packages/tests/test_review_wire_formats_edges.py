"""Independent external clients exercising wire boundaries and invalid records."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]


def literal(values, kind="u8"):
    return "[" + ", ".join(f"{x}{kind}" for x in values) + "]"


def cases():
    yield "ebml_vint", [0, (1 << 56) - 2], bytes.fromhex("80 01 ff ff ff ff ff ff fe"), "u64", "", [
        bytes([(1 << (9 - n)) - 1]) + b"\xff" * (n - 1) for n in range(1, 9)
    ] + [b"\0", b"\x01" + b"\0" * 6], [[(1 << 56) - 1]], [
        (bytes.fromhex("01 00 00 00 00 00 00 05"), [5])
    ]
    yield "midi_vlq", [16383, 16384, 268435455], bytes.fromhex("ff 7f 81 80 00 ff ff ff 7f"), "u32", "", [
        b"\x80\x01", b"\x81\x80\x80\x80\x00", b"\x81"
    ], [[268435456]], []
    invalid = [bytes.fromhex(s) for s in ("ed a0 80", "f4 90 80 80", "c1 bf", "f0 80 80 80")]
    text = "\0\ud7ff\ue000\U0010ffff"
    yield "modified_utf8", text.encode(), bytes.fromhex("c0 80 ed 9f bf ee 80 80 ed af bf ed bf bf"), "u8", "", [
        b"\0", b"\xf4\x8f\xbf\xbf", b"\xed\xb0\x80", b"\xed\xa0\x80A", *invalid
    ], invalid, []
    units = "\ufeff" + text
    for endian, mode in (("le", "true"), ("be", "false")):
        yield "utf32", units.encode(), units.encode("utf-32-" + endian), "u8", mode + ", ", [
            n.to_bytes(4, "little" if endian == "le" else "big") for n in (0xdfff, 0x110000, 0xffffffff)
        ] + [b"\0\0\0"], invalid, []
    yield "tbcd", b"a*#bc", bytes.fromhex("ac db fe"), "u8", "", [
        b"\xff", b"\x0f", b"\xf1\x02"
    ], [b"2Z", b"+"], []
    yield "z85", b"\xff" * 4, b"%nSc0", "u8", "", [
        b"%nSc1", b"0000 ", b"0000", b"#####"
    ], [b"abc"], []
    yield "pbm_row", [1] + [0] * 7 + [1], b"\x80\x80", "u8", "", [
        b"\x80"
    ], [[0, 2]], [(b"\x80\xff", [1] + [0] * 7 + [1])]
    yield "pcx_rle", b"\xc0" * 64 + b"\xbf", bytes.fromhex("ff c0 c1 c0 bf"), "u8", "", [
        b"\xc0\xff", b"\xc1", b"\xffX\xffY"
    ], [], []
    yield "quoted_printable", b"X" * 74 + b"\t= \0", b"X" * 74 + b"=\r\n=09=3D=20=00", "u8", "", [
        b"=\n", b"=\r", b"=0\r\n", b"ab\rc", b"ab\nc", b"\x7f"
    ], [], [(b"a\t  \r\nb \tc =\r\nd\t", b"a\r\nb \tc d"), (b"=ff=09", b"\xff\t")]
    row = [0, 255, 253, 0, 100, 16, 205, 35, 42]
    prior = [255, 0, 10, 251, 7, 39, 1, 255, 250]
    filtered = []
    for i, value in enumerate(row):
        a = row[i - 3] if i >= 3 else 0
        b = prior[i]
        c = prior[i - 3] if i >= 3 else 0
        choice = min((a, b, c), key=lambda item: abs(a + b - c - item))
        filtered.append((value - choice) % 256)
    yield "png_filter", row, filtered, "u8", literal(prior) + ", 3usize, 4u8, ", [b"\0\0"], [b"\0"], []


def program(name, raw, wire, kind, args, bad_wire, bad_raw, alternates):
    checks = [f"use {name}.{{encode, decode}}", 'test "independent edge vectors" {']
    for i, (payload, expected) in enumerate([(raw, wire), *[(b, a) for a, b in alternates]]):
        n, m = len(payload), len(expected)
        checks += [f"let plain{i} = {literal(payload, kind)}", f"let wire{i} = {literal(expected)}",
                   f"let mut data{i} = [0{kind}; {n}]",
                   f"assert decode(wire{i}, {args}mut data{i})? == {n}usize",
                   f"for j in 0usize..{n}usize {{ assert data{i}[j] == plain{i}[j] }}"]
    checks += [f"let mut packed = [0u8; {len(wire)}]",
               f"assert encode(plain0, {args}mut packed)? == {len(wire)}usize",
               f"for j in 0usize..{len(wire)}usize {{ assert packed[j] == wire0[j] }}",
               f"let mut short = [0u8; {len(wire) - 1}]",
               f"assert encode(plain0, {args}mut short).is_err()"]
    for packet in bad_wire:
        checks.append(f"assert decode({literal(packet)}, {args}mut data0).is_err()")
    for packet in bad_raw:
        checks.append(f"assert encode({literal(packet, kind)}, {args}mut packed).is_err()")
    return "\n".join(checks + ["}", ""])


class WireEdges(unittest.TestCase):
    def test_consumers(self):
        for case in cases():
            name = case[0]
            with self.subTest(name=name, args=case[4]), tempfile.TemporaryDirectory() as folder:
                path = Path(folder)
                (path / "src").mkdir()
                manifest = ['[package]', 'name = "edge_client"', 'version = "0.1.0"',
                            'edition = "2026"', '[lib]', 'path = "src/lib.slime"', '[dependencies]',
                            f'{name} = {{ path = "{ROOT / "packages" / name}", capabilities = [] }}']
                (path / "slime.toml").write_text("\n".join(manifest) + "\n")
                src = program(*case)
                (path / "src/lib.slime").write_text(src)
                result = subprocess.run([os.environ.get("SLIME_BIN", ROOT / "target/release/slime"),
                                         "test", path, "--offline", "--no-record", "--json"],
                                        text=True, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
                self.assertEqual(json.loads(result.stdout)["passed"], 1)


if __name__ == "__main__":
    unittest.main()
