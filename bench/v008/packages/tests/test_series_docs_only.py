"""One external Slime client written against the ten series READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
CLIENT = """
use asof_join.{backward}
use autocorrelation.{lags}
use delta_frame.{encode, decode}
use dense_rank.{rank}
use fir_filter.{filter}
use haar_lift.{forward, inverse}
use peak_prominence.{prominence}
use rolling_bounds.{extrema}
use sessionize.{groups}
use window_quantile.{select_rank}

test "a late out of order reference cannot commit a partial join" {
    let mut out = [19usize; 3]
    let events = [0u64, 8u64, 18446744073709551615u64]
    assert backward(events, [0u64, 8u64, 8u64, 7u64], mut out).is_err()
    for i in 0usize..3usize { assert out[i] == 19usize }
    backward(events, [1u64, 8u64, 8u64, 18446744073709551615u64], mut out)?
    assert out[0usize] == 0usize && out[1usize] == 3usize && out[2usize] == 4usize
}

test "autocorrelation exceeds signed 32 bit arithmetic on four samples" {
    let mut result = [0i64; 4]
    lags([32767i16, -32767i16, 32767i16, -32767i16], mut result)?
    let square = 1073676289i64
    assert result[0usize] == square * 4i64 && result[1usize] == -3i64 * square
    assert result[2usize] == square * 2i64 && result[3usize] == -square
    assert lags([2i16], mut result).is_err()
}

test "delta validates the entire signed stream including a wide final delta" {
    let mut out = [3u8; 4]
    assert decode([255i16, -255i16, 255i16, 32767i16], mut out).is_err()
    for i in 0usize..4usize { assert out[i] == 3u8 }
    let mut diff = [0i16; 4]
    encode([255u8, 0u8, 0u8, 254u8], mut diff)?
    assert diff[0usize] == 255i16 && diff[1usize] == -255i16 && diff[2usize] == 0i16
    decode(diff, mut out)?
    assert out[3usize] == 254u8
}

test "rank vocabulary spans all byte values and includes duplicate extremes" {
    let mut values = [255u8; 258]
    let mut ids = [0usize; 258]
    for i in 0usize..256usize { values[i] = (255usize - i).to_u8() }
    values[257usize] = 0u8
    assert rank(values, mut ids)? == 256usize
    for i in 0usize..258usize { assert ids[i] == values[i].to_usize() }
}

test "an impulse reproduces a longer asymmetric filter and its zero tail" {
    let mut out = [42i64; 6]
    let taps = [3i16, -10i16, 0i16, -1i16]
    assert filter([0i16, -32767i16, 0i16], taps, mut out)? == 6usize
    assert out[0usize] == 0i64 && out[5usize] == 0i64
    for i in 0usize..4usize { assert out[i + 1usize] == -32767i64 * taps[i].to_i64() }
    assert filter([1i16, 2i16, 3i16, 4i16], taps, mut out).is_err()
}

test "negative odd pair averages round down and a late bad pair rolls back" {
    let mut pcm = [4i16; 5]
    assert inverse([0i32, 32767i32, 0i32, 1i32, 1i32], mut pcm).is_err()
    for i in 0usize..5usize { assert pcm[i] == 4i16 }
    let mut bands = [0i32; 5]
    let values = [32767i16, -32768i16, -2i16, -7i16, 20i16]
    forward(values, mut bands)?
    assert bands[0usize] == -1i32 && bands[1usize] == -5i32 && bands[2usize] == 20i32
    assert bands[3usize] == -65535i32 && bands[4usize] == -5i32
    inverse(bands, mut pcm)?
    for i in 0usize..5usize { assert pcm[i] == values[i] }
}

test "equal peaks see through each other but adjacent plateau samples score zero" {
    let mut result = [11u32; 8]
    prominence([-32768i16, 32767i16, 8i16, 32767i16, -32768i16, 7i16, 7i16, 0i16], mut result)?
    for i in 0usize..8usize {
        let expected = if i == 1usize || i == 3usize { 65535u32 } else { 0u32 }
        assert result[i] == expected
    }
}

test "queue wraps twice and expires a tied extremum at the far edge" {
    let mut queue = [999usize; 3]
    let mut result = [1u8; 14]
    let values = [0u8, 0u8, 2u8, 3u8, 5u8, 4u8, 5u8, 1u8, 0u8]
    extrema(values, 3usize, mut queue, mut result)?
    let expected = [0u8, 0u8, 2u8, 3u8, 4u8, 1u8, 0u8, 2u8, 3u8, 5u8, 5u8, 5u8, 5u8, 5u8]
    for i in 0usize..14usize { assert result[i] == expected[i] }
    assert extrema(values, 4usize, mut queue, mut result).is_err()
}

test "timeouts are relative to the preceding event even at the timestamp ceiling" {
    let mut out = [8usize; 4]
    let end = 18446744073709551615u64
    assert groups([1u64, 2u64, end, 3u64], 2u64, mut out).is_err()
    for i in 0usize..4usize { assert out[i] == 8usize }
    assert groups([0u64, end - 2u64, end - 1u64, end], 1u64, mut out)? == 2usize
    assert out[0usize] == 0usize && out[1usize] == 1usize && out[3usize] == 1usize
}

test "upper median handles a sliding tie on a full byte range" {
    let mut medians = [3u8; 4]
    let values = [255u8, 0u8, 0u8, 255u8, 1u8, 1u8, 2u8]
    select_rank(values, 4usize, 2usize, mut medians)?
    assert medians[0usize] == 255u8 && medians[1usize] == 1u8
    assert medians[2usize] == 1u8 && medians[3usize] == 2u8
    assert select_rank(values, 4usize, 4usize, mut medians).is_err()
}
"""


class SeriesDocsReview(unittest.TestCase):
    def test_external_client(self):
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp)
            (dest / "src").mkdir()
            manifest = ['[package]', 'name = "series_client"', 'version = "0.1.0"',
                        'edition = "2026"', '[lib]', 'path = "src/lib.slime"', '[dependencies]']
            for line in CLIENT.splitlines():
                if line.startswith("use "):
                    name = line[4:].split(".", 1)[0]
                    dep = (ROOT / "packages" / name).as_posix()
                    manifest.append(f'{name} = {{ path = "{dep}", capabilities = [] }}')
            (dest / "slime.toml").write_text("\n".join(manifest) + "\n")
            (dest / "src/lib.slime").write_text(CLIENT)
            result = subprocess.run([os.environ.get("SLIME_BIN", ROOT / "target/release/slime"),
                                     "test", str(dest), "--offline", "--no-record", "--json"],
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            self.assertEqual(json.loads(result.stdout)["passed"], 10)


if __name__ == "__main__":
    unittest.main()
