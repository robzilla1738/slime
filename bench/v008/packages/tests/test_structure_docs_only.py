"""One external Slime client written against the ten structure READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
CLIENT = """
use range_min.{build_tree, replace_at, minimum}
use fenwick_tree.{increment, prefix_sum, range_sum}
use radix_sort.{sort_rows}
use kmp_search.{prepare, feed, start_search}
use circular_deque.{new_queue, push_front, push_back, pop_front, pop_back}
use interval_set.{insert_range, contains_time}
use bit_stream.{write_bits, read_bits}
use move_to_front.{reset_alphabet, encode_ranks, decode_ranks}
use disjoint_set.{initialize, join, component_size, connected}
use permutation.{rank, unrank, next_permutation}

test "replace equal minima in an odd length sensor series" {
    let mut tree = [0i32; 6]
    build_tree([-22i32, 99i32, -22i32], mut tree)?
    replace_at(mut tree, 0usize, 100i32)?
    assert minimum(tree, 0usize, 2usize)? == 99i32
    assert minimum(tree, 0usize, 3usize)? == -22i32
    assert replace_at(mut tree, 3usize, 1i32).is_err()
    assert minimum(tree, 2usize, 3usize)? == -22i32
}

test "overflow at an ancestor leaves earlier event counts untouched" {
    let mut totals = [0u64; 8]
    increment(mut totals, 7usize, 18446744073709551610u64)?
    increment(mut totals, 0usize, 5u64)?
    assert increment(mut totals, 2usize, 1u64).is_err()
    assert prefix_sum(totals, 4usize)? == 5u64
    assert range_sum(totals, 1usize, 7usize)? == 0u64
    assert prefix_sum(totals, 8usize)? == 18446744073709551615u64
}

test "keep row order across duplicate keys differing at byte boundaries" {
    let mut keys = [256u32, 16777216u32, 255u32, 256u32, 65535u32, 255u32]
    let mut rows = [11usize, 12usize, 13usize, 14usize, 15usize, 16usize]
    let mut tmp = [0u32; 7]
    let mut ids = [0usize; 7]
    sort_rows(mut keys, mut rows, mut tmp, mut ids)?
    let expected = [13usize, 16usize, 11usize, 14usize, 15usize, 12usize]
    for i in 0usize..6usize { assert rows[i] == expected[i] }
}

test "pattern spans empty transport chunks and overlaps itself" {
    let needle = "aaa".as_bytes()
    let mut table = [0usize; 3]
    prepare(needle, mut table)?
    let mut state = start_search()
    assert feed(needle, table, mut state, "baa".as_bytes())? == 0usize
    assert feed(needle, table, mut state, "".as_bytes())? == 0usize
    assert feed(needle, table, mut state, "aaa".as_bytes())? == 3usize
    assert state.first == 1usize && state.seen == 6usize
}

test "wrap around while draining from alternating ends" {
    let mut q = new_queue()
    let mut storage = [0i64; 2]
    push_back(mut q, mut storage, 22i64)?
    push_back(mut q, mut storage, 33i64)?
    assert pop_front(mut q, storage)? == 22i64
    push_back(mut q, mut storage, 44i64)?
    assert push_front(mut q, mut storage, -7i64).is_err()
    assert pop_back(mut q, storage)? == 44i64
    push_front(mut q, mut storage, -8i64)?
    assert pop_back(mut q, storage)? == 33i64
    assert pop_front(mut q, storage)? == -8i64
}

test "full calendar merges covered slots without spare space" {
    let mut a = [0u64; 3]
    let mut b = [0u64; 3]
    let mut n = 0usize
    for i in 0usize..3usize {
        let k = 4u64 * i.to_u64()
        n = insert_range(mut a, mut b, n, k, k + 2u64)?
    }
    assert insert_range(mut a, mut b, n, 12u64, 11u64).is_err()
    n = insert_range(mut a, mut b, n, 1u64, 9u64)?
    assert n == 1usize && a[0usize] == 0u64 && b[0usize] == 10u64
    assert contains_time(a, b, n, 7u64)? && !contains_time(a, b, n, 10u64)?
}

test "unaligned 64 bit serial number preserves both boundary nibbles" {
    let mut bytes = [165u8; 9]
    write_bits(mut bytes, 4usize, 64usize, 9223372036854775809u64)?
    assert bytes[0usize] == 168u8 && bytes[8usize] == 21u8
    assert write_bits(mut bytes, 9usize, 64usize, 0u64).is_err()
    assert read_bits(bytes, 4usize, 64usize)? == 9223372036854775809u64
}

test "carry a compression dictionary across disjoint chunks" {
    let mut enc = [0u8; 256]
    let mut dec = [0u8; 256]
    reset_alphabet(mut enc)?
    reset_alphabet(mut dec)?
    let mut a = [255u8, 0u8, 255u8]
    let mut b = [255u8, 1u8, 0u8]
    encode_ranks(mut enc, mut a)?
    encode_ranks(mut enc, mut b)?
    assert b[0usize] == 0u8 && b[1usize] == 2u8 && b[2usize] == 2u8
    decode_ranks(mut dec, mut a)?
    decode_ranks(mut dec, mut b)?
    assert b[0usize] == 255u8 && b[1usize] == 1u8 && b[2usize] == 0u8
    for i in 0usize..256usize { assert enc[i] == dec[i] }
}

test "component counts survive redundant bridge insertion" {
    let mut p = [0usize; 5]
    let mut sizes = [0usize; 5]
    initialize(mut p, mut sizes)?
    assert join(mut p, mut sizes, 0usize, 4usize)?
    assert join(mut p, mut sizes, 2usize, 3usize)?
    assert join(mut p, mut sizes, 3usize, 4usize)?
    assert !join(mut p, mut sizes, 2usize, 0usize)?
    assert connected(mut p, 4usize, 2usize)?
    assert component_size(mut p, sizes, 3usize)? == 4usize
    assert component_size(mut p, sizes, 1usize)? == 1usize
}

test "advance from the penultimate permutation of twenty elements" {
    let mut p = [0usize; 20]
    unrank(2432902008176639998u64, mut p)?
    assert next_permutation(mut p)?
    for i in 0usize..20usize { assert p[i] == 19usize - i }
    assert rank(p)? == 2432902008176639999u64
    assert unrank(2432902008176640000u64, mut p).is_err()
}
"""


class StructureDocsReview(unittest.TestCase):
    def test_external_client(self):
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp)
            (dest / "src").mkdir()
            manifest = ['[package]', 'name = "structure_client"', 'version = "0.1.0"',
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
