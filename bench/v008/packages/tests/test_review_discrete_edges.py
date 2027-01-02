"""Discrete endpoint, tie, signed span, and atomicity cases."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/release/slime")).resolve()


class DiscreteReview(unittest.TestCase):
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

    def test_central_binomial(self):
        self.client("binomial_row", "coefficients", """
    let mut dst = [7u64;69]
    assert coefficients(68usize, mut dst).is_err()
    assert dst[0usize] == 7u64
    assert coefficients(67usize, mut dst)? == 68usize
    assert dst[33usize] == 14226520737620288370u64 && dst[34usize] == dst[33usize]
    assert dst[68usize] == 7u64
""")

    def test_before_square(self):
        self.client("integer_root", "roots", """
    let mut dst = [0u64;4]
    assert roots([18446744065119617024u64,18446744065119617025u64], mut dst)? == 4usize
    assert dst[0usize] == 4294967294u64 && dst[1usize] == 8589934588u64
    assert dst[2usize] == 4294967295u64 && dst[3usize] == 0u64
""")

    def test_round_prefix(self):
        self.client("decimal_round", "round_units", """
    let mut dst = [5i64;3]
    assert round_units([-1i64,-3i64,9223372036854775807i64],2i64,mut dst).is_err()
    assert dst[0usize] == 0i64 && dst[1usize] == -4i64 && dst[2usize] == 5i64
""")

    def test_ordered_ties(self):
        self.client("rational_limit", "approximate", """
    let (p,q) = approximate(5u32,12u32,3u32)?
    assert p == 1u32 && q == 2u32
    let (a,b) = approximate(4294967295u32,2u32,1u32)?
    assert a == 2147483647u32 && b == 1u32
""")

    def test_long_roman(self):
        self.client("roman_numbers", "format_roman", """
    let mut small = [9u8;14]
    assert format_roman(3888u32,mut small).is_err()
    assert small[0usize] == 9u8 && small[13usize] == 9u8
    let mut dst = [0u8;15]
    assert format_roman(3888u32,mut dst)? == 15usize
    let text = "MMMDCCCLXXXVIII"
    for i in 0usize..15usize { assert dst[i] == text.as_bytes()[i] }
""")

    def test_double_ties(self):
        self.client("kendall_pairs", "concordance", """
    let (a,b,t) = concordance([1i32,1i32,2i32,3i32],[1i32,1i32,-2i32,1i32])?
    assert a == 1u64 && b == 2u64 && t == 3u64
""")

    def test_invalid_last_edge(self):
        self.client("histogram_bins", "counts", """
    let mut dst = [9u64;4]
    assert counts([4i32],[-3i32,4i32,4i32],mut dst).is_err()
    assert dst[0usize] == 9u64 && dst[3usize] == 9u64
    assert counts([-3i32,5i32,5i32],[-3i32,4i32,5i32],mut dst)? == 4usize
    assert dst[0usize] == 0u64 && dst[1usize] == 1u64 && dst[3usize] == 2u64
""")

    def test_frequency_rollover(self):
        self.client("weighted_median", "median", """
    assert median([9i32,8i32,-5i32,-5i32],[4294967295u32,0u32,1u32,4294967294u32])? == -5i32
""")

    def test_signed_span(self):
        self.client("theil_sen", "slope", """
    let mut work = [0.0f64;3]
    assert slope([-2147483648i32,0i32,2147483647i32],mut work)? == 2147483647.5f64
""")

    def test_one_retained(self):
        self.client("trimmed_mean", "trim", """
    let mut work = [0i32;5]
    let (s,n) = trim([-8i32,0i32,-5i32,9i32,-8i32],2usize,mut work)?
    assert s == -5i64 && n == 1usize
""")

    def test_equal_samples(self):
        self.client("rank_auc", "wins", """
    let (s,n) = wins([-1i32,2i32,2i32],[2i32,2i32,-1i32])?
    assert s == 9u64 && n == 18u64
""")

    def test_invalid_final_bit(self):
        self.client("runs_test", "runs", """
    assert runs([0u8,1u8,0u8,2u8]).is_err()
    let (a,b,c) = runs([0u8,0u8,1u8,0u8,0u8])?
    assert a == 3usize && b == 2usize && c == 1usize
""")

    def test_gain_rollover(self):
        self.client("cumulative_gain", "gains", """
    let mut order = [0usize;4]
    let mut dst = [0u64;4]
    assert gains([-2i32,-1i32,-2i32,-1i32],[1u32,4294967295u32,3u32,1u32],mut order,mut dst)? == 4usize
    assert order[0usize] == 1usize && order[1usize] == 3usize && order[2usize] == 0usize
    assert dst[1usize] == 4294967296u64 && dst[3usize] == 4294967300u64
""")

    def test_absent_label(self):
        self.client("confusion_scores", "score", """
    let mut dst = [7u64;12]
    assert score([0u32,2u32],[0u32,3u32],3usize,mut dst).is_err()
    assert dst[0usize] == 7u64 && dst[11usize] == 7u64
    assert score([0u32,2u32],[0u32,0u32],3usize,mut dst)? == 12usize
    assert dst[1usize] == 1u64 && dst[7usize] == 2u64 && dst[10usize] == 1u64
""")

    def test_zero_crossing(self):
        self.client("linear_resample", "resample", """
    let mut dst = [9i32;3]
    assert resample([-2147483648i32,2147483647i32],3usize,mut dst)? == 3usize
    assert dst[0usize] == -2147483648i32 && dst[1usize] == 0i32 && dst[2usize] == 2147483647i32
""")


if __name__ == "__main__":
    unittest.main()
