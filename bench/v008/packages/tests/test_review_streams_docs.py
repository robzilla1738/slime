"""Independent clients written using only the stream package READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "barrier_fill": ("fill_depth", """
    let mut out = [91u32; 6]
    assert fill_depth([3u32,0u32,4u32,0u32,1u32,2u32],mut out)? == 6usize
    assert out[1usize] == 3u32 && out[3usize] == 2u32 && out[4usize] == 1u32
    """),
    "delta_zigzag": ("encode, decode", """
    let mut codes = [0u64; 3]
    let src = [2147483647i32,-2147483648i32,2147483647i32]
    encode(src,mut codes)?
    assert codes[1usize] == 8589934589u64 && codes[2usize] == 8589934590u64
    let mut dst = [0i32; 3]
    decode(codes,mut dst)?
    for i in 0usize..3usize { assert dst[i] == src[i] }
    """),
    "event_dedup": ("distinct", """
    let mut out = [19usize; 3]
    assert distinct([0u64,0u64,0u64,2u64,3u64],[7u8,8u8,7u8,7u8,7u8],3u64,mut out)? == 3usize
    assert out[0usize] == 0usize && out[1usize] == 1usize && out[2usize] == 4usize
    """),
    "moving_average": ("smooth", """
    let mut dst = [3i32; 2]
    let values = [-2147483648i32,2147483647i32,2147483647i32]
    assert smooth(values,2usize,mut dst)? == 2usize
    assert dst[0usize] == 0i32 && dst[1usize] == 2147483647i32
    """),
    "prefix_balance": ("longest", """
    let mut work = [1usize; 15]
    let (a,b) = longest([0u8,0u8,0u8,1u8,1u8,0u8,0u8],mut work)?
    assert a == 1usize && b == 5usize
    assert longest([2u8],mut work).is_err()
    """),
    "quantile_buckets": ("classify", """
    let mut out = [13usize; 3]
    assert classify([3i32],[2i32,1i32],mut out).is_err() && out[0usize] == 13usize
    classify([-1i32,0i32,1i32],[0i32; 8],mut out)?
    assert out[0usize] == 0usize && out[1usize] == 8usize && out[2usize] == 8usize
    """),
    "range_delta": ("apply_ranges", """
    let mut dst = [7i64; 3]
    let vals = [-2147483648i32,-2147483648i32,80i32]
    assert apply_ranges([1usize,1usize,3usize],[3usize,2usize,3usize],vals,mut dst)? == 3usize
    assert dst[0usize] == 0i64 && dst[1usize] == -4294967296i64 && dst[2usize] == -2147483648i64
    """),
    "rate_change": ("changes", """
    let mut out = [99i64; 2]
    assert changes([1u32,0u32,1u32],mut out).is_err() && out[0usize] == 99i64
    changes([1u32,4294967295u32,1u32],mut out)?
    assert out[0usize] == 42949672940000i64 && out[1usize] == -9999i64
    """),
    "recent_distinct": ("stack_distance", """
    let mut keys = [0u8; 257]
    for i in 0usize..256usize { keys[i] = i.to_u8() }
    let mut out = [0usize; 257]
    assert stack_distance(keys,mut out)? == 257usize
    assert out[255usize] == 256usize && out[256usize] == 255usize
    """),
    "rolling_energy": ("energy", """
    let mut out = [1u64; 2]
    energy([-32768i16,-32768i16,0i16],2usize,mut out)?
    assert out[0usize] == 2147483648u64 && out[1usize] == 1073741824u64
    """),
    "run_median": ("medians", """
    let mut out = [8u8; 3]
    let keys = [0u8,0u8,4u8,0u8,0u8,0u8]
    let values = [255u8,1u8,4u8,5u8,6u8,7u8]
    assert medians(keys,values,mut out)? == 3usize
    assert out[0usize] == 1u8 && out[1usize] == 4u8 && out[2usize] == 6u8
    """),
    "sample_hysteresis": ("edges", """
    let mut out = [6usize; 2]
    assert edges([7i32,1i32,9i32],1i32,7i32,mut out).is_err() && out[0usize] == 6usize
    assert edges([3i32,7i32,8i32,4i32,1i32],1i32,7i32,mut out)? == 2usize
    assert out[0usize] == 1usize && out[1usize] == 4usize
    """),
    "threshold_spans": ("excursions", """
    let mut spans = [8usize; 4]
    assert excursions([-2i32,-2i32,-3i32,0i32,-2i32,-2i32],-2i32,2usize,mut spans)? == 4usize
    assert spans[0usize] == 0usize && spans[1usize] == 2usize && spans[2usize] == 3usize && spans[3usize] == 6usize
    """),
    "timestamp_gaps": ("gaps", """
    let mut out = [66u64; 2]
    let last = 18446744073709551615u64
    assert gaps([last-4u64,last,last],1u64,mut out)? == 2usize
    assert out[0usize] == last-3u64 && out[1usize] == last
    """),
    "window_mode": ("modes", """
    let mut out = [0u8; 3]
    assert modes([255u8,255u8,1u8,1u8],2usize,mut out)? == 3usize
    assert out[0usize] == 255u8 && out[1usize] == 1u8 && out[2usize] == 1u8
    """),
}


class StreamDocs(unittest.TestCase):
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
