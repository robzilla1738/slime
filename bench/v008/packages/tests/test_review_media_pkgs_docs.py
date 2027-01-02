"""Independent clients written using only the media package READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "box_blur": ("blur", """
    let mut sums = [4u64; 2]
    let mut out = [0u8; 4]
    assert blur([255u8, 0u8, 0u8, 255u8], 2usize, 4294967295usize, mut sums, mut out)? == 4usize
    for i in 0usize..4usize { assert out[i] == 128u8 }
    """),
    "g711_mulaw": ("decode", """
    let mut out = [123i16; 2]
    assert decode([127u8,255u8], mut out)? == 2usize
    assert out[0usize] == 0i16 && out[1usize] == 0i16
    """),
    "ima_adpcm": ("decode", """
    let mut out = [23i16; 2]
    assert decode([119u8], 32766i16, 89u8, mut out).is_err()
    assert out[0usize] == 23i16
    assert decode([119u8], 32766i16, 88u8, mut out)? == 2usize
    assert out[0usize] == 32767i16 && out[1usize] == 32767i16
    """),
    "image_orientation": ("orient", """
    let mut out = [0u8; 6]
    assert orient([1u8,2u8,3u8,4u8,5u8,6u8],1usize,2usize,7u8,mut out)? == 6usize
    assert out[0usize] == 5u8 && out[1usize] == 6u8 && out[4usize] == 1u8
    """),
    "nv12_planes": ("to_i420", """
    let mut out = [0u8; 7]
    assert to_i420([1u8,2u8,3u8,4u8,5u8,6u8,7u8],1usize,3usize,mut out)? == 7usize
    assert out[4usize] == 6u8 && out[5usize] == 5u8
    """),
    "palette_remap": ("indices", """
    let mut out = [9u8; 1]
    assert indices([127u8; 3],[254u8,254u8,254u8,0u8,0u8,0u8],mut out)? == 1usize
    assert out[0usize] == 0u8
    """),
    "pcm_crossfade": ("mix", """
    let mut out = [0i16; 6]
    assert mix([-1i16; 6],[-2i16; 6],2usize,mut out)? == 6usize
    assert out[0usize] == -1i16 && out[2usize] == -2i16 && out[5usize] == -2i16
    """),
    "rgb565": ("unpack", """
    let mut out = [0u8; 3]
    assert unpack([0xf81fu16],mut out)? == 3usize
    assert out[0usize] == 255u8 && out[1usize] == 0u8 && out[2usize] == 255u8
    """),
    "rgba_over": ("over", """
    let mut out = [7u8; 4]
    assert over([99u8,10u8,20u8,0u8],[9u8,99u8,19u8,0u8],mut out)? == 4usize
    for i in 0usize..4usize { assert out[i] == 0u8 }
    """),
    "srt_time": ("parse", """
    let (a,b) = parse("99:59:59,998 --> 99:59:59,999")?
    assert a == 359999998u64 && b == 359999999u64
    assert parse("99:59:59,999 --> 99:59:59,999").is_err()
    """),
}
class MediaDocs(unittest.TestCase):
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
