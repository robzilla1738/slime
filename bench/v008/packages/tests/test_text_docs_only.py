"""One external Slime client written against the ten text READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
CLIENT = """
use byte_glob.{matches}
use lcs_sequence.{common_length}
use least_rotation.{minimum}
use line_index.{starts, line_at}
use newline_codec.{normalize}
use palindrome.{longest}
use suffix_array.{suffixes}
use tab_expand.{expand}
use utf8_scan.{offsets}
use word_wrap.{wrap}

test "anchored glob must retry a star across literal brackets, slash and NUL" {
    let input = [91u8, 47u8, 0u8, 93u8, 47u8, 0u8, 93u8, 255u8]
    assert matches(input, "[**/?]?".as_bytes())
    assert !matches(input, "[*/?]".as_bytes())
    assert matches("".as_bytes(), "***".as_bytes())
    assert !matches("é".as_bytes(), "?".as_bytes())
}

test "lcs reuses dirty scratch and counts repeated bytes only once" {
    let mut row = [90usize; 5]
    assert common_length("aaaa".as_bytes(), "baab".as_bytes(), mut row)? == 2usize
    assert common_length("".as_bytes(), "baab".as_bytes(), mut row)? == 0usize
    assert common_length("ab".as_bytes(), "aaaaa".as_bytes(), mut row).is_err()
}

test "minimum rotation breaks periodic ties at the earliest offset" {
    assert minimum([255u8, 0u8, 0u8, 255u8, 0u8, 0u8]) == 1usize
    assert minimum("bbaabb".as_bytes()) == 2usize
    assert minimum("".as_bytes()) == 0usize
}

test "index CR then CRLF then LF preserves trailing empty line" {
    let mut lines = [91usize; 4]
    assert starts([13u8, 13u8, 10u8, 10u8], mut lines)? == 4usize
    assert lines[0usize] == 0usize && lines[1usize] == 1usize
    assert lines[2usize] == 3usize && lines[3usize] == 4usize
    assert line_at(lines, 2usize)? == 1usize
    assert line_at(lines, 999usize)? == 3usize
}

test "newline expansion measures all output before touching it" {
    let src = [0u8, 13u8, 13u8, 10u8, 255u8]
    let mut short = [73u8; 5]
    assert normalize(src, true, mut short).is_err()
    for i in 0usize..5usize { assert short[i] == 73u8 }
    let mut dst = [99u8; 6]
    assert normalize(src, true, mut dst)? == 6usize
    let want = [0u8, 13u8, 10u8, 13u8, 10u8, 255u8]
    for i in 0usize..6usize { assert dst[i] == want[i] }
}

test "leftmost even palindrome wins despite a later mirror" {
    let mut scratch = [33usize; 10]
    let (s, n) = longest("aabbaaXttt".as_bytes(), mut scratch)?
    assert s == 0usize && n == 6usize
    let (t, k) = longest("abbarbaab".as_bytes(), mut scratch)?
    assert t == 0usize && k == 4usize
    assert longest("morethanten".as_bytes(), mut scratch).is_err()
}

test "suffixes sort repeated prefixes and unsigned bytes with zero" {
    let text = [255u8, 0u8, 255u8, 0u8, 255u8]
    let mut order = [89usize; 5]
    let mut rank = [90usize; 5]
    let mut tmp = [91usize; 5]
    suffixes(text, mut order, mut rank, mut tmp)?
    let expected = [3usize, 1usize, 4usize, 2usize, 0usize]
    for i in 0usize..5usize { assert order[i] == expected[i] }
    let mut tiny = [0usize; 4]
    assert suffixes(text, mut order, mut rank, mut tiny).is_err()
}

test "tab alignment after CR and exact stop with short destination" {
    let input = [65u8, 66u8, 9u8, 13u8, 9u8, 0u8]
    let mut short = [61u8; 7]
    assert expand(input, 2usize, mut short).is_err()
    for i in 0usize..7usize { assert short[i] == 61u8 }
    let mut dst = [0u8; 8]
    assert expand(input, 2usize, mut dst)? == 8usize
    let expected = [65u8, 66u8, 32u8, 32u8, 13u8, 32u8, 32u8, 0u8]
    for i in 0usize..8usize { assert dst[i] == expected[i] }
}

test "scalar boundaries include noncharacters and reject late malformed sequences atomically" {
    let mut out = [92usize; 3]
    assert offsets([0u8, 237u8, 160u8, 128u8], mut out).is_err()
    assert offsets([65u8, 244u8, 144u8, 128u8, 128u8], mut out).is_err()
    assert offsets([1u8, 2u8, 3u8, 4u8], mut out).is_err()
    for i in 0usize..3usize { assert out[i] == 92usize }
    assert offsets([0u8, 239u8, 191u8, 191u8, 244u8, 143u8, 191u8, 191u8], mut out)? == 3usize
    assert out[0usize] == 0usize && out[1usize] == 1usize && out[2usize] == 4usize
}

test "overlong word remains intact and vertical tab is literal" {
    let src = [32u8, 97u8, 9u8, 98u8, 13u8, 10u8, 99u8, 11u8, 100u8, 101u8, 9u8, 102u8]
    let expected = [97u8, 32u8, 98u8, 10u8, 99u8, 11u8, 100u8, 101u8, 10u8, 102u8]
    let mut dst = [0u8; 12]
    assert wrap(src, 3usize, mut dst)? == 10usize
    for i in 0usize..10usize { assert dst[i] == expected[i] }
    assert wrap(src, 0usize, mut dst).is_err()
}
"""


class TextDocsReview(unittest.TestCase):
    def test_external_client(self):
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp)
            (dest / "src").mkdir()
            manifest = ['[package]', 'name = "text_client"', 'version = "0.1.0"',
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
