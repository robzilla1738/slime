"""Independent clients written using only the sequence package READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "block_inverse": ("restore", """
    let mut scratch = [0usize; 4]
    let mut dst = [9u8; 4]
    assert restore("bbaa".as_bytes(), 4usize, mut scratch, mut dst).is_err()
    assert dst[0usize] == 9u8 && dst[3usize] == 9u8
    assert restore("bbaa".as_bytes(), 0usize, mut scratch, mut dst)? == 4usize
    for i in 0usize..4usize { assert dst[i] == "abab".as_bytes()[i] }
    """),
    "border_chain": ("periods", """
    let mut dst = [9usize; 8]
    assert periods("aaabaaaba".as_bytes(), mut dst).is_err()
    assert dst[0usize] == 9usize
    assert periods("aaabaaab".as_bytes(), mut dst)? == 8usize
    let answer = [1usize,1usize,1usize,4usize,4usize,4usize,4usize,4usize]
    for i in 0usize..8usize { assert dst[i] == answer[i] }
    """),
    "byte_mismatch": ("distances", """
    let mut dst = [7usize; 3]
    assert distances("aa".as_bytes(), "aaa".as_bytes(), mut dst)? == 0usize
    assert distances("aaa".as_bytes(), "".as_bytes(), mut dst).is_err()
    assert dst[0usize] == 7usize
    assert distances("aaaba".as_bytes(), "aab".as_bytes(), mut dst)? == 3usize
    assert dst[0usize] == 1usize && dst[1usize] == 0usize && dst[2usize] == 2usize
    """),
    "byte_runs": ("partition", """
    let mut dst = [9usize; 2]
    assert partition("aba".as_bytes(), mut dst).is_err()
    assert dst[0usize] == 9usize
    let row = [255u8; 513]
    assert partition(row, mut dst)? == 2usize
    assert dst[0usize] == 255usize && dst[1usize] == 513usize
    """),
    "cover_window": ("locate", """
    let a = locate("abbaxbab".as_bytes(), "bba".as_bytes())
    assert a.0 == 0usize && a.1 == 3usize
    let b = locate("abbaxbab".as_bytes(), "xx".as_bytes())
    assert b.0 == 8usize && b.1 == 0usize
    """),
    "gap_subsequence": ("align", """
    let mut dst = [99usize; 4]
    let mut tmp = [0usize; 3]
    assert align("aaaaa".as_bytes(), "aaa".as_bytes(), mut tmp, mut dst).is_err()
    assert dst[3usize] == 99usize
    assert align("aa-aa".as_bytes(), "aaa".as_bytes(), mut tmp, mut dst)? == 4usize
    let answer = [0usize,4usize,1usize,5usize]
    for i in 0usize..4usize { assert dst[i] == answer[i] }
    """),
    "prefix_match": ("lengths", """
    let mut dst = [9usize; 7]
    assert lengths("aaabaaa".as_bytes(), mut dst)? == 7usize
    let answer = [7usize,2usize,1usize,0usize,3usize,2usize,1usize]
    for i in 0usize..7usize { assert dst[i] == answer[i] }
    """),
    "suffix_overlap": ("adjacent", """
    let mut rank = [0usize; 6]
    let mut dst = [9usize; 6]
    let bad = [5usize,1usize,3usize,0usize,4usize,2usize]
    assert adjacent("banana".as_bytes(), bad, mut rank, mut dst).is_err()
    for i in 0usize..6usize { assert dst[i] == 9usize }
    let order = [5usize,3usize,1usize,0usize,4usize,2usize]
    assert adjacent("banana".as_bytes(), order, mut rank, mut dst)? == 6usize
    let answer = [0usize,1usize,3usize,0usize,0usize,2usize]
    for i in 0usize..6usize { assert dst[i] == answer[i] }
    """),
    "unique_span": ("longest", """
    let a = longest("abcabcabc".as_bytes())
    assert a.0 == 0usize && a.1 == 3usize
    let b = longest([255u8,0u8,255u8,254u8])
    assert b.0 == 1usize && b.1 == 3usize
    """),
    "window_cardinality": ("distinct", """
    let mut dst = [7usize; 3]
    assert distinct("baabb".as_bytes(), 0usize, mut dst).is_err()
    assert distinct("baabb".as_bytes(), 7usize, mut dst)? == 0usize
    assert dst[0usize] == 7usize
    assert distinct("baabb".as_bytes(), 3usize, mut dst)? == 3usize
    for i in 0usize..3usize { assert dst[i] == 2usize }
    """),
}


class SequenceDocs(unittest.TestCase):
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
