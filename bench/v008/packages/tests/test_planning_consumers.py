"""Generate independent planning and sequence answers for increasing input sizes."""
import functools
import itertools
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {
    "interval_partition": "assign",
    "weighted_schedule": "optimum",
    "knapsack_01": "maximize",
    "coin_change": "fewest",
    "increasing_chain": "longest",
    "batch_capacity": "capacity",
    "stock_span": "spans",
    "inversion_count": "inversions",
    "largest_rectangle": "rectangle",
    "subarray_peak": "peak",
}


def oracle(name, n, rng):
    def literal(seq, ty="u32"):
        return "[" + ", ".join(f"{v}{ty}" for v in seq) + "]"

    items = [rng.randint(1,10) for _ in range(n)]
    values = [rng.randrange(15) for _ in items]
    start = [rng.randrange(2*n) for _ in items]
    end = [s+x for s,x in zip(start,items)]
    slots = f"let mut out = [0usize; {n}]\n"
    setup = f"let data = {literal(items)}\n"
    if name == "interval_partition":
        pairs = sorted(zip(start,end))
        a,b = zip(*pairs)
        best = max(sum(s <= t < e for s,e in pairs) for t in a)
        return slots + f"""let a = {literal(a)}
let b = {literal(b)}
let mut finish = [0u32; {n}]
assert assign(a, b, mut out, mut finish)? == {best}usize
for i in 0usize..a.len() {{
    assert out[i] < {best}usize
    for j in 0usize..i {{ if a[i] < b[j] {{ assert out[i] != out[j] }} }}
}}"""
    if name == "weighted_schedule":
        triples = sorted(zip(end,start,values))
        b,a,v = zip(*triples)
        @functools.cache
        def jobs(t):
            return max([0] + [w + jobs(e) for e,s,w in triples if s >= t])
        return f"""let mut work = [0u64; {n+1}]
assert optimum({literal(a)}, {literal(b)}, {literal(v)}, mut work)? == {jobs(0)}u64"""
    if name == "knapsack_01":
        @functools.cache
        def pick(i, remaining):
            if i == n:
                return 0
            best = pick(i+1,remaining)
            if remaining >= items[i]:
                best = max(best, values[i]+pick(i+1,remaining-items[i]))
            return best
        return setup+f"let mut work = [0u64; {n+1}]\nassert maximize(data, {literal(values)}, {n}usize, mut work)? == {pick(0,n)}u64"
    if name == "coin_change":
        frontier = {0}
        for count in range(n+1):
            if n in frontier:
                break
            frontier = {a+x for a in frontier for x in items if a+x <= n}
        call = f"fewest(data, {n}usize, mut work)?"
        return setup+f"let mut work = [0usize; {n+1}]\nassert "+(
            f"{call} == Some({count}usize)" if n in frontier else f"{call}.is_none()")
    if name == "increasing_chain":
        lengths = []
        for i,x in enumerate(items):
            lengths.append(1+max((lengths[j] for j in range(i) if items[j] < x), default=0))
        return setup+slots+f"""let mut prev = [0usize; {n}]
let count = longest(data, mut out, mut prev)?
assert count == {max(lengths)}usize
for j in 1usize..count {{
    assert out[j-1usize] < out[j]
    assert data[out[j-1usize]] < data[out[j]]
}}"""
    if name == "batch_capacity":
        groups = min(4,n)
        sums = [0,*itertools.accumulate(items)]
        @functools.cache
        def partition(i,k):
            if k == 1:
                return sums[i]
            return min(max(partition(j,k-1),sums[i]-sums[j]) for j in range(k-1,i))
        return setup+f"assert capacity(data, {groups}usize)? == {partition(n,groups)}u64"
    if name == "stock_span":
        expected = [i-max([j for j in range(i) if items[j]>x]+[-1]) for i,x in enumerate(items)]
        return setup+slots+f"""let mut stack = [0usize; {n}]
spans(data, mut out, mut stack)?
let expected = {literal(expected,"usize")}
for i in 0usize..data.len() {{ assert out[i] == expected[i] }}"""
    if name == "inversion_count":
        expected = sum(x>y for x,y in itertools.combinations(items,2))
        return setup.replace("let data","let mut data")+f"""let mut temp = [0u32; {n}]
assert inversions(mut data, mut temp)? == {expected}u64
let expected = {literal(sorted(items))}
for i in 0usize..data.len() {{ assert data[i] == expected[i] }}"""
    if name == "largest_rectangle":
        best = max((j-i)*min(items[i:j]) for i in range(n) for j in range(i+1,n+1))
        return setup+slots+f"assert rectangle(data, mut out)? == {best}u64"
    assert name == "subarray_peak"
    deltas = [x-6 for x in items]
    total,lo,hi=max((sum(deltas[i:j]),-i,-j) for i in range(n) for j in range(i+1,n+1))
    return f"""let (sum, start, end) = peak({literal(deltas,'i32')})?
assert sum == {total}i64 && start == {-lo}usize && end == {-hi}usize"""

def cases(name):
    rng = random.Random(91074)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in (1, 2, 3, 5, 11, 23, 45):
        checks = oracle(name, n, rng)
        text.extend([f'test "input {n}" {{', checks, '}'])
    return "\n".join(text)


class PlanningClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "planning_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
                    f'[dependencies]\n{name} = {{ path = "{package}" }}\n')
                self.assertTrue((package / "slime.toml").is_file(), name)
                example = (package / "README.md").read_text().split("```slime\n",1)[1].split("```",1)[0]
                inputs = [(example, 1)]
                if name in LIBS:
                    inputs.append((cases(name), 7))
                for code, count in inputs:
                    (root / "src/main.slime").write_text(code)
                    result = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                            cwd=root, text=True, capture_output=True, timeout=45)
                    self.assertEqual(result.returncode, 0, result.stderr+result.stdout)
                    report = json.loads(result.stdout)
                    self.assertEqual((report["executed"], report["passed"]), (count, count))


if __name__ == "__main__":
    unittest.main()
