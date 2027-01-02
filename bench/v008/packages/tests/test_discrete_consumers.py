"""External numeric and statistical clients use independent integer reference implementations."""
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {"binomial_row":"coefficients","integer_root":"roots","decimal_round":"round_units","rational_limit":"approximate","roman_numbers":"format_roman","kendall_pairs":"concordance","histogram_bins":"counts","weighted_median":"median","theil_sen":"slope","trimmed_mean":"trim","rank_auc":"wins","runs_test":"runs","cumulative_gain":"gains","confusion_scores":"score","linear_resample":"resample"}


def literal(data, kind="i32"):
    return "[" + ", ".join(f"{x}{kind}" for x in data) + "]"


def reference(name, n, rng):
    import bisect
    from fractions import Fraction
    from itertools import combinations, groupby
    import math
    import statistics
    xs = [rng.randrange(-40,41) for _ in range(n)]
    ys = [rng.randrange(5) for _ in xs]
    src = literal(xs)
    labels = literal(ys, "u32")
    kind = "u64"
    setup = ""
    if name == "binomial_row":
        out = [math.comb(n,k) for k in range(n+1)]
        call = f"coefficients({n}usize, mut dst)"
    elif name == "integer_root":
        raw = [rng.getrandbits(64) for _ in xs]
        out = [v for x in raw for v in (math.isqrt(x), x-math.isqrt(x)**2)]
        call = f"roots({literal(raw,'u64')}, mut dst)"
    elif name == "decimal_round":
        step = rng.choice([2,4,5,10,20,25,100])
        out = [round(Fraction(x,step))*step for x in xs]
        kind = "i64"
        call = f"round_units({literal(xs,'i64')}, {step}i64, mut dst)"
    elif name == "rational_limit":
        a,b = rng.randrange(10**8),rng.randrange(1,10**8)
        f = Fraction(a,b).limit_denominator(n)
        return f"""let (a,b) = approximate({a}u32, {b}u32, {n}u32)?
assert a == {f.numerator}u32 && b == {f.denominator}u32"""
    elif name == "roman_numbers":
        value = rng.randrange(1,4000)
        parts = [["","M","MM","MMM"]]
        for a,b,c in ["CDM","XLC","IVX"]:
            parts.append(["",a,a*2,a*3,a+b,b,b+a,b+a*2,b+a*3,a+c])
        out = list("".join(row[int(d)] for d,row in zip(str(value).zfill(4),parts)).encode())
        kind = "u8"
        call = f"format_roman({value}u32, mut dst)"
    elif name == "kendall_pairs":
        pairs = [(a-c)*(b-d) for (a,b),(c,d) in combinations(zip(xs,ys),2)]
        yes,no = sum(v>0 for v in pairs),sum(v<0 for v in pairs)
        return f"""let (a,b,t) = concordance({src}, {literal(ys)})?
assert a == {yes}u64 && b == {no}u64 && t == {len(pairs)-yes-no}u64"""
    elif name == "histogram_bins":
        edges = sorted(rng.sample(range(-50,51), n))
        out = [0]*(n+1)
        for x in xs: out[bisect.bisect_right(edges,x)] += 1
        call = f"counts({src}, {literal(edges)}, mut dst)"
    elif name == "weighted_median":
        ys[0] += 1
        expanded = [x for x,y in zip(xs,ys) for _ in range(y)]
        return f"assert median({src}, {literal(ys,'u32')})? == {statistics.median_low(expanded)}i32"
    elif name == "theil_sen":
        xs += [12]
        rates = [Fraction(xs[j]-xs[i],j-i) for i,j in combinations(range(len(xs)),2)]
        slope = float(statistics.median(rates))
        return f"""let mut tmp = [0.0f64; {len(rates)}]
let got = slope({literal(xs)}, mut tmp)?
assert got >= {slope-0.00000001:.10f}f64 && got <= {slope+0.00000001:.10f}f64"""
    elif name == "trimmed_mean":
        cut = n//4
        return f"""let mut work = [0i32; {n}]
let (sum,count) = trim({src}, {cut}usize, mut work)?
assert sum == {sum(sorted(xs)[cut:n-cut])}i64 && count == {n-2*cut}usize"""
    elif name == "rank_auc":
        pos,neg = xs+[0],ys+[1]
        wins = sum(2*(x>y)+(x==y) for x in pos for y in neg)
        return f"""let (a,b) = wins({literal(pos)}, {literal(neg)})?
assert a == {wins}u64 && b == {2*len(pos)*len(neg)}u64"""
    elif name == "runs_test":
        coins = [int(x>0) for x in xs]
        lengths = [len(list(g)) for _,g in groupby(coins)]
        return f"""let (r,m,k) = runs({literal(coins,'u8')})?
assert r == {len(lengths)}usize && m == {max(lengths)}usize && k == {sum(coins)}usize"""
    elif name == "cumulative_gain":
        ordered = sorted(range(n), key=lambda i: -xs[i])
        out = [sum(ys[i] for i in ordered[:k]) for k in range(1,n+1)]
        setup = f"let mut order = [0usize; {n}]\n"
        call = f"gains({src}, {labels}, mut order, mut dst)"
    elif name == "confusion_scores":
        obs = [rng.randrange(5) for _ in xs]
        out = []
        for c in range(5):
            tp = sum(x==c and y==c for x,y in zip(obs,ys))
            out += [tp,ys.count(c)-tp,obs.count(c)-tp,n-ys.count(c)-obs.count(c)+tp]
        call = f"score({literal(obs,'u32')}, {labels}, 5usize, mut dst)"
    elif name == "linear_resample":
        m = 2*n+1
        out = []
        for j in range(m):
            at = Fraction(j*(n-1),m-1)
            k = int(at)
            out.append(int(xs[k]+(at-k)*(xs[min(k+1,n-1)]-xs[k])))
        kind = "i32"
        call = f"resample({src}, {m}usize, mut dst)"
    else:
        raise ValueError(name)
    return setup + f"""let mut dst = [0{kind}; {len(out)+1}]
let expected = {literal(out+[0],kind)}
assert {call}? == {len(out)}usize
for i in 0usize..expected.len() {{ assert dst[i] == expected[i] }}"""


def cases(name):
    rng = random.Random(81877)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in (1, 2, 3, 5, 11, 23, 45):
        checks = reference(name, n, rng)
        text.extend([f'test "input {n}" {{', checks, '}'])
    return "\n".join(text)


class DiscreteClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "discrete_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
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
