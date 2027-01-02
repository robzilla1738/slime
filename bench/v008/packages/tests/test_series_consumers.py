"""Check data and signal libraries against independent Python results."""
from bisect import bisect_right
from itertools import accumulate
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
CLIENTS = {
    "rolling_bounds": ("extrema", "u8", "u8"),
    "window_quantile": ("select_rank", "u8", "u8"),
    "asof_join": ("backward", "u64", "usize"),
    "sessionize": ("groups", "u64", "usize"),
    "dense_rank": ("rank", "u8", "usize"),
    "delta_frame": ("encode, decode", "u8", "i16"),
    "haar_lift": ("forward, inverse", "i16", "i32"),
    "fir_filter": ("filter", "i16", "i64"),
    "autocorrelation": ("lags", "i16", "i64"),
    "peak_prominence": ("prominence", "i16", "u32"),
}


def literal(values, ty):
    return "[" + ", ".join(f"{a}{ty}" for a in values) + "]"


def expected_and_calls(name, xs, k):
    n = len(xs)
    windows = [xs[i:i+k] for i in range(n-k+1)]
    if name == "rolling_bounds":
        return ([min(w) for w in windows] + [max(w) for w in windows],
                f"let mut queue = [0usize; {k}]\nextrema(src, {k}usize, mut queue, mut out)?")
    if name == "window_quantile":
        r = k // 2
        return [sorted(w)[r] for w in windows], f"select_rank(src, {k}usize, {r}usize, mut out)?"
    if name == "asof_join":
        keys = sorted([x+2 for x in xs[::2]])
        return ([bisect_right(keys, x) for x in xs],
                f"let keys = {literal(keys, 'u64')}\nbackward(src, keys, mut out)?")
    if name == "sessionize":
        gaps = [int(y-x > 5) for x,y in zip(xs, xs[1:])]
        return list(accumulate(gaps, initial=0)), "groups(src, 5u64, mut out)?"
    if name == "dense_rank":
        levels = sorted(set(xs))
        return [levels.index(x) for x in xs], "let _ = rank(src, mut out)?"
    if name == "delta_frame":
        return ([x-y for x,y in zip(xs, [0]+xs)],
                f"encode(src, mut out)?\nlet mut back = [0u8; {n}]\ndecode(out, mut back)?\n"
                "for i in 0usize..back.len() { assert back[i] == src[i] }")
    if name == "haar_lift":
        lows = [(x+y)//2 for x,y in zip(xs[::2],xs[1::2])]
        highs = [y-x for x,y in zip(xs[::2],xs[1::2])]
        return (lows + (xs[-1:] if n%2 else []) + highs,
                f"forward(src, mut out)?\nlet mut back = [0i16; {n}]\ninverse(out, mut back)?\n"
                "for i in 0usize..back.len() { assert back[i] == src[i] }")
    if name == "fir_filter":
        response = [0]*(n+2)
        for i,x in enumerate(xs):
            for j,h in enumerate([2,-3,7]):
                response[i+j] += x*h
        return response, "filter(src, [2i16, -3i16, 7i16], mut out)?"
    if name == "autocorrelation":
        return [sum(x*y for x,y in zip(xs,xs[d:])) for d in range(n)], "lags(src, mut out)?"
    if name == "peak_prominence":
        result = [0]*n
        for i in range(1,n-1):
            x = xs[i]
            if x <= xs[i-1] or x <= xs[i+1]:
                continue
            left = max((j for j in range(i) if xs[j]>x), default=-1)
            right = min((j for j in range(i+1,n) if xs[j]>x), default=n)
            result[i] = x - max(min(xs[left+1:i]), min(xs[i+1:right]))
        return result, "prominence(src, mut out)?"
    raise KeyError(name)


def vectors(name):
    method, ty, output = CLIENTS[name]
    lines = [f"use {name}.{{{method}}}"]
    rng = random.Random(427139)
    for n in (1,2,3,8,17,38,97):
        xs = [rng.choice([0,1,255,rng.randrange(256)]) for _ in range(n)]
        if ty == "i16":
            xs = [rng.choice([-32768,32767,0,rng.randrange(-30000,30000)]) for _ in xs]
        if ty == "u64":
            xs = list(accumulate(x%10 for x in xs))
        expected, call = expected_and_calls(name, xs, n//3+1)
        lines += [f'test "length {n}" {{', f'let src = {literal(xs,ty)}',
                  f'let mut out = [0{output}; {len(expected)}]', call,
                  f'let expected = {literal(expected,output)}',
                  'for i in 0usize..out.len() { assert out[i] == expected[i] }', '}']
    return '\n'.join(lines)


class SeriesClients(unittest.TestCase):
    def test_series(self):
        for name in ['radix_sort', *CLIENTS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                client = Path(work)
                (client / "src").mkdir()
                package = ROOT / "packages" / name
                example = (package / "README.md").read_text().split("```slime\n",1)[1].split("```",1)[0]
                (client / "slime.toml").write_text(
                    '[package]\nname = "consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
                    f'[dependencies]\n{name} = {{ path = "{package}" }}\n')
                cases = [(example, 1)]
                if name in CLIENTS:
                    cases.append((vectors(name), 7))
                for source, n in cases:
                    (client / "src/main.slime").write_text(source)
                    p = subprocess.run([SLIME, 'test', '.', '--offline','--no-record','--json'],
                                       cwd=client, capture_output=True, text=True,timeout=45)
                    self.assertEqual(p.returncode,0,p.stderr+p.stdout)
                    report = json.loads(p.stdout)
                    self.assertEqual((report["executed"],report["passed"]),(n,n))


if __name__ == "__main__":
    unittest.main()
