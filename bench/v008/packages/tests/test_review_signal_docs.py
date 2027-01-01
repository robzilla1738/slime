"""Independent clients written using only the signal package READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "channel_matrix": ("mix", """
    let mut out = [0i16; 4]
    let frames = [24000i16,20000i16,1i16,-3i16]
    let coeff = [32767i16,32767i16,-16384i16,16384i16]
    assert mix(frames, 2usize, coeff, mut out)? == 4usize
    assert out[0usize] == 32767i16 && out[1usize] == -2000i16
    assert out[2usize] == -1i16 && out[3usize] == -2i16"""),
    "dc_block": ("remove", """
    let mut out = [0i16; 5]
    assert remove([-17i16,-17i16,-17i16,0i16,0i16], 16384u32, mut out)? == 5usize
    assert out[0usize] == -17i16 && out[1usize] == -8i16
    assert out[2usize] == -4i16 && out[3usize] == 15i16 && out[4usize] == 7i16"""),
    "mid_side": ("split, join", """
    let lo = -32767i16 - 1i16
    let mut m = [0i16; 2]
    let mut s = [0i32; 2]
    assert split([lo,32767i16], [32767i16,lo], mut m, mut s)? == 2usize
    assert m[0usize] == -1i16 && m[1usize] == -1i16
    assert s[0usize] == -65535i32 && s[1usize] == 65535i32
    let mut a = [0i16; 2]
    let mut b = [0i16; 2]
    assert join(m, s, mut a, mut b)? == 2usize
    assert a[0usize] == lo && b[1usize] == lo && a[1usize] == 32767i16"""),
    "pcm24le": ("pack, unpack", """
    let mut wire = [23u8; 6]
    assert pack([77i32,8388608i32], mut wire).is_err()
    for i in 0usize..6usize { assert wire[i] == 23u8 }
    assert pack([-8388608i32,8388607i32], mut wire)? == 6usize
    assert wire[2usize] == 128u8 && wire[5usize] == 127u8
    let mut out = [0i32; 2]
    assert unpack(wire, mut out)? == 2usize
    assert out[0usize] == -8388608i32 && out[1usize] == 8388607i32"""),
    "peak_pyramid": ("build", """
    let mut out = [0i16; 22]
    assert build([9i16,0i16,-5i16,7i16,42i16], mut out)? == 22usize
    assert out[14usize] == 42i16 && out[15usize] == 42i16
    assert out[16usize] == -5i16 && out[17usize] == 9i16
    assert out[20usize] == -5i16 && out[21usize] == 42i16"""),
    "pulse_distance": ("decode", """
    let mut out = [0u8; 1]
    let trace = [4u32,5u32,6u32,11u32,5u32,3u32,5u32,9u32,
                 6u32,5u32,5u32,10u32,4u32,4u32,4u32,11u32]
    assert decode(trace, 5u32, 4u32, 10u32, 1u32, mut out)? == 1usize
    assert out[0usize] == 85u8
    assert decode(trace, 5u32, 4u32, 10u32, 3u32, mut out).is_err()"""),
    "sample_debounce": ("clean", """
    let mut out = [0u8; 8]
    let input = [0u8,1u8,0u8,0u8,0u8,1u8,1u8,1u8]
    assert clean(input, 3usize, 1u8, mut out)? == 8usize
    assert out[3usize] == 1u8 && out[4usize] == 0u8
    assert out[6usize] == 0u8 && out[7usize] == 1u8"""),
    "sample_rate": ("resample", """
    let mut out = [0i16; 4]
    assert resample([9i16,-7i16,5i16], 2u32, 3u32, mut out)? == 4usize
    assert out[0usize] == 9i16 && out[1usize] == -1i16
    assert out[2usize] == -3i16 && out[3usize] == 5i16"""),
    "silence_gate": ("gate", """
    let mut out = [0i16; 6]
    let lo = -32767i16 - 1i16
    assert gate([32767i16,lo,lo,1i16,2i16,3i16], 32768u32, 2usize, mut out)? == 6usize
    assert out[0usize] == 0i16 && out[1usize] == lo
    assert out[4usize] == 2i16 && out[5usize] == 0i16"""),
    "wave_trigger": ("edges", """
    let mut out = [0usize; 2]
    let input = [7i16,-2i16,5i16,-2i16,5i16,6i16,5i16,-2i16,5i16]
    assert edges(input, -2i16, 5i16, 3usize, mut out)? == 2usize
    assert out[0usize] == 2usize && out[1usize] == 8usize"""),
}


class SignalDocs(unittest.TestCase):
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
