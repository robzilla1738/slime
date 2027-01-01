"""Independent pixel, PCM and subtitle boundary cases."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/release/slime")).resolve()


class MediaReview(unittest.TestCase):
    def client(self, package, names, body):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            path = Path(tmp)
            (path / "slime.toml").write_text(f"""
[package]
name = "probe"
edition = "0.5"
version = "0.1.0"
[lib]
path = "client.slime"
[dependencies]
{package} = {{ path = "../packages/{package}", capabilities = [] }}
""")
            (path / "client.slime").write_text(f"""
use {package}.{{{names}}}
test "external" {{
    {body}
}}
""")
            run = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                 cwd=tmp, text=True, capture_output=True, timeout=20)
            self.assertEqual(run.returncode, 0, run.stdout + run.stderr)
            result = json.loads(run.stdout)
            self.assertEqual((result["passed"], result["executed"]), (1, 1))

    def test_radius_limit(self):
        self.client("box_blur", "blur", """
    let mut dst = [9u8;5]
    let mut cols = [47u64;2]
    assert blur([0u8,255u8,255u8,0u8],2usize,18446744073709551615usize,mut cols,mut dst)? == 4usize
    for i in 0usize..4usize { assert dst[i] == 128u8 }
    assert dst[4usize] == 9u8
""")

    def test_dual_zero(self):
        self.client("g711_mulaw", "encode,decode", """
    let mut dst = [88i16;4]
    assert decode([127u8,255u8,0u8,128u8],mut dst)? == 4usize
    assert dst[0usize] == 0i16 && dst[1usize] == 0i16
    assert dst[2usize] == -32124i16 && dst[3usize] == 32124i16
    let mut zero = [1u8;1]
    assert encode([0i16],mut zero)? == 1usize && zero[0usize] == 255u8
""")

    def test_nibble_clipping(self):
        self.client("ima_adpcm", "decode", """
    let mut dst = [0i16;2]
    assert decode([0x7fu8],-32768i16,88u8,mut dst)? == 2usize
    assert dst[0usize] == -32768i16 && dst[1usize] == 28668i16
    assert decode([0xffu8],0i16,89u8,mut dst).is_err()
""")

    def test_antidiagonal(self):
        self.client("image_orientation", "orient", """
    let mut dst = [0u8;6]
    assert orient([1u8,2u8,3u8,4u8,5u8,6u8],3usize,1usize,7u8,mut dst)? == 6usize
    let want = [6u8,3u8,5u8,2u8,4u8,1u8]
    for i in 0usize..6usize { assert dst[i] == want[i] }
""")

    def test_single_pixel(self):
        self.client("nv12_planes", "to_nv12,to_i420", """
    let mut dst = [0u8;3]
    let mut plane = [0u8;3]
    assert to_nv12([8u8,0u8,255u8],1usize,1usize,mut dst)? == 3usize
    assert to_i420(dst,1usize,1usize,mut plane)? == 3usize
    assert plane[0usize] == 8u8 && plane[1usize] == 0u8 && plane[2usize] == 255u8
""")

    def test_last_index(self):
        self.client("palette_remap", "indices", """
    let mut dst = [7u8;2]
    let mut palette = [0u8;768]
    palette[765usize] = 254u8
    assert indices([127u8,0u8,0u8,255u8,0u8,0u8],palette,mut dst)? == 2usize
    assert dst[0usize] == 0u8 && dst[1usize] == 255u8
""")

    def test_phase_opposed(self):
        self.client("pcm_crossfade", "mix", """
    let mut samples = [0i16;6]
    assert mix([1i16,2i16,-32768i16,32767i16,0i16,0i16],
               [0i16,0i16,32767i16,-32766i16,3i16,4i16],2usize,mut samples)? == 6usize
    assert samples[0usize] == 1i16 && samples[1usize] == 2i16
    assert samples[2usize] == -1i16 && samples[3usize] == 1i16
    assert samples[4usize] == 3i16 && samples[5usize] == 4i16
""")

    def test_quantized_low_bits(self):
        self.client("rgb565", "pack,unpack", """
    let mut code = [0u16;1]
    let mut dst = [0u8;3]
    assert pack([5u8,3u8,4u8],mut code)? == 1usize && code[0usize] == 2080u16
    assert unpack(code,mut dst)? == 3usize && dst[0usize] == 8u8 && dst[1usize] == 4u8 && dst[2usize] == 0u8
""")

    def test_low_alpha(self):
        self.client("rgba_over", "over", """
    let mut dst = [0u8;4]
    assert over([255u8,0u8,255u8,1u8],[0u8,255u8,255u8,1u8],mut dst)? == 4usize
    assert dst[0usize] == 128u8 && dst[1usize] == 127u8 && dst[2usize] == 255u8 && dst[3usize] == 2u8
""")

    def test_last_millisecond(self):
        self.client("srt_time", "parse,format_range", """
    let text = "99:59:59,998 --> 99:59:59,999"
    let (a,b) = parse(text)?
    assert a == 359999998u64 && b == 359999999u64
    let mut dst = [1u8;29]
    assert format_range(a,b,mut dst)? == 29usize
    for i in 0usize..29usize { assert dst[i] == text.as_bytes()[i] }
    assert format_range(a,b+1u64,mut dst).is_err()
""")


if __name__ == "__main__":
    unittest.main()
