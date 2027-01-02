"""Independent clients written using only the compression package READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "bit_plane": ("encode, decode", """
    let mut planes = [0u8; 8]
    let mut output = [0u8; 8]
    assert encode([255u8,0u8,128u8,0u8,0u8,0u8,0u8,1u8], mut planes)? == 8usize
    assert planes[0usize] == 160u8 && planes[1usize] == 128u8 && planes[7usize] == 129u8
    assert decode(planes, mut output)? == 8usize
    assert output[2usize] == 128u8 && output[7usize] == 1u8"""),
    "block_sort": ("encode, decode", """
    let mut rows = [0usize; 6]
    let mut last = [0u8; 6]
    let mut text = [0u8; 6]
    let row = encode("bababa".as_bytes(), mut last, mut rows)?
    assert row == 3usize
    assert last[2usize] == 98u8 && last[3usize] == 97u8
    assert decode(last, row, mut text, mut rows)? == 6usize
    for i in 0usize..6usize { assert text[i] == 98u8 - (i % 2usize).to_u8() }"""),
    "byte_shuffle": ("encode, decode", """
    let mut shuffled = [0u8; 6]
    let mut data = [0u8; 6]
    assert encode("abcXYZ".as_bytes(), 3usize, mut shuffled)? == 6usize
    assert shuffled[1usize] == 88u8 && shuffled[4usize] == 99u8
    assert decode(shuffled, 3usize, mut data)? == 6usize
    assert data[3usize] == 88u8"""),
    "elias_gamma": ("encode, decode", """
    let mut buf = [255u8; 8]
    let mut values = [0u32; 1]
    assert encode([4294967295u32], mut buf)? == 63usize
    assert buf[0usize] == 0u8 && buf[3usize] == 1u8 && buf[7usize] == 254u8
    assert decode(buf, 63usize, mut values)? == 1usize
    assert values[0usize] == 4294967295u32"""),
    "group_varint": ("encode, decode", """
    let mut wire = [0u8; 11]
    let mut words = [0u32; 4]
    assert encode([16777216u32,65536u32,256u32,0u32], mut wire)? == 11usize
    assert wire[0usize] == 27u8 && wire[4usize] == 1u8 && wire[7usize] == 1u8
    assert decode(wire, mut words)? == 4usize
    assert words[0usize] == 16777216u32 && words[3usize] == 0u32"""),
    "lzss": ("encode, decode", """
    let mut wire = [0u8; 5]
    let mut out = [0u8; 20]
    assert encode("xyxyxyxyxyxyxyxyxyxy".as_bytes(), mut wire)? == 5usize
    assert wire[0usize] == 4u8 && wire[3usize] == 0u8 && wire[4usize] == 47u8
    assert decode(wire, mut out)? == 20usize
    assert out[18usize] == 120u8 && out[19usize] == 121u8"""),
    "pcm_delta": ("encode, decode", """
    let mut wire = [0u8; 7]
    let mut samples = [0i16; 3]
    assert encode([-32767i16,32767i16,32767i16], mut wire)? == 7usize
    assert wire[0usize] == 253u8 && wire[3usize] == 252u8 && wire[6usize] == 0u8
    assert decode(wire, mut samples)? == 3usize
    assert samples[0usize] == -32767i16 && samples[2usize] == 32767i16"""),
    "prefix_block": ("encode, decode", """
    let key = [17u8; 300]
    let mut wire = [0u8; 2]
    let mut out = [0u8; 300]
    assert encode(key, key, mut wire)? == 2usize
    assert wire[0usize] == 1u8 && wire[1usize] == 44u8
    assert decode(wire, key, mut out)? == 300usize
    assert out[299usize] == 17u8"""),
    "rice_codes": ("encode, decode", """
    let mut wire = [255u8; 5]
    let mut out = [0u32; 1]
    assert encode([4294967295u32], 31u32, mut wire)? == 33usize
    assert wire[0usize] == 127u8 && wire[4usize] == 128u8
    assert decode(wire, 31u32, 33usize, mut out)? == 1usize
    assert out[0usize] == 4294967295u32"""),
    "zero_runs": ("encode, decode", """
    let mut wire = [0u8; 4]
    let mut out = [11u8; 509]
    assert encode([0u8; 509], mut wire)? == 4usize
    assert wire[1usize] == 255u8 && wire[3usize] == 254u8
    assert decode(wire, mut out)? == 509usize
    for i in 0usize..509usize { assert out[i] == 0u8 }"""),
}


class TransformDocs(unittest.TestCase):
    def test_external_clients(self):
        for name, (imports, body) in CASES.items():
            with self.subTest(name=name), tempfile.TemporaryDirectory() as folder:
                path = Path(folder)
                (path / "src").mkdir()
                manifest = ['[package]', 'name = "edge_client"', 'version = "0.1.0"',
                            'edition = "2026"', '[lib]', 'path = "src/lib.slime"', '[dependencies]',
                            f'{name} = {{ path = "{ROOT / "packages" / name}", capabilities = [] }}']
                (path / "slime.toml").write_text("\n".join(manifest) + "\n")
                source = f'use {name}.{{{imports}}}\n\ntest "edge" {{\n{body}\n}}\n'
                (path / "src/lib.slime").write_text(source)
                result = subprocess.run([os.environ.get("SLIME_BIN", ROOT / "target/release/slime"),
                                         "test", path, "--offline", "--no-record", "--json"],
                                        text=True, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
                self.assertEqual(json.loads(result.stdout)["passed"], 1)


if __name__ == "__main__":
    unittest.main()
