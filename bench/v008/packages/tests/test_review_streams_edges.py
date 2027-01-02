"""Independent boundary cases for event, signal and sliding window packages."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/release/slime")).resolve()


class StreamReview(unittest.TestCase):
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

    def test_barrier_fill(self):
        self.client("barrier_fill", "fill_depth", """
    let mut a = [2u32;4]
    assert fill_depth([4294967295u32,0u32,0u32,4294967295u32],mut a)? == 4usize
    assert a[0usize] == 0u32 && a[1usize] == 4294967295u32 && a[2usize] == a[1usize]
""")

    def test_delta_zigzag(self):
        self.client("delta_zigzag", "encode,decode", """
    let mut a = [1u64;2]
    assert encode([-2147483648i32,2147483647i32],mut a)? == 2usize
    assert a[0usize] == 4294967295u64 && a[1usize] == 8589934590u64
    let mut b = [9i32;2]
    assert decode([2u64,4294967294u64],mut b).is_err() && b[0usize] == 9i32
""")

    def test_event_dedup(self):
        self.client("event_dedup", "distinct", """
    let mut a = [9usize;3]
    let top = 18446744073709551615u64
    assert distinct([0u64,top-1u64,top],[255u8;3],top,mut a)? == 2usize
    assert a[1usize] == 2usize && a[2usize] == 9usize
""")

    def test_moving_average(self):
        self.client("moving_average", "smooth", """
    let mut a = [1i32;2]
    assert smooth([2147483647i32,2147483647i32,-2147483648i32],2usize,mut a)? == 2usize
    assert a[0usize] == 2147483647i32 && a[1usize] == 0i32
""")

    def test_prefix_balance(self):
        self.client("prefix_balance", "longest", """
    let mut scratch = [99usize;13]
    let (lo,hi) = longest([1u8,1u8,0u8,1u8,1u8,1u8],mut scratch)?
    assert lo == 1usize && hi == 3usize
""")

    def test_quantile_buckets(self):
        self.client("quantile_buckets", "classify", """
    let mut out = [7usize;2]
    assert classify([9i32,8i32],[1i32,8i32,8i32,7i32],mut out).is_err() && out[0usize] == 7usize
    assert classify([9i32,8i32],[8i32;25],mut out)? == 2usize && out[1usize] == 25usize
""")

    def test_range_delta(self):
        self.client("range_delta", "apply_ranges", """
    let mut out = [7i64;2]
    assert apply_ranges([0usize,0usize,2usize],[1usize,2usize,2usize],[-2147483648i32;3],mut out)? == 2usize
    assert out[0usize] == -4294967296i64 && out[1usize] == -2147483648i64
""")

    def test_rate_change(self):
        self.client("rate_change", "changes", """
    let mut out = [8i64;2]
    assert changes([1u32,4294967295u32,1u32],mut out)? == 2usize
    assert out[0usize] == 42949672940000i64 && out[1usize] == -9999i64
""")

    def test_recent_distinct(self):
        self.client("recent_distinct", "stack_distance", """
    let mut out = [0usize;257]
    let mut trace = [255u8;257]
    for i in 0usize..256usize { trace[i] = 255u8-i.to_u8() }
    assert stack_distance(trace,mut out)? == 257usize
    assert out[0usize] == 256usize && out[255usize] == 256usize && out[256usize] == 255usize
""")

    def test_rolling_energy(self):
        self.client("rolling_energy", "energy", """
    let mut out = [0u64;2]
    assert energy([-32768i16,-32768i16,0i16],2usize,mut out)? == 2usize
    assert out[0usize] == 2147483648u64 && out[1usize] == 1073741824u64
""")

    def test_run_median(self):
        self.client("run_median", "medians", """
    let mut out = [42u8;3]
    assert medians([6u8,6u8,5u8,6u8],[255u8,0u8,12u8,255u8],mut out)? == 3usize
    assert out[0usize] == 0u8 && out[2usize] == 255u8
""")

    def test_sample_hysteresis(self):
        self.client("sample_hysteresis", "edges", """
    let mut out = [9usize;2]
    assert edges([1i32,0i32,1i32],0i32,1i32,mut out).is_err()
    assert out[0usize] == 9usize && out[1usize] == 9usize
""")

    def test_threshold_spans(self):
        self.client("threshold_spans", "excursions", """
    let mut out = [9usize;2]
    assert excursions([0i32,-1i32,0i32,0i32],0i32,2usize,mut out)? == 2usize
    assert out[0usize] == 2usize && out[1usize] == 4usize
""")

    def test_timestamp_gaps(self):
        self.client("timestamp_gaps", "gaps", """
    let top = 18446744073709551615u64
    let mut out = [9u64;2]
    assert gaps([top-2u64,top,top],1u64,mut out)? == 2usize
    assert out[0usize] == top-1u64 && out[1usize] == top
""")

    def test_window_mode(self):
        self.client("window_mode", "modes", """
    let mut out = [9u8;2]
    assert modes([255u8,1u8,255u8,1u8,0u8],4usize,mut out)? == 2usize
    assert out[0usize] == 1u8 && out[1usize] == 1u8
""")


if __name__ == "__main__":
    unittest.main()
