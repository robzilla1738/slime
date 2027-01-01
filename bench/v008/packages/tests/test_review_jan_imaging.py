"""Independent tiny-image oracles, rejected shapes and boundary arithmetic."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "bilinear_resize": ("resize", """
    let mut dst = [55u8; 9]
    resize([0u8, 1u8, 0u8, 0u8], 2usize, mut dst, 3usize)?
    let expected = [0u8, 1u8, 1u8, 0u8, 0u8, 1u8, 0u8, 0u8, 0u8]
    for i in 0usize..9usize { assert dst[i] == expected[i] }
    assert resize([3u8; 5], 3usize, mut dst, 1usize).is_err()
    """),
    "component_map": ("components", """
    let mut labels = [55usize; 9]
    let mut queue = [72usize; 11]
    let mask = [1u8,0u8,2u8,0u8,1u8,0u8,3u8,0u8,4u8]
    assert components(mask, 3usize, mut labels, mut queue)? == 5usize
    let expected = [1usize,0usize,2usize,0usize,3usize,0usize,4usize,0usize,5usize]
    for i in 0usize..9usize { assert labels[i] == expected[i] }
    assert queue[10usize] == 72usize
    """),
    "distance_grid": ("manhattan", """
    let mut out = [88usize; 6]
    assert manhattan([255u8; 6], 1usize, mut out).is_err()
    for i in 0usize..6usize { assert out[i] == 88usize }
    manhattan([1u8,1u8,1u8,1u8,1u8,0u8], 2usize, mut out)?
    let expected = [3usize,2usize,2usize,1usize,1usize,0usize]
    for i in 0usize..6usize { assert out[i] == expected[i] }
    """),
    "flood_fill": ("fill", """
    let mut data = [0u8,1u8,1u8,0u8,1u8,0u8]
    let mut queue = [0usize; 6]
    assert fill(mut data, 2usize, 2usize, 0u8, mut queue)? == 2usize
    assert data[1usize] == 1u8 && data[2usize] == 0u8 && data[4usize] == 0u8
    assert fill(mut data, 2usize, 6usize, 7u8, mut queue).is_err()
    """),
    "gray_morphology": ("gradient", """
    let mut dst = [44u8; 4]
    gradient([13u8,7u8,29u8,11u8], 1usize, 4294967295usize, mut dst)?
    for i in 0usize..4usize { assert dst[i] == 22u8 }
    """),
    "histogram_equalize": ("equalize", """
    let mut dst = [55u8; 5]
    equalize([2u8,2u8,2u8,3u8,7u8], mut dst)?
    assert dst[0usize] == 0u8 && dst[2usize] == 0u8
    assert dst[3usize] == 128u8 && dst[4usize] == 255u8
    """),
    "median_filter": ("median3", """
    let mut dst = [55u8; 5]
    median3([0u8,255u8,0u8,7u8,9u8], 1usize, mut dst)?
    let expected = [0u8,0u8,7u8,7u8,9u8]
    for i in 0usize..5usize { assert dst[i] == expected[i] }
    """),
    "ordered_dither": ("bayer4", """
    let mut dst = [55u8; 8]
    bayer4([128u8; 8], 1usize, mut dst)?
    for i in 0usize..8usize {
        if i % 2usize == 0usize { assert dst[i] == 255u8 } else { assert dst[i] == 0u8 }
    }
    """),
    "sobel_edges": ("edges", """
    let mut dst = [55u8; 4]
    edges([5u8,5u8,7u8,8u8], 1usize, mut dst)?
    let expected = [0u8,8u8,12u8,4u8]
    for i in 0usize..4usize { assert dst[i] == expected[i] }
    """),
    "summed_area": ("integrate, rectangle", """
    let mut t = [0u64; 6]
    integrate([1u8,3u8,7u8,15u8,31u8,63u8], 2usize, mut t)?
    assert rectangle(t, 2usize, 1usize, 1usize, 2usize, 3usize)? == 78u64
    assert rectangle(t, 2usize, 2usize, 3usize, 2usize, 3usize)? == 0u64
    assert rectangle(t, 2usize, 1usize, 0usize, 0usize, 2usize).is_err()
    """),
}


class ImagingConsumers(unittest.TestCase):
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
