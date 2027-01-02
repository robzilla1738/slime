"""External signal and event clients use independent integer reference implementations."""
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {"delta_zigzag":"encode, decode","timestamp_gaps":"gaps","event_dedup":"distinct","range_delta":"apply_ranges","prefix_balance":"longest","barrier_fill":"fill_depth","window_mode":"modes","recent_distinct":"stack_distance","rolling_energy":"energy","sample_hysteresis":"edges","threshold_spans":"excursions","run_median":"medians","moving_average":"smooth","quantile_buckets":"classify","rate_change":"changes"}


def literal(data, kind="i32"):
    return "[" + ", ".join(f"{x}{kind}" for x in data) + "]"


def reference(name, n, rng):
    from collections import Counter
    import itertools
    xs = [rng.randrange(-300, 301) for _ in range(n)]
    ids = [rng.randrange(5) for _ in xs]
    ts = list(itertools.accumulate(rng.randrange(6) for _ in xs))
    w = (n+1)//2
    kind = "usize"
    args = literal(xs)
    expected = []
    if name == "delta_zigzag":
        kind = "u64"
        for a,b in zip([0]+xs, xs):
            d = b-a
            expected.append(2*abs(d)-int(d<0))
    elif name == "timestamp_gaps":
        args = literal(ts,"u64") + ", 3u64"
        for a,b in zip(ts,ts[1:]):
            if b-a>3:
                expected.extend([a+1,b])
        kind = "u64"
    elif name == "event_dedup":
        args = literal(ts,"u64") + ", " + literal(ids,"u8") + ", 7u64"
        seen = {}
        for i,(t,key) in enumerate(zip(ts,ids)):
            if key not in seen or t-seen[key]>=7:
                expected.append(i)
                seen[key]=t
    elif name == "range_delta":
        kind = "i64"
        start = [rng.randrange(n) for x in xs]
        end = [rng.randrange(i,n+1) for i in start]
        args = f'{literal(start,"usize")}, {literal(end,"usize")}, {args}'
        expected = [sum(x for i,j,x in zip(start,end,xs) if i<=k<j) for k in range(n)]
    elif name == "prefix_balance":
        seq = [int(x>0) for x in xs]
        i,j = max(((i,j) for i in range(n) for j in range(i,n+1)
                   if sum(seq[i:j])*2 == j-i), key=lambda pair: pair[1]-pair[0])
        return f'let mut scratch = [0usize; {2*n+1}]\nlet (a,b) = longest({literal(seq,"u8")}, mut scratch)?\nassert a == {i}usize && b == {j}usize'
    elif name == "barrier_fill":
        heights = [abs(x) for x in xs]
        kind = "u32"
        args = literal(heights,kind)
        expected = [min(max(heights[:i+1]),max(heights[i:]))-x for i,x in enumerate(heights)]
    elif name == "window_mode":
        args = f'{literal(ids,"u8")}, {w}usize'
        kind = "u8"
        for i in range(n-w+1):
            freq = Counter(ids[i:i+w])
            expected.append(min(freq,key=lambda k:(-freq[k],k)))
    elif name == "recent_distinct":
        args = literal(ids,"u8")
        last = {}
        for i,x in enumerate(ids):
            expected.append(len(set(ids[last[x]+1:i])) if x in last else 256)
            last[x] = i
    elif name == "rolling_energy":
        args = f'{literal(xs,"i16")}, {w}usize'
        kind = "u64"
        expected = [sum(x*x for x in xs[i:i+w]) for i in range(n-w+1)]
    elif name == "sample_hysteresis":
        args += ", -80i32, 100i32"
        high = False
        for i,x in enumerate(xs):
            if x<=-80 and high or x>=100 and not high:
                high = not high
                expected.append(i)
    elif name == "threshold_spans":
        args += ", -20i32, 2usize"
        for yes,g in itertools.groupby(range(n),key=lambda i:xs[i]>=-20):
            group = list(g)
            if yes and len(group)>=2:
                expected.extend([group[0],group[-1]+1])
    elif name == "run_median":
        kind = "u8"
        y = [x%256 for x in xs]
        args = literal(ids,"u8") + ", " + literal(y,"u8")
        for _,rows in itertools.groupby(zip(ids,y),key=lambda t:t[0]):
            samples = sorted(v for k,v in rows)
            expected.append(samples[(len(samples)-1)//2])
    elif name == "moving_average":
        args += f", {w}usize"
        kind = "i32"
        expected = [int(sum(xs[i:i+w])/w) for i in range(n-w+1)]
    elif name == "quantile_buckets":
        from bisect import bisect_right
        cuts = sorted(xs[:w])
        args += ", " + literal(cuts)
        expected = [bisect_right(cuts,x) for x in xs]
    elif name == "rate_change":
        rates = [abs(x)+1 for x in xs]
        args = literal(rates,"u32")
        kind = "i64"
        expected = [int(10000*(b-a)/a) for a,b in zip(rates,rates[1:])]
    else:
        raise ValueError(name)
    size = n if name=="range_delta" else max(1,len(expected))
    lines = [f'let mut dst = [0{kind}; {size}]',
             f'assert {LIBS[name].split(",")[0]}({args}, mut dst)? == {len(expected)}usize']
    lines.extend(f'assert dst[{i}usize] == {x}{kind}' for i,x in enumerate(expected))
    if name=="delta_zigzag":
        lines.extend([f'let mut out = [0i32; {n}]', f'assert decode(dst,mut out)? == {n}usize'])
        lines.extend(f'assert out[{i}usize] == {x}i32' for i,x in enumerate(xs))
    return "\n".join(lines)



def cases(name):
    rng = random.Random(314702)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in (1, 2, 3, 5, 11, 23, 45):
        checks = reference(name, n, rng)
        text.extend([f'test "input {n}" {{', checks, '}'])
    return "\n".join(text)


class StreamClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "streams_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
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
