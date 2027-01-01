"""External relational clients use independent integer reference implementations."""
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {"outer_join":"pairs","group_sum":"aggregate","range_join":"bounds","nearest_fill":"fill","column_order":"order","pivot_count":"tabulate","csr_transpose":"transpose","fair_share":"allocate","partition_rank":"rank","interval_depth":"depth"}


def literal(data, kind="i32"):
    return "[" + ", ".join(f"{x}{kind}" for x in data) + "]"


def reference(name, n, rng):
    a = [rng.randrange(-5, 6) for _ in range(n)]
    b = [rng.randrange(-5, 6) for _ in range(n)]
    x, y = sorted(a), sorted(b)
    ids = [v % 4 for v in a]
    kind = "usize"
    prefix = ""
    if name == "outer_join":
        out = []
        for key in sorted(set(a+b)):
            left = [i+1 for i,v in enumerate(x) if v == key] or [0]
            right = [j+1 for j,v in enumerate(y) if v == key] or [0]
            for i in left:
                for j in right:
                    out.extend([i,j])
        call = f"pairs({literal(x)}, {literal(y)}, mut dst)"
    elif name == "group_sum":
        kind = "i64"
        out = [v for k in sorted(set(x)) for v in
               (k, sum(b[i] for i,key in enumerate(x) if key == k))]
        call = f"aggregate({literal(x)}, {literal(b)}, mut dst)"
    elif name == "range_join":
        out = [k for t in x for k in (sum(v<t-3 for v in y),sum(v<=t+1 for v in y))]
        call = f"bounds({literal(x)}, {literal(y)}, 3u32, 1u32, mut dst)"
    elif name == "nearest_fill":
        kind = "i32"
        flags = [rng.randrange(2) for _ in a]
        flags[n//2] = 1
        out = [a[min((j for j in range(n) if flags[j]), key=lambda j:abs(i-j))]
               for i in range(n)]
        call = f"fill({literal(a)}, {literal(flags,'u8')}, mut dst)"
    elif name == "column_order":
        out = sorted(range(n), key=lambda i:(a[i],b[i]))
        prefix = f"let mut scratch = [0usize; {n}]\n"
        call = f"order({literal(a)}, {literal(b)}, mut scratch, mut dst)"
    elif name == "pivot_count":
        observations = list(zip(ids,[v % 5 for v in b]))
        out = [observations.count((i,j)) for i in range(4) for j in range(5)]
        call = f"tabulate({literal(ids,kind)}, {literal([v%5 for v in b],kind)}, 4usize, 5usize, mut dst)"
    elif name == "csr_transpose":
        rows = [[v % 7 for j,v in enumerate(b) if ids[j] == r] for r in range(4)]
        indices = sum(rows, [])
        offsets = [len(sum(rows[:i], [])) for i in range(5)]
        cols = [[r for r,row in enumerate(rows) for v in row if v == c] for c in range(7)]
        out = [len(sum(cols[:i], [])) for i in range(8)] + sum(cols, [])
        call = f"transpose({literal(offsets,kind)}, {literal(indices,kind)}, 7usize, mut dst)"
    elif name == "fair_share":
        kind = "u32"
        w = [rng.randrange(11) for _ in a]
        w[-1] += 1
        total = rng.randrange(10000)
        out = [total*v//sum(w) for v in w]
        priority = sorted(range(n),key=lambda i:-(total*w[i]%sum(w)))
        for i in priority[:total-sum(out)]:
            out[i] += 1
        call = f"allocate({total}u32, {literal(w,kind)}, mut dst)"
    elif name == "partition_rank":
        values = sorted(zip(a,b))
        out = [1+sum(k == i and v < j for k,v in values) for i,j in values]
        call = f"rank({literal(x)}, {literal([v for k,v in values])}, mut dst)"
    elif name == "interval_depth":
        starts = sorted(min(i,j) for i,j in zip(a,b))
        ends = sorted(max(i,j)+1 for i,j in zip(a,b))
        out = [sum(i<=v<j for i,j in zip(starts,ends)) for v in x]
        call = f"depth({literal(starts)}, {literal(ends)}, {literal(x)}, mut dst)"
    else:
        raise ValueError(name)
    return f"""{prefix}let mut dst = [0{kind}; {len(out)+1}]
let expected = {literal(out+[0],kind)}
assert {call}? == {len(out)}usize
for i in 0usize..expected.len() {{ assert dst[i] == expected[i] }}"""



def cases(name):
    rng = random.Random(709024)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in (1, 2, 3, 5, 11, 23, 45):
        checks = reference(name, n, rng)
        text.extend([f'test "input {n}" {{', checks, '}'])
    return "\n".join(text)


class RelationsClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "relations_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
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
