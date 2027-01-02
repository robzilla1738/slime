"""External sequence clients use independent integer reference implementations."""
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {"prefix_match":"lengths","border_chain":"periods","suffix_overlap":"adjacent","block_inverse":"restore","byte_mismatch":"distances","window_cardinality":"distinct","cover_window":"locate","byte_runs":"partition","unique_span":"longest","gap_subsequence":"align"}


def literal(data, kind="i32"):
    return "[" + ", ".join(f"{x}{kind}" for x in data) + "]"


def reference(name, n, rng):
    a = bytes(rng.randrange(4) for _ in range(n))
    b = bytes(rng.randrange(4) for _ in range(max(1,n//3)))
    src, needle = literal(a, 'u8'), literal(b, 'u8')
    kind = 'usize'
    if name == "prefix_match":
        out = [next((j for j in range(n-i) if a[i+j] != a[j]),n-i) for i in range(n)]
        call = f"lengths({src}, mut dst)"
    elif name == "border_chain":
        out = [next(k for k in range(1,m+1) if a[k:m] == a[:m-k]) for m in range(1,n+1)]
        call = f"periods({src}, mut dst)"
    elif name == "suffix_overlap":
        order = sorted(range(n), key=lambda i:a[i:])
        out = [0]
        for i,j in zip(order,order[1:]):
            out.append(next((k for k,(x,y) in enumerate(zip(a[i:],a[j:])) if x!=y),n-max(i,j)))
        call = f"adjacent({src}, {literal(order,kind)}, mut scratch, mut dst)"
    elif name == "block_inverse":
        kind = 'u8'
        rot = sorted(a[i:]+a[:i] for i in range(n))
        last = literal([r[-1] for r in rot],kind)
        out = list(a)
        call = f"restore({last}, {rot.index(a)}usize, mut scratch, mut dst)"
    elif name == "byte_mismatch":
        out = [sum(x!=y for x,y in zip(a[i:],b)) for i in range(n-len(b)+1)]
        call = f"distances({src}, {needle}, mut dst)"
    elif name == "window_cardinality":
        out = [len(set(a[i:i+len(b)])) for i in range(n-len(b)+1)]
        call = f"distinct({src}, {len(b)}usize, mut dst)"
    elif name == "cover_window":
        from collections import Counter
        options = [(j-i,i) for i in range(n) for j in range(i+1,n+1)
                   if Counter(a[i:j]) >= Counter(b)]
        length,start = min(options, default=(0,n))
        return f"let got = locate({src}, {needle})\nassert got.0 == {start}usize && got.1 == {length}usize"
    elif name == "byte_runs":
        from itertools import groupby
        out = [v for k,g in groupby(a) for v in (k,len(list(g)))]
        call = f"partition({src}, mut dst)"
    elif name == "unique_span":
        length, start = min((i-j,i) for i in range(n) for j in range(i+1,n+1)
                            if len(set(a[i:j])) == j-i)
        return f"let got = longest({src})\nassert got.0 == {start}usize && got.1 == {-length}usize"
    elif name == "gap_subsequence":
        out = []
        for offset in range(n):
            if a.startswith(b[:1],offset):
                end = offset+1
                for item in b[1:]:
                    next_index = a.find(bytes([item]), end)
                    if next_index == -1:
                        break
                    end = next_index+1
                else:
                    out += [offset,end]
        call = f"align({src}, {needle}, mut scratch, mut dst)"
    else:
        raise ValueError(name)
    setup = f"let mut scratch = [0usize; {n}]\n" if 'scratch' in call else ''
    return setup + f"""let mut dst = [0{kind}; {len(out)+1}]
let expected = {literal(out+[0],kind)}
assert {call}? == {len(out)}usize
for i in 0usize..expected.len() {{ assert dst[i] == expected[i] }}"""



def cases(name):
    rng = random.Random(59123)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in (1, 2, 3, 5, 11, 23, 45):
        checks = reference(name, n, rng)
        text.extend([f'test "input {n}" {{', checks, '}'])
    return "\n".join(text)


class SequenceClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "sequences_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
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
