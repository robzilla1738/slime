"""External clients derived only from the wire-format package READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/release/slime")).resolve()


def array(xs, ty="u8"):
    return "[" + ", ".join(f"{x}{ty}" for x in xs) + "]"


def call(op, data, opts, out):
    return f"{op}({data}, {opts}mut {out})"


def check_case(plain, packed, ty="u8", opts="", malformed=(), *, alternate=None):
    # Require exact-fit output and reject an encoder destination one element short.
    p = array(plain, ty)
    wire = array(packed if alternate is None else alternate)
    n, m = len(plain), len(packed)
    lines = [f"""
        let plain = {p}
        let packed = {array(packed)}
        let mut encoded = [99u8; {m}]
        let mut decoded = [99{ty}; {n}]
        assert({call('encode', 'plain', opts, 'encoded')}.unwrap() == {m}usize)
        for i in 0usize..{m}usize {{ assert(packed[i] == encoded[i]) }}
        assert({call('decode', wire, opts, 'decoded')}.unwrap() == {n}usize)
        for i in 0usize..{n}usize {{ assert(plain[i] == decoded[i]) }}
    """]
    if m > 1:
        lines += [f"let mut tiny = [0u8; {m-1}]",
                  f"assert({call('encode', 'plain', opts, 'tiny')}.is_err())"]
    for bad in malformed:
        lines.append(f"assert({call('decode', array(bad), opts, 'decoded')}.is_err())")
    return "\n".join(lines)


class WireDocsReview(unittest.TestCase):
    def client(self, lib, *cases):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            work = Path(tmp)
            (work / "slime.toml").write_text(f"""
[package]
name = "review_wire"
version = "0.1.0"
edition = "0.5"

[dependencies]
{lib} = {{ path = "../packages/{lib}", capabilities = [] }}

[lib]
path = "lib.slime"
""")
            source = f"use {lib}.{{encode, decode}}\n"
            for i, case in enumerate(cases):
                source += f'test "wire case {i}" {{\n{case}\n}}\n'
            (work / "lib.slime").write_text(source)
            run = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                 cwd=work, capture_output=True, text=True, timeout=15)
            self.assertEqual(run.returncode, 0, run.stderr + run.stdout)
            report = json.loads(run.stdout)
            self.assertEqual((report["executed"], report["passed"]), (len(cases), len(cases)))

    def test_ebml_marker_boundaries_and_padded_zero(self):
        self.client("ebml_vint", check_case(
            [0, 16382, 16383, 2**56-2], [128, 127, 254, 32, 63, 255, 1] + [255]*6 + [254],
            "u64", malformed=[[0], [255], [127,255], [1]+[255]*7, [2,0,0]]),
            check_case([0], [128], "u64", alternate=[1]+[0]*7),
            "let mut buf = [0u8; 9]\nassert(encode([72057594037927935u64], mut buf).is_err())")

    def test_four_group_limit(self):
        self.client("midi_vlq", check_case(
            [127, 16383, 16384, 268435455], [127, 255,127, 129,128,0, 255,255,255,127],
            "u32", malformed=[[128,1], [129,128], [129,128,128,128,0]]),
            "let mut buf = [0u8; 5]\nassert(encode([268435456u32], mut buf).is_err())")

    def test_modified_nul_and_max_scalar(self):
        self.client("modified_utf8", check_case(
            b"\x00\xf4\x8f\xbf\xbf", bytes.fromhex("c080 edafbf edbfbf"),
            malformed=[[0], [192,129], [237,160,128], [237,176,128], [240,144,128,128]]))

    def test_partial_last_pbm_byte(self):
        self.client("pbm_row", check_case(
            [1,0,1,0,1,0,1,0,0,1], [170,64], alternate=[170,127], malformed=[[170]]),
            "let mut buf = [0u8; 1]\nassert(encode([2u8], mut buf).is_err())")

    def test_literal_escape_and_split_pcx_run(self):
        self.client("pcx_rle", check_case(
            [191] + [192]*64 + [255], [191,255,192,193,192,193,255],
            malformed=[[192,1], [250], [255,1,212,2]]))

    def test_png_paeth_ties_and_average_carry(self):
        row = [0,255,2,130,65,254,0,128]
        prev = [253,127,1,255,0,251,22,1]
        cases = []
        for mode in range(5):
            packed = []
            for i, val in enumerate(row):
                a = row[i-3] if i >= 3 else 0
                b = prev[i]
                c = prev[i-3] if i >= 3 else 0
                paeth = min((a,b,c), key=lambda x: abs(a+b-c-x))
                packed.append((val - (0,a,b,(a+b)//2,paeth)[mode]) % 256)
            cases.append(check_case(row, packed, opts=f"{array(prev)}, 3usize, {mode}u8, "))
        self.client("png_filter", *cases)

    def test_encoded_whitespace_and_transport_breaks(self):
        self.client("quoted_printable", check_case(
            b"A"*74+b" =\t\x00", b"A"*74+b"=\r\n=20=3D=09=00",
            malformed=[b"\n", b"\r", b"=X0", b"=\rX", b"=A", b"\x7f"]),
            check_case(b"A\r\nB C", b"A=0D=0AB=20C", alternate=b"A \t\r\nB=20=\r\nC \t"))

    def test_tbcd_filler_cannot_be_internal(self):
        self.client("tbcd", check_case(
            b"9*#abc0", [169,203,237,240], malformed=[[15], [255], [241,32]]))

    def test_utf32_order_and_surrogate_hole(self):
        text = "\ufeff\x00\ud7ff\ue000\U0010ffff"
        self.client("utf32", *(check_case(
            text.encode(), text.encode("utf-32-" + order), opts=flag + ", ",
            malformed=[b"\0\0\0", (0xd800).to_bytes(4, endian), (0x110000).to_bytes(4, endian)])
            for order, flag, endian in [("le","true","little"), ("be","false","big")]))

    def test_z85_last_representable_block(self):
        self.client("z85", check_case(
            b"\xff"*4 + b"\x00"*4, b"%nSc000000",
            malformed=[b"%nSc1", b"0000", b"0000 ", b"#####"]))


if __name__ == "__main__":
    unittest.main()
