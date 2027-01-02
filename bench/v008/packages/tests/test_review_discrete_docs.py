"""Independent clients written using only the discrete package READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "binomial_row": ("coefficients", """
    let mut row = [0u64; 68]
    assert coefficients(67usize, mut row)? == 68usize
    assert row[33usize] == 14226520737620288370u64
    for i in 0usize..34usize { assert row[i] == row[67usize-i] }
    assert coefficients(68usize, mut row).is_err()
    """),
    "integer_root": ("roots", """
    let mut a = [7u64; 4]
    assert roots([0u64,18446744073709551615u64], mut a)? == 4usize
    assert a[0usize] + a[1usize] == 0u64
    assert a[2usize] == 4294967295u64 && a[3usize] == 8589934590u64
    """),
    "decimal_round": ("round_units", """
    let mut dst = [0i64; 3]
    assert round_units([-10i64,-14i64,6i64],4i64,mut dst)? == 3usize
    assert dst[0usize] == -8i64 && dst[1usize] == -16i64 && dst[2usize] == 8i64
    assert round_units([24i64,9223372036854775807i64],4i64,mut dst).is_err()
    assert dst[0usize] == 24i64
    """),
    "rational_limit": ("approximate", """
    let (a,b) = approximate(9u32,4u32,2u32)?
    assert a == 2u32 && b == 1u32
    let (x,y) = approximate(15u32,6u32,1u32)?
    assert x == 2u32 && y == 1u32
    """),
    "roman_numbers": ("format_roman", """
    let mut dst = [33u8; 15]
    assert format_roman(3888u32,mut dst)? == 15usize
    let expected = "MMMDCCCLXXXVIII"
    for i in 0usize..15usize { assert dst[i] == expected.as_bytes()[i] }
    assert format_roman(4000u32,mut dst).is_err()
    """),
    "kendall_pairs": ("concordance", """
    let (a,b,t) = concordance([3i32,3i32,4i32,0i32],[2i32,2i32,1i32,2i32])?
    assert a == 0u64 && b == 3u64 && t == 3u64
    """),
    "histogram_bins": ("counts", """
    let mut bins = [99u64; 4]
    assert counts([2i32],[-1i32,4i32,4i32],mut bins).is_err()
    assert bins[0usize] == 99u64
    assert counts([-4i32,-4i32,-2i32,-1i32],[-4i32,-3i32,-1i32],mut bins)? == 4usize
    assert bins[0usize] == 0u64 && bins[1usize] == 2u64 && bins[2usize] == 1u64
    """),
    "weighted_median": ("median", """
    assert median([2147483647i32,-7i32,-11i32],[4294967295u32,0u32,4294967295u32])? == -11i32
    assert median([2i32],[0u32]).is_err()
    """),
    "theil_sen": ("slope", """
    let mut work = [0.0f64; 10]
    assert slope([9i32,6i32,97i32,0i32,-3i32],mut work)? == -3.0f64
    assert slope([1i32],mut work).is_err()
    """),
    "trimmed_mean": ("trim", """
    let mut work = [0i32; 5]
    let xs = [7i32,-99i32,-2i32,90i32,-3i32]
    let (s,n) = trim(xs,2usize,mut work)?
    assert s == -2i64 && n == 1usize && xs[0usize] == 7i32
    assert trim(xs,3usize,mut work).is_err()
    """),
    "rank_auc": ("wins", """
    let (a,b) = wins([0i32; 4], [0i32; 3])?
    assert a == 12u64 && b == 24u64
    assert wins([0i32; 0], [1i32]).is_err()
    """),
    "runs_test": ("runs", """
    let (r,m,k) = runs([0u8; 79])?
    assert r == 1usize && m == 79usize && k == 0usize
    assert runs([1u8,0u8,2u8]).is_err()
    """),
    "cumulative_gain": ("gains", """
    let mut order = [0usize; 4]
    let mut dst = [0u64; 4]
    gains([-1i32,3i32,3i32,3i32],[1u32,4294967295u32,9u32,3u32],mut order,mut dst)?
    assert order[0usize] == 1usize && order[1usize] == 2usize && order[2usize] == 3usize
    assert dst[1usize] == 4294967304u64 && dst[3usize] == 4294967308u64
    """),
    "confusion_scores": ("score", """
    let mut dst = [77u64; 12]
    assert score([0u32,1u32],[1u32,3u32],3usize,mut dst).is_err()
    assert dst[0usize] == 77u64
    assert score([0u32,1u32],[1u32,0u32],3usize,mut dst)? == 12usize
    assert dst[8usize] == 0u64 && dst[11usize] == 2u64
    """),
    "linear_resample": ("resample", """
    let mut samples = [1i32; 5]
    assert resample([-1i32,-6i32],5usize,mut samples)? == 5usize
    assert samples[1usize] == -2i32 && samples[3usize] == -4i32
    assert resample([3i32],5usize,mut samples)? == 5usize
    for i in 0usize..5usize { assert samples[i] == 3i32 }
    """),
}


class DiscreteDocs(unittest.TestCase):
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
