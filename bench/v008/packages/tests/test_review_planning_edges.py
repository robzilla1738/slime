"""Independent small-instance oracles for ten planning and sequence packages."""
from itertools import combinations
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
TOP = 2**32 - 1


def vector(values, ty="u32"):
    return "[" + ", ".join(f"{v}{ty}" for v in values) + "]"


def subsets(n):
    for k in range(n + 1):
        yield from combinations(range(n), k)


class PlanningReview(unittest.TestCase):
    def challenge(self, library, code):
        # Exercise the real library with a uniquely named, isolated test.
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "review.slime"
            source = ROOT / "packages" / library / "src/lib.slime"
            path.write_text(source.read_text() + '\ntest "planning review" {\n' + code + '\n}\n')
            result = subprocess.run(
                [SLIME, "test", str(path), "--filter", "planning review", "--no-record", "--json"],
                capture_output=True, text=True, timeout=20, cwd=directory,
            )
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            report = json.loads(result.stdout)
            self.assertEqual((report["executed"], report["passed"]), (1, 1))

    def test_lowest_room_after_simultaneous_release(self):
        self.challenge("interval_partition", """
            let a = [0u32, 0u32, 2u32, 4u32, 4u32, 5u32]
            let b = [4u32, 2u32, 4u32, 5u32, 8u32, 4294967295u32]
            let mut rooms = [77usize; 7]
            let mut finish = [77u32; 7]
            assert(assign(a, b, mut rooms, mut finish).unwrap() == 2usize)
            let expected = [0usize, 1usize, 1usize, 0usize, 1usize, 0usize, 77usize]
            for i in 0usize..7usize { assert(rooms[i] == expected[i]) }
            assert(finish[6usize] == 77u32)
        """)

    def test_finish_ties_and_wide_reward(self):
        intervals = [(0, 3, TOP), (1, 3, 7), (2, 4, TOP), (3, 5, TOP), (4, 7, 2), (5, 7, 4)]
        expected = max(
            sum(intervals[i][2] for i in choice)
            for choice in subsets(len(intervals))
            if all(intervals[a][1] <= intervals[b][0] for a, b in zip(choice, choice[1:]))
        )
        starts, ends, rewards = map(vector, zip(*intervals))
        self.challenge("weighted_schedule", f"""
            let mut best = [91u64; 8]
            assert(optimum({starts}, {ends}, {rewards}, mut best).unwrap() == {expected}u64)
            assert(best[7usize] == 91u64)
        """)

    def test_zero_weight_items_selected_once(self):
        weights = [0, 3, 0, 2, 2, 5]
        rewards = [TOP, 8, TOP, 7, 6, 1]
        checks = []
        for limit in (0, 4, 5):
            best = max(
                sum(rewards[i] for i in subset) for subset in subsets(len(weights))
                if sum(weights[i] for i in subset) <= limit
            )
            checks.append(f"assert(maximize({vector(weights)}, {vector(rewards)}, {limit}usize, mut work).unwrap() == {best}u64)")
        self.challenge("knapsack_01", "let mut work = [88u64; 6]\n" + "\n".join(checks))

    def test_exact_change_and_absence(self):
        self.challenge("coin_change", """
            let mut work = [88usize; 17]
            let coins = [8u32, 6u32, 2u32, 6u32, 4294967295u32]
            assert(fewest(coins, 12usize, mut work).unwrap().unwrap() == 2usize)
            assert(fewest(coins, 13usize, mut work).unwrap().is_none())
            assert(fewest(coins, 0usize, mut work).unwrap().unwrap() == 0usize)
            assert(fewest([0u32, 2u32], 0usize, mut work).is_err())
        """)

    def test_duplicate_tail_reconstruction(self):
        self.challenge("increasing_chain", """
            let data = [4u32, 1u32, 1u32, 7u32, 2u32, 2u32, 5u32, 5u32]
            let mut chain = [77usize; 9]
            let mut links = [77usize; 9]
            assert(longest(data, mut chain, mut links).unwrap() == 3usize)
            assert(chain[0usize] == 2usize)
            assert(chain[1usize] == 5usize)
            assert(chain[2usize] == 7usize)
            assert(chain[8usize] == 77usize)
            assert(links[8usize] == 77usize)
        """)

    def test_cut_enumeration_with_empty_jobs(self):
        data = [TOP, 0, 9, TOP, 0, 7, 0, TOP]
        checks = []
        for k in (1, 2, 3, 9):
            best = min(
                max(sum(data[i:j]) for i, j in zip((0, *cuts), (*cuts, len(data))))
                for cuts in combinations(range(1, len(data)), min(k, len(data)) - 1)
            )
            checks.append(f"assert(capacity({vector(data)}, {k}usize).unwrap() == {best}u64)")
        self.challenge("batch_capacity", "\n".join(checks))

    def test_plateaus_with_taller_barriers(self):
        data = [TOP, 0, 1, 1, 0, 1, TOP, TOP, 0]
        expected = [
            i - max((j for j in range(i) if data[j] > x), default=-1) for i, x in enumerate(data)
        ]
        self.challenge("stock_span", f"""
            let mut out = [11usize; 10]
            let mut stack = [11usize; 10]
            assert(spans({vector(data)}, mut out, mut stack).is_ok())
            let expected = {vector([*expected, 11], "usize")}
            for i in 0usize..10usize {{ assert(out[i] == expected[i]) }}
            assert(stack[9usize] == 11usize)
        """)

    def test_ragged_merge_and_duplicate_keys(self):
        data = [TOP, 1, 3, 2, 7, 0, 3, 0, TOP]
        count = sum(x > y for x, y in combinations(data, 2))
        self.challenge("inversion_count", f"""
            let mut data = {vector(data)}
            let mut tmp = [91u32; 10]
            assert(inversions(mut data, mut tmp).unwrap() == {count}u64)
            let expected = {vector(sorted(data))}
            for i in 0usize..9usize {{ assert(data[i] == expected[i]) }}
            assert(tmp[9usize] == 91u32)
            assert(inversions(mut data, mut tmp).unwrap() == 0u64)
        """)

    def test_histogram_all_windows(self):
        checks = []
        for data in ([0, TOP, TOP, 0, TOP], [3, 6, 4, 5, 3, 3], [1, 2, 3, 4, 5, 6]):
            area = max(min(data[i:j]) * (j - i) for i, j in combinations(range(len(data) + 1), 2))
            checks.append(f"assert(rectangle({vector(data)}, mut stack).unwrap() == {area}u64)")
        self.challenge("largest_rectangle", "let mut stack = [99usize; 6]\n" + "\n".join(checks))

    def test_peak_ties_and_negative_extremes(self):
        checks = []
        for n, data in enumerate(([0, 5, 0, -5, 5], [-2**31, -4, -4], [2**31 - 1, 2**31 - 1, 0])):
            total, start, end = max(
                (sum(data[i:j]), -i, -j) for i, j in combinations(range(len(data) + 1), 2)
            )
            checks.extend([
                f"let (s{n}, a{n}, b{n}) = peak({vector(data, 'i32')}).unwrap()",
                f"assert(s{n} == {total}i64 && a{n} == {-start}usize && b{n} == {-end}usize)",
            ])
        self.challenge("subarray_peak", "\n".join(checks))


if __name__ == "__main__":
    unittest.main()
