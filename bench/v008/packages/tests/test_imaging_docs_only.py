"""One external Slime client written against the ten imaging READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
CLIENT = """
use bilinear_resize.{resize}
use component_map.{components}
use distance_grid.{manhattan}
use flood_fill.{fill}
use gray_morphology.{gradient}
use histogram_equalize.{equalize}
use median_filter.{median3}
use ordered_dither.{bayer4}
use sobel_edges.{edges}
use summed_area.{integrate, rectangle}

test "keep first column and round half up" {
    let mut dst = [255u8; 3]
    resize([8u8, 200u8, 9u8, 255u8], 2usize, mut dst, 1usize)?
    assert dst[0usize] == 8u8 && dst[1usize] == 9u8 && dst[2usize] == 9u8
}

test "diagonal foreground cells remain separate" {
    let mut out = [7usize; 4]
    let mut q = [0usize; 5]
    assert components([0u8, 1u8, 1u8, 0u8], 2usize, mut out, mut q)? == 2usize
    assert out[0usize] == 0usize && out[1usize] == 1usize
    assert out[2usize] == 2usize && out[3usize] == 0usize
}

test "reject seedless map atomically and prefer closer seed" {
    let mut d = [91usize; 5]
    assert manhattan([2u8; 5], 1usize, mut d).is_err()
    for i in 0usize..5usize { assert d[i] == 91usize }
    manhattan([0u8, 2u8, 3u8, 4u8, 0u8], 1usize, mut d)?
    assert d[2usize] == 2usize && d[3usize] == 1usize
}

test "do not connect opposite row edges" {
    let mut image = [7u8, 8u8, 3u8, 3u8, 4u8, 5u8]
    let mut q = [0usize; 6]
    assert fill(mut image, 3usize, 2usize, 3u8, mut q)? == 0usize
    assert fill(mut image, 3usize, 2usize, 7u8, mut q)? == 1usize
    assert image[2usize] == 7u8 && image[3usize] == 3u8
}

test "square kernel radius can exceed both dimensions" {
    let mut dst = [12u8; 4]
    gradient([5u8, 9u8, 4u8, 2u8], 2usize, 11usize, mut dst)?
    for i in 0usize..4usize { assert dst[i] == 7u8 }
}

test "preserve constant white and count repeated middle bins" {
    let mut out = [0u8; 5]
    equalize([255u8; 5], mut out)?
    for i in 0usize..5usize { assert out[i] == 255u8 }
    equalize([30u8, 6u8, 200u8, 30u8, 199u8], mut out)?
    assert out[0usize] == 128u8 && out[4usize] == 191u8
}

test "replicated median corners" {
    let mut out = [7u8; 4]
    median3([0u8, 1u8, 2u8, 3u8], 2usize, mut out)?
    assert out[0usize] == 1u8 && out[3usize] == 2u8
}

test "exactly half of each repeated Bayer tile lights up" {
    let mut out = [7u8; 32]
    bayer4([128u8; 32], 8usize, mut out)?
    let mut white = 0usize
    for i in 0usize..32usize {
        assert out[i] == 0u8 || out[i] == 255u8
        if out[i] == 255u8 { white += 1usize }
        if i % 8usize < 4usize { assert out[i] == out[i + 4usize] }
    }
    assert white == 16usize
}

test "sobel combines both axes then saturates" {
    let mut out = [0u8; 4]
    edges([0u8, 2u8, 5u8, 9u8], 2usize, mut out)?
    assert out[0usize] == 32u8
    edges([0u8, 0u8, 0u8, 255u8], 2usize, mut out)?
    assert out[0usize] == 255u8
}

test "rectangle below first row and empty bottom edge" {
    let mut out = [0u64; 6]
    integrate([255u8, 255u8, 5u8, 6u8, 4u8, 1u8], 2usize, mut out)?
    assert out[5usize] == 526u64
    assert rectangle(out, 2usize, 1usize, 1usize, 2usize, 3usize)? == 7u64
    assert rectangle(out, 2usize, 0usize, 3usize, 2usize, 3usize)? == 0u64
}
"""


class ImagingDocsReview(unittest.TestCase):
    def test_external_client(self):
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp)
            (dest / "src").mkdir()
            manifest = ['[package]', 'name = "imaging_client"', 'version = "0.1.0"',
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
