"""README-only client for adjacent ties, saturation limits and late failures."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "asof_join": ("backward", """
    let mut rows = [7usize; 3]
    assert backward([1u64, 4u64, 5u64], [0u64, 3u64, 2u64], mut rows).is_err()
    for i in 0usize..3usize { assert rows[i] == 7usize }
    backward([0u64, 1u64, 18446744073709551615u64], [1u64, 1u64, 18446744073709551615u64], mut rows)?
    assert rows[0] == 0usize && rows[1] == 2usize && rows[2] == 3usize
    """),
    "autocorrelation": ("lags", """
    let mut sums = [13i64; 4]
    lags([-32767i16, 32767i16, -32767i16, 32767i16], mut sums)?
    assert sums[0] == 4294705156i64 && sums[1] == -3221028867i64
    assert sums[2] == 2147352578i64 && sums[3] == -1073676289i64
    assert lags([1i16], mut sums).is_err()
    """),
    "delta_frame": ("encode, decode", """
    let mut out = [88u8; 3]
    assert decode([254i16, -253i16, -2i16], mut out).is_err()
    for i in 0usize..3usize { assert out[i] == 88u8 }
    let mut data = [1i16; 3]
    encode([255u8, 0u8, 255u8], mut data)?
    assert data[0] == 255i16 && data[1] == -255i16 && data[2] == 255i16
    decode(data, mut out)?
    assert out[0] == 255u8 && out[1] == 0u8 && out[2] == 255u8
    """),
    "dense_rank": ("rank", """
    let mut values = [0u8; 257]
    for i in 0usize..256usize { values[i] = (255usize - i).to_u8() }
    let mut ids = [5usize; 257]
    assert rank(values, mut ids)? == 256usize
    for i in 0usize..256usize { assert ids[i] == 255usize - i }
    assert ids[256] == 0usize
    """),
    "fir_filter": ("filter", """
    let mut y = [5i64; 4]
    assert filter([2i16, -3i16], [1i16, 4i16, -2i16], mut y)? == 4usize
    assert y[0] == 2i64 && y[1] == 5i64 && y[2] == -16i64 && y[3] == 6i64
    """),
    "haar_lift": ("forward, inverse", """
    let mut result = [7i16; 4]
    assert inverse([0i32, 32767i32, 0i32, 2i32], mut result).is_err()
    for i in 0usize..4usize { assert result[i] == 7i16 }
    let mut bands = [0i32; 4]
    forward([32767i16, -32767i16, 1i16, -4i16], mut bands)?
    assert bands[0] == 0i32 && bands[1] == -2i32 && bands[2] == -65534i32 && bands[3] == -5i32
    inverse(bands, mut result)?
    assert result[0] == 32767i16 && result[1] == -32767i16 && result[2] == 1i16 && result[3] == -4i16
    """),
    "peak_prominence": ("prominence", """
    let mut result = [99u32; 8]
    prominence([-7i16, 6i16, 2i16, 6i16, -5i16, 8i16, 8i16, 1i16], mut result)?
    let expected = [0u32, 11u32, 0u32, 11u32, 0u32, 0u32, 0u32, 0u32]
    for i in 0usize..8usize { assert result[i] == expected[i] }
    """),
    "rolling_bounds": ("extrema", """
    let mut queue = [99usize; 3]
    let mut out = [5u8; 10]
    extrema([9u8, 9u8, 0u8, 0u8, 4u8, 1u8, 2u8], 3usize, mut queue, mut out)?
    let expected = [0u8, 0u8, 0u8, 0u8, 1u8, 9u8, 9u8, 4u8, 4u8, 4u8]
    for i in 0usize..10usize { assert out[i] == expected[i] }
    assert extrema([1u8; 5], 4usize, mut queue, mut out).is_err()
    """),
    "sessionize": ("groups", """
    let mut ids = [93usize; 4]
    assert groups([4u64, 6u64, 7u64, 3u64], 2u64, mut ids).is_err()
    for i in 0usize..4usize { assert ids[i] == 93usize }
    assert groups([0u64, 0u64, 2u64, 18446744073709551615u64], 2u64, mut ids)? == 2usize
    assert ids[0] == 0usize && ids[1] == 0usize && ids[2] == 0usize && ids[3] == 1usize
    """),
    "window_quantile": ("select_rank", """
    let mut q = [17u8; 4]
    select_rank([255u8, 0u8, 0u8, 255u8, 4u8, 4u8, 0u8], 4usize, 2usize, mut q)?
    assert q[0] == 255u8 && q[1] == 4u8 && q[2] == 4u8 && q[3] == 4u8
    assert select_rank([1u8; 7], 4usize, 4usize, mut q).is_err()
    """),
}


class SeriesConsumers(unittest.TestCase):
    def test_public_packages(self):
        exe = "slime.exe" if os.name == "nt" else "slime"
        slime = Path(os.environ.get("SLIME_BIN", ROOT / "target/release" / exe)).resolve()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "src").mkdir()
            deps = "".join(
                f'{name} = {{ path = "{(ROOT / "packages" / name).as_posix()}" }}\n'
                for name in CASES
            )
            (root / "slime.toml").write_text(
                '[package]\nname = "probe"\nversion = "0.1.0"\nedition = "0.5"\n'
                '[lib]\npath = "src/lib.slime"\n[dependencies]\n' + deps
            )
            imports = "".join(f"use {name}.{{{api}}}\n" for name, (api, _) in CASES.items())
            tests = "".join(f'test "{name}" {{{body}}}\n' for name, (_, body) in CASES.items())
            (root / "src/lib.slime").write_text(imports + tests)
            result = subprocess.run(
                [slime, "test", ".", "--offline", "--no-record"], cwd=root,
                capture_output=True, text=True, timeout=90,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("10 passed", result.stdout)


if __name__ == "__main__":
    unittest.main()
