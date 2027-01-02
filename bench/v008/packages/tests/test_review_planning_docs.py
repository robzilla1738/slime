"""One external Slime client written against the ten planning READMEs."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
CLIENT = """
use interval_partition.{assign}
use weighted_schedule.{optimum}
use knapsack_01.{maximize}
use coin_change.{fewest}
use increasing_chain.{longest}
use batch_capacity.{capacity}
use stock_span.{spans}
use inversion_count.{inversions}
use largest_rectangle.{rectangle}
use subarray_peak.{peak}

test "prefer lowest free room even if another has been vacant longer" {
    let mut out = [99usize; 6]
    let mut free = [99u32; 5]
    let starts = [1u32, 2u32, 3u32, 8u32, 9u32]
    let ends = [8u32, 4u32, 10u32, 12u32, 11u32]
    assert assign(starts, ends, mut out, mut free)? == 3usize
    let expected = [0usize, 1usize, 2usize, 0usize, 1usize, 99usize]
    for i in 0usize..6usize { assert out[i] == expected[i] }
}

test "equal finishes and touching endpoints support wide reward" {
    let mut work = [99u64; 5]
    let start = [1u32, 0u32, 5u32, 3u32]
    let end = [5u32, 5u32, 7u32, 8u32]
    let value = [1u32, 4294967295u32, 4u32, 4294967295u32]
    assert optimum(start, end, value, mut work)? == 4294967299u64
    assert optimum([5u32], [5u32], [7u32], mut work).is_err()
}

test "zero-weight items count once each even at zero capacity" {
    let mut work = [99u64; 5]
    let weights = [0u32, 2u32, 0u32, 3u32]
    let values = [4u32, 11u32, 5u32, 10u32]
    assert maximize(weights, values, 4usize, mut work)? == 20u64
    assert maximize(weights, values, 0usize, mut work)? == 9u64
}

test "unreachable odd totals and repeated denominations" {
    let mut work = [99usize; 13]
    let coins = [10u32, 6u32, 6u32, 4u32]
    assert fewest(coins, 12usize, mut work)? == Some(2usize)
    assert fewest(coins, 11usize, mut work)?.is_none()
    assert fewest(coins, 0usize, mut work)? == Some(0usize)
    assert fewest([0u32], 1usize, mut work).is_err()
}

test "equal tails replace the stored index but preserve predecessors" {
    let mut indices = [99usize; 7]
    let mut previous = [99usize; 7]
    let values = [2u32, 2u32, 8u32, 3u32, 3u32, 4u32, 1u32]
    assert longest(values, mut indices, mut previous)? == 3usize
    assert indices[0usize] == 1usize && indices[1usize] == 4usize && indices[2usize] == 5usize
}

test "order constrains peak load and batch sums can exceed u32" {
    assert capacity([8u32, 8u32, 2u32, 2u32], 2usize)? == 12u64
    assert capacity([4294967295u32, 0u32, 9u32], 1usize)? == 4294967304u64
    assert capacity([0u32, 0u32], 4usize)? == 0u64
    assert capacity([2u32], 0usize).is_err()
}

test "equal highs consume the entire previous span" {
    let mut out = [99usize; 7]
    let mut work = [99usize; 7]
    spans([8u32, 8u32, 3u32, 5u32, 5u32, 8u32, 1u32], mut out, mut work)?
    let expected = [1usize, 2usize, 1usize, 2usize, 3usize, 6usize, 1usize]
    for i in 0usize..7usize { assert out[i] == expected[i] }
}

test "odd length and equal keys across merge runs" {
    let mut input = [4u32, 2u32, 4u32, 2u32, 0u32]
    let mut scratch = [99u32; 5]
    assert inversions(mut input, mut scratch)? == 7u64
    let expected = [0u32, 2u32, 2u32, 4u32, 4u32]
    for i in 0usize..5usize { assert input[i] == expected[i] }
    assert inversions(mut input, mut scratch)? == 0u64
}

test "zero barrier and full-height plateau at the right edge" {
    let mut work = [99usize; 5]
    assert rectangle([7u32, 7u32, 0u32, 4294967295u32, 4294967295u32], mut work)? == 8589934590u64
    assert rectangle([0u32, 0u32, 0u32], mut work)? == 0u64
}

test "peak tie keeps leading zero but drops trailing zero" {
    let (sum, begin, end) = peak([0i32, 3i32, 0i32, -3i32, 3i32])?
    assert sum == 3i64 && begin == 0usize && end == 2usize
    let (negative, start, stop) = peak([-8i32, -2i32, -2i32])?
    assert negative == -2i64 && start == 1usize && stop == 2usize
}
"""


class PlanningDocsReview(unittest.TestCase):
    def test_external_client(self):
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp)
            (dest / "src").mkdir()
            manifest = ['[package]', 'name = "planning_client"', 'version = "0.1.0"',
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
