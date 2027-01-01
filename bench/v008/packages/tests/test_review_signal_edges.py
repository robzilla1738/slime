"""External PCM, pulse and edge clients using only public entry points."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/release/slime")).resolve()


class SignalReview(unittest.TestCase):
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

    def test_matrix_wide_dot_and_clamping(self):
        self.client("channel_matrix", "mix", """
    let mut dst = [71i16; 3]
    let coef = [-32768i16,-32768i16,-32768i16,32767i16,32767i16,32767i16]
    assert mix([-32768i16; 3], 3usize, coef, mut dst)? == 2usize
    assert dst[0usize] == 32767i16 && dst[1usize] == -32768i16 && dst[2usize] == 71i16
    assert mix([0i16; 4], 3usize, coef, mut dst).is_err()
""")

    def test_saturated_history(self):
        self.client("dc_block", "remove", """
    let mut dst = [0i16; 4]
    assert remove([32767i16,-32768i16,-32768i16,-32768i16], 16384u32, mut dst)? == 4usize
    assert dst[1usize] == -32768i16 && dst[2usize] == -16384i16 && dst[3usize] == -8192i16
    assert remove([1i16], 32768u32, mut dst).is_err()
""")

    def test_side_extrema(self):
        self.client("mid_side", "split, join", """
    let mut m = [0i16; 2]
    let mut s = [0i32; 2]
    assert split([32767i16,-32768i16],[-32768i16,32767i16],mut m,mut s)? == 2usize
    assert m[0usize] == -1i16 && m[1usize] == -1i16
    assert s[0usize] == 65535i32 && s[1usize] == -65535i32
    let mut a = [0i16; 2]
    let mut b = [0i16; 2]
    assert join(m,s,mut a,mut b)? == 2usize
    assert a[0usize] == 32767i16 && b[0usize] == -32768i16
    assert join(m,[0i32,2147483647i32],mut a,mut b).is_err()
""")

    def test_pcm_atomic(self):
        self.client("pcm24le", "pack, unpack", """
    let mut dst = [79u8; 7]
    assert pack([9i32,-8388609i32],mut dst).is_err()
    for i in 0usize..dst.len() { assert dst[i] == 79u8 }
    assert pack([-8388608i32,8388607i32],mut dst)? == 6usize
    let bytes = [0u8,0u8,128u8,255u8,255u8,127u8,79u8]
    for i in 0usize..dst.len() { assert dst[i] == bytes[i] }
    let mut out = [0i32; 3]
    assert unpack(dst,mut out).is_err()
""")

    def test_pyramid_unpaired_levels(self):
        self.client("peak_pyramid", "build", """
    let mut dst = [91i16; 23]
    assert build([-4i16,1i16,5i16,6i16,-8i16],mut dst)? == 22usize
    let want = [-4i16,1i16,5i16,6i16,-8i16,-8i16,-4i16,6i16,-8i16,-8i16,-8i16,6i16,91i16]
    for i in 0usize..want.len() { assert dst[10usize+i] == want[i] }
""")

    def test_reversed_durations(self):
        self.client("pulse_distance", "decode", """
    let mut dst = [0u8; 1]
    let trace = [3u32,4u32,5u32,6u32,3u32,8u32,5u32,2u32,4u32,2u32,4u32,2u32,4u32,8u32,4u32,2u32]
    assert decode(trace,4u32,7u32,3u32,1u32,mut dst)? == 1usize
    assert dst[0usize] == 157u8
    assert decode(trace,4u32,7u32,3u32,2u32,mut dst).is_err()
""")

    def test_nonzero_initial_state(self):
        self.client("sample_debounce", "clean", """
    let mut dst = [40u8; 9]
    assert clean([0u8,0u8,1u8,0u8,0u8,0u8,1u8,1u8],3usize,1u8,mut dst)? == 8usize
    let want = [1u8,1u8,1u8,1u8,1u8,0u8,0u8,0u8,40u8]
    for i in 0usize..dst.len() { assert dst[i] == want[i] }
    assert clean([1u8,2u8],1usize,1u8,mut dst).is_err()
""")

    def test_high_rate(self):
        self.client("sample_rate", "resample", """
    let mut dst = [91i16; 5]
    assert resample([-32768i16,32767i16,0i16],2000000000u32,3000000000u32,mut dst)? == 4usize
    let want = [-32768i16,10922i16,21844i16,0i16,91i16]
    for i in 0usize..dst.len() { assert dst[i] == want[i] }
""")

    def test_extreme_gate(self):
        self.client("silence_gate", "gate", """
    let mut dst = [0i16; 7]
    assert gate([32767i16,-32768i16,3i16,-32768i16,2i16,1i16,4i16],32768u32,2usize,mut dst)? == 7usize
    let want = [0i16,-32768i16,3i16,-32768i16,2i16,1i16,0i16]
    for i in 0usize..dst.len() { assert dst[i] == want[i] }
""")

    def test_trigger_consumes_suppressed_arm(self):
        self.client("wave_trigger", "edges", """
    let mut dst = [90usize; 3]
    let signal = [7i16,-2i16,4i16,-2i16,4i16,5i16,6i16,-2i16,4i16]
    assert edges(signal,-2i16,4i16,3usize,mut dst)? == 2usize
    assert dst[0usize] == 2usize && dst[1usize] == 8usize && dst[2usize] == 90usize
""")


if __name__ == "__main__":
    unittest.main()
