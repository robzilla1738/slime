"""Independent consumer for the ten structures with edge and stateful cases."""

import math
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
MAX_RANK = math.factorial(20) - 1
FIELD = 0xCDEF123456789ABC
EXPECTED_BITS = ((5 << 69) | (FIELD << 5) | 5).to_bytes(9, "big")
KEYS = [1, 0xFF000000, 1, 256, 0xFF000000, 0x01010101, 65536, 0, 1, 0xFFFFFFFF]
SORTED_IDS = sorted(range(len(KEYS)), key=KEYS.__getitem__)


def array(values, suffix):
    return "[" + ", ".join(f"{x}{suffix}" for x in values) + "]"


CASES = {
    "bit_stream": ("read_bits, write_bits", f"""
    let mut data = [165u8; 9]
    write_bits(mut data, 3usize, 64usize, {FIELD}u64)?
    assert write_bits(mut data, 9usize, 64usize, 0u64).is_err()
    let expected = {array(EXPECTED_BITS, "u8")}
    for i in 0usize..9usize {{ assert data[i] == expected[i] }}
    assert read_bits(data, 3usize, 64usize)? == {FIELD}u64
    assert read_bits(data, 8usize, 65usize).is_err()
    """),
    "circular_deque": ("new_queue, push_front, push_back, pop_back, pop_front", """
    let mut data = [0i64; 2]
    let mut q = new_queue()
    for i in 0i64..13i64 {
        push_back(mut q, mut data, i)?
        push_front(mut q, mut data, -7i64)?
        assert push_front(mut q, mut data, 0i64).is_err()
        assert pop_front(mut q, data)? == -7i64
        assert pop_front(mut q, data)? == i
    }
    assert pop_back(mut q, data).is_err()
    """),
    "disjoint_set": ("initialize, join, component_size, connected", """
    let mut p = [42usize; 9]
    let mut sizes = [99usize; 9]
    initialize(mut p, mut sizes)?
    for i in 0usize..4usize {
        assert join(mut p, mut sizes, i, i + 4usize)?
    }
    for j in 5usize..8usize {
        assert join(mut p, mut sizes, j - 1usize, j)?
    }
    assert !join(mut p, mut sizes, 7usize, 0usize)?
    assert !connected(mut p, 8usize, 0usize)?
    for i in 0usize..8usize { assert component_size(mut p, sizes, i)? == 8usize }
    """),
    "fenwick_tree": ("increment, prefix_sum, range_sum", """
    let mut tree = [0u64; 9]
    increment(mut tree, 7usize, 18446744073709551613u64)?
    assert increment(mut tree, 0usize, 3u64).is_err()
    for i in 0usize..7usize { assert tree[i] == 0u64 }
    increment(mut tree, 4usize, 2u64)?
    assert range_sum(tree, 3usize, 7usize)? == 2u64
    assert prefix_sum(tree, 9usize)? == 18446744073709551615u64
    increment(mut tree, 8usize, 13u64)?
    assert prefix_sum(tree, 9usize).is_err()
    assert range_sum(tree, 0usize, 9usize).is_err()
    assert range_sum(tree, 8usize, 9usize)? == 13u64
    assert range_sum(tree, 9usize, 9usize)? == 0u64
    """),
    "interval_set": ("insert_range, contains_time", """
    let mut lo = [0u64; 4]
    let mut hi = [0u64; 4]
    let n = insert_range(mut lo, mut hi, 0usize, 19u64, 20u64)?
    let p = insert_range(mut lo, mut hi, n, 14u64, 17u64)?
    let q = insert_range(mut lo, mut hi, p, 7u64, 12u64)?
    let r = insert_range(mut lo, mut hi, q, 0u64, 1u64)?
    assert insert_range(mut lo, mut hi, r, 2u64, 3u64).is_err()
    let k = insert_range(mut lo, mut hi, r, 1u64, 14u64)?
    assert k == 2usize
    assert lo[0usize] == 0u64 && hi[0usize] == 17u64
    assert lo[1usize] == 19u64 && hi[1usize] == 20u64
    assert !contains_time(lo, hi, k, 17u64)?
    """),
    "kmp_search": ("prepare, start_search, feed", """
    let pattern = "aaabaaa".as_bytes()
    let mut table = [0usize; 7]
    prepare(pattern, mut table)?
    let mut s = start_search()
    assert feed(pattern, table, mut s, "aaaaab".as_bytes())? == 0usize
    assert feed(pattern, table, mut s, "".as_bytes())? == 0usize
    assert feed(pattern, table, mut s, "aaab".as_bytes())? == 1usize
    assert feed(pattern, table, mut s, "aaabaaa".as_bytes())? == 2usize
    assert s.first == 2usize && s.seen == 17usize
    """),
    "move_to_front": ("reset_alphabet, encode_ranks, decode_ranks", """
    let mut enc = [0u8; 256]
    let mut dec = [0u8; 256]
    reset_alphabet(mut enc)?
    reset_alphabet(mut dec)?
    let mut x = [255u8, 0u8, 254u8]
    let mut y = [254u8, 255u8, 0u8]
    encode_ranks(mut enc, mut x)?
    encode_ranks(mut enc, mut y)?
    assert x[0usize] == 255u8 && x[1usize] == 1u8 && x[2usize] == 255u8
    assert y[0usize] == 0u8 && y[1usize] == 2u8 && y[2usize] == 2u8
    decode_ranks(mut dec, mut x)?
    decode_ranks(mut dec, mut y)?
    assert y[0usize] == 254u8 && y[1usize] == 255u8 && y[2usize] == 0u8
    for i in 0usize..256usize { assert enc[i] == dec[i] }
    """),
    "permutation": ("rank, unrank, next_permutation", f"""
    let mut order = [0usize; 20]
    unrank({MAX_RANK - 1}u64, mut order)?
    assert next_permutation(mut order)?
    for i in 0usize..20usize {{ assert order[i] == 19usize - i }}
    assert rank(order)? == {MAX_RANK}u64
    assert !next_permutation(mut order)?
    assert unrank({MAX_RANK + 1}u64, mut order).is_err()
    """),
    "radix_sort": ("sort_rows", f"""
    let mut keys = {array(KEYS, "u32")}
    let mut ids = {array(range(len(KEYS)), "usize")}
    let mut scratch = [0u32; 12]
    let mut positions = [0usize; 10]
    sort_rows(mut keys, mut ids, mut scratch, mut positions)?
    let expected = {array(SORTED_IDS, "usize")}
    let sorted_keys = {array(sorted(KEYS), "u32")}
    for i in 0usize..10usize {{
        assert ids[i] == expected[i]
        assert keys[i] == sorted_keys[i]
    }}
    """),
    "range_min": ("build_tree, minimum, replace_at", """
    let mut tree = [0i32; 14]
    build_tree([8i32, -1i32, 5i32, 2i32, 3i32, -1i32, 9i32], mut tree)?
    replace_at(mut tree, 1usize, 42i32)?
    assert minimum(tree, 0usize, 5usize)? == 2i32
    assert minimum(tree, 0usize, 6usize)? == -1i32
    replace_at(mut tree, 5usize, 17i32)?
    assert replace_at(mut tree, 7usize, 0i32).is_err()
    assert minimum(tree, 4usize, 7usize)? == 3i32
    assert minimum(tree, 6usize, 7usize)? == 9i32
    """),
}


class StructureConsumers(unittest.TestCase):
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
