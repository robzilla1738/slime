"""Compile independent Slime workloads and check four-size collection growth."""

import argparse
from dataclasses import dataclass
import hashlib
import json
import math
from pathlib import Path
import statistics
import subprocess


ROOT = Path(__file__).resolve().parents[2]
SIZES = (1024, 2048, 4096, 8192)


@dataclass(frozen=True)
class Case:
    name: str
    setup: str
    op: str
    verify: str
    curve: str = "linear"
    repeats: int = 16
    sizes: tuple = SIZES

    def source(self, index):
        return f"""
fn test_{index}(n: usize) uses {{Clock, Console}} {{
    let mut total = 0u64
    let mut sink = 0u64
    for round in 0usize..{self.repeats}usize {{
        {self.setup}
        let start = Clock.now_ns()
        {self.op}
        total += Clock.now_ns() - start
        {self.verify}
    }}
    println(total)
    println(sink)
}}
"""


VECTOR = """
let mut v: Vec<u32> = Vec.with_capacity(n)
for i in 0usize..n { v.push(i.to_u32()) }
"""

DRAIN = Case("Vec.drain", VECTOR, "let removed = v.drain(n / 4usize..n * 3usize / 4usize)", """
assert v.len() == n / 2usize && removed.len() == n / 2usize
for i in 0usize..n / 2usize {
    let expected = if i < n / 4usize { i } else { i + n / 2usize }
    assert v[i] == expected.to_u32() && removed[i] == (i + n / 4usize).to_u32()
}
sink += removed[0usize].to_u64()
""", repeats=1, sizes=(5000,10000,20000,40000))


def cases():
    yield DRAIN


def fit(case, medians):
    xs = [math.log2(n) for n in case.sizes]
    ys = [math.log2(t / (x if "log" in case.curve else 1)) for x, t in zip(xs, medians)]
    return statistics.linear_regression(xs, ys).slope


def build(cli, folder, group):
    folder.mkdir(exist_ok=True, parents=True)
    source = folder / "growth.slime"
    content = "".join(c.source(i) for i, c in enumerate(group))
    content += "pub fn main() uses { Clock, Console } {\n"
    for index, case in enumerate(group):
        for size in case.sizes:
            content += f"    test_{index}({size}usize)\n"
    source.write_text(content + "}\n")
    subprocess.run([cli,"build",source,"--release","--out",folder], check=True,
                   stdout=subprocess.DEVNULL)
    return folder / "growth"


def benchmark(binary, group, trials):
    results = []
    for _ in range(trials):
        values = subprocess.check_output([binary], timeout=90, text=True)
        sample = list(map(int, values.split()))
        if len(sample) != len(group) * 8:
            raise ValueError(f"missing timing or result: {binary}")
        results.append(sample)
    failures = []
    for i, case in enumerate(group):
        timings = [row[i*8:(i+1)*8:2] for row in results]
        hashes = [row[i*8+1:(i+1)*8:2] for row in results]
        if any(row != hashes[0] for row in hashes):
            raise ValueError(f"{case.name} returned inconsistent answers")
        medians = [statistics.median(column) for column in zip(*timings)]
        if min(medians) <= 0:
            raise ValueError(f"{case.name} below timer precision: {medians}")
        slope = fit(case,medians)
        limit = {"constant":0, "log":0, "linear":1, "nlogn":1, "quadratic":2}[case.curve]
        print(json.dumps({"op":case.name,"curve":case.curve,"sizes":case.sizes,
             "repeats":case.repeats,"median_ns":medians,"slope":slope,
             "samples":timings,"results":hashes[0]}), flush=True)
        if slope > limit + 0.25:
            failures.append(f"{case.name} slope {slope:.3f} > {limit} + 0.25")
    return failures


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=ROOT / "target/debug/slime")
    parser.add_argument("--out", type=Path, default=ROOT / "target/d01/inventory")
    parser.add_argument("--only", nargs="+")
    parser.add_argument("--trials", type=int, default=7)
    args = parser.parse_args()
    selected = [c for c in cases() if not args.only or c.name in args.only]
    if not selected or (args.only and len(selected) != len(set(args.only))):
        parser.error("missing requested collection method")
    failures = []
    for i in range(0,len(selected),10):
        group = selected[i:i+10]
        exe = build(args.cli,args.out/str(i),group)
        print(exe, hashlib.sha256(exe.read_bytes()).hexdigest(),flush=True)
        failures.extend(benchmark(exe,group,args.trials))
    if failures:
        raise SystemExit("\n".join(failures))


if __name__ == "__main__":
    main()
