"""Independent clients written using only the relations package READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "outer_join": ("pairs", """
    let mut out = [99usize; 13]
    let left = [-2i32, -2i32, 3i32]
    let right = [-2i32, -2i32, 0i32]
    assert pairs(left, right, mut out)? == 12usize
    let expected = [1usize,1usize,1usize,2usize,2usize,1usize,2usize,2usize,0usize,3usize,3usize,0usize]
    for i in 0usize..12usize { assert out[i] == expected[i] }
    assert out[12usize] == 99usize
    let mut short = [5usize; 11]
    assert pairs(left, right, mut short).is_err()
    for i in 0usize..11usize { assert short[i] == 5usize }
"""),
    "group_sum": ("aggregate", """
    let mut out = [66i64; 4]
    assert aggregate([-3i32,-3i32,9i32],[2147483647i32,2147483647i32,-3i32],mut out)? == 4usize
    assert out[0usize] == -3i64 && out[1usize] == 4294967294i64
    assert out[2usize] == 9i64 && out[3usize] == -3i64
    assert aggregate([1i32,0i32],[1i32,0i32],mut out).is_err()
    assert out[0usize] == -3i64
"""),
    "range_join": ("bounds", """
    let mut out = [90usize; 6]
    let base = [-5i32,-3i32,-3i32,2i32,2147483647i32]
    assert bounds([0i32,-4i32,2147483647i32],base,2u32,1u32,mut out).is_err()
    assert bounds([-4i32,0i32,2147483647i32],base,2u32,1u32,mut out)? == 6usize
    let expected = [0usize,3usize,3usize,3usize,4usize,5usize]
    for i in 0usize..6usize { assert out[i] == expected[i] }
"""),
    "nearest_fill": ("fill", """
    let mut out = [44i32; 7]
    let values = [0i32,2i32,0i32,0i32,0i32,-5i32,0i32]
    assert fill(values,[0u8;7],mut out).is_err()
    assert fill(values,[1u8,0u8,0u8,0u8,0u8,0u8,2u8],mut out).is_err()
    assert out[0usize] == 44i32
    assert fill(values,[0u8,1u8,0u8,0u8,0u8,1u8,0u8],mut out)? == 7usize
    for i in 0usize..4usize { assert out[i] == 2i32 }
    for i in 4usize..7usize { assert out[i] == -5i32 }
"""),
    "column_order": ("order", """
    let mut temp = [77usize; 5]
    let mut out = [88usize; 5]
    let a = [4i32,-1i32,4i32,-1i32,4i32]
    let b = [3i32,9i32,3i32,9i32,-2i32]
    assert order(a,b,mut temp,mut out)? == 5usize
    let expected = [1usize,3usize,4usize,0usize,2usize]
    for i in 0usize..5usize { assert out[i] == expected[i] }
"""),
    "pivot_count": ("tabulate", """
    let mut out = [42usize; 7]
    let a = [1usize,0usize,1usize,1usize]
    let b = [2usize,1usize,2usize,0usize]
    assert tabulate(a,b,2usize,2usize,mut out).is_err()
    for i in 0usize..7usize { assert out[i] == 42usize }
    assert tabulate(a,b,2usize,3usize,mut out)? == 6usize
    let expected = [0usize,1usize,0usize,1usize,0usize,2usize,42usize]
    for i in 0usize..7usize { assert out[i] == expected[i] }
"""),
    "csr_transpose": ("transpose", """
    let mut out = [61usize; 9]
    let offsets = [0usize,0usize,3usize,4usize]
    let columns = [3usize,3usize,0usize,3usize]
    assert transpose(offsets,columns,3usize,mut out).is_err()
    assert out[0usize] == 61usize
    assert transpose(offsets,columns,4usize,mut out)? == 9usize
    let expected = [0usize,1usize,1usize,1usize,4usize,1usize,1usize,1usize,2usize]
    for i in 0usize..9usize { assert out[i] == expected[i] }
"""),
    "fair_share": ("allocate", """
    let mut out = [55u32; 3]
    assert allocate(10u32,[0u32;3],mut out).is_err()
    assert out[0usize] == 55u32
    let big = 4294967295u32
    assert allocate(big,[big,0u32,big],mut out)? == 3usize
    assert out[0usize] == 2147483648u32 && out[1usize] == 0u32 && out[2usize] == 2147483647u32
"""),
    "partition_rank": ("rank", """
    let mut out = [0usize; 7]
    let groups = [-1i32,-1i32,-1i32,2i32,2i32,2i32,2i32]
    let score = [8i32,9i32,9i32,-1i32,-1i32,-1i32,1i32]
    assert rank(groups,score,mut out)? == 7usize
    let expected = [1usize,2usize,2usize,1usize,1usize,1usize,4usize]
    for i in 0usize..7usize { assert out[i] == expected[i] }
"""),
    "interval_depth": ("depth", """
    let mut out = [0usize; 6]
    let q = [-4i32,-3i32,0i32,0i32,2i32,3i32]
    assert depth([-3i32,-3i32,0i32],[0i32,0i32,3i32],q,mut out)? == 6usize
    let expected = [0usize,2usize,1usize,1usize,1usize,0usize]
    for i in 0usize..6usize { assert out[i] == expected[i] }
    assert depth([0i32],[0i32],q,mut out).is_err()
    assert out[1usize] == 2usize
"""),
}


class RelationsDocs(unittest.TestCase):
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
