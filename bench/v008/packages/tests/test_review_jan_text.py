"""Use the public text packages with byte boundaries, ties and reusable buffers."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "byte_glob": ("matches", """
    assert matches("[x]/ababa".as_bytes(), "**[?]/*aba".as_bytes())
    assert !matches("[x]/abab".as_bytes(), "**[?]/*aba".as_bytes())
    assert matches("é".as_bytes(), "??".as_bytes())
    assert !matches("é".as_bytes(), "?".as_bytes())
    """),
    "lcs_sequence": ("common_length", """
    let mut row = [999usize; 8]
    assert common_length("abcacbdab".as_bytes(), "bdbcaba".as_bytes(), mut row)? == 5usize
    assert common_length("".as_bytes(), "bdbcaba".as_bytes(), mut row)? == 0usize
    assert common_length("".as_bytes(), "bdbcabaa".as_bytes(), mut row).is_err()
    """),
    "least_rotation": ("minimum", """
    assert minimum("cababcabab".as_bytes()) == 1usize
    assert minimum([0u8, 255u8, 0u8, 0u8, 255u8, 0u8]) == 2usize
    assert minimum("".as_bytes()) == 0usize
    """),
    "line_index": ("starts, line_at", """
    let mut lines = [999usize; 4]
    assert starts([13u8,13u8,10u8,10u8], mut lines)? == 4usize
    assert line_at(lines, 2usize)? == 1usize
    assert line_at(lines, 3usize)? == 2usize
    assert line_at(lines, 400usize)? == 3usize
    """),
    "newline_codec": ("normalize", """
    let src = [13u8, 13u8, 10u8, 0u8, 255u8]
    let mut short = [66u8; 5]
    assert normalize(src, true, mut short).is_err()
    for i in 0usize..5usize { assert short[i] == 66u8 }
    let mut dst = [66u8; 6]
    assert normalize(src, true, mut dst)? == 6usize
    let expected = [13u8, 10u8, 13u8, 10u8, 0u8, 255u8]
    for i in 0usize..6usize { assert dst[i] == expected[i] }
    """),
    "palindrome": ("longest", """
    let mut work = [999usize; 11]
    let (i, n) = longest("abcbaXxyzyx".as_bytes(), mut work)?
    assert i == 0usize && n == 5usize
    let (j, m) = longest("Xabbaxdeed".as_bytes(), mut work)?
    assert j == 1usize && m == 4usize
    """),
    "suffix_array": ("suffixes", """
    let mut order = [88usize; 6]
    let mut ranks = [99usize; 6]
    let mut temp = [999usize; 6]
    suffixes([255u8,0u8,128u8,255u8,0u8,128u8], mut order, mut ranks, mut temp)?
    let expected = [4usize,1usize,5usize,2usize,3usize,0usize]
    for i in 0usize..6usize { assert order[i] == expected[i] }
    """),
    "tab_expand": ("expand", """
    let src = [195u8,169u8,9u8,13u8,10u8,9u8]
    let mut short = [9u8; 7]
    assert expand(src, 3usize, mut short).is_err()
    for i in 0usize..7usize { assert short[i] == 9u8 }
    let mut out = [0u8; 8]
    assert expand(src, 3usize, mut out)? == 8usize
    assert out[2] == 32u8 && out[3] == 13u8 && out[4] == 10u8 && out[7] == 32u8
    """),
    "utf8_scan": ("offsets", """
    let mut at = [888usize; 3]
    assert offsets([0u8, 65u8, 244u8, 144u8, 128u8, 128u8], mut at).is_err()
    assert offsets([0u8, 65u8, 237u8, 160u8, 128u8], mut at).is_err()
    for i in 0usize..3usize { assert at[i] == 888usize }
    assert offsets([0u8, 244u8, 143u8, 191u8, 191u8, 65u8], mut at)? == 3usize
    assert at[0] == 0usize && at[1] == 1usize && at[2] == 5usize
    """),
    "word_wrap": ("wrap", r"""
    let mut out = [0u8; 16]
    let size = wrap("   é a\tlongest\rb  ".as_bytes(), 4usize, mut out)?
    let expected = "é a\nlongest\nb".as_bytes()
    assert size == expected.len()
    for i in 0usize..size { assert out[i] == expected[i] }
    """),
}


class TextConsumers(unittest.TestCase):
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
