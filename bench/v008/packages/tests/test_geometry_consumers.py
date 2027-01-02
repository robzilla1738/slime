"""External geometry clients use independent integer reference implementations."""
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {"convex_hull":"wrap","point_polygon":"classify","nearest_site":"assign","line_reduce":"corners","grid_ray":"traverse","rectangle_union":"area","pareto_front":"front","segment_hits":"contacts","path_frechet":"distance","polygon_simple":"simple"}


def literal(data, kind="i32"):
    return "[" + ", ".join(f"{x}{kind}" for x in data) + "]"


def turn(p,q,r):
    return (q[0]-p[0])*(r[1]-p[1]) - (r[0]-p[0])*(q[1]-p[1])


def on(p,q,r):
    return turn(p,q,r)==0 and all(min(a,b)<=x<=max(a,b) for a,b,x in zip(p,q,r))


def hit(a,b,c,d):
    if any([on(a,b,c),on(a,b,d),on(c,d,a),on(c,d,b)]):
        return True
    return turn(a,b,c)*turn(a,b,d)<0 and turn(c,d,a)*turn(c,d,b)<0


def reference(name, n, rng):
    def points(k):
        return [(rng.randint(-9,9), rng.randint(-9,9)) for _ in range(k)]
    def packed(path):
        return literal([z for p in path for z in p], "i16")
    a,b = points(n), points(n//2+1)
    x,y = packed(a), packed(b)
    kind = "usize"
    if name == "convex_hull":
        def chain(seq):
            h = []
            for p in seq:
                while len(h)>1 and turn(*h[-2:],p)<=0:
                    h.pop()
                h.append(p)
            return h[:-1]
        s = sorted(set(a))
        hull = chain(s)+chain(s[::-1]) or s
        out = [a.index(p) for p in hull]
        call = f"wrap({x}, mut dst)"
    elif name == "point_polygon":
        from fractions import Fraction
        p,q = b[0]
        edges = list(zip(a,a[1:]+a[:1]))
        crossings = sum(u+Fraction((w-u)*(q-v),z-v)>p
                        for (u,v),(w,z) in edges if (v>q)!=(z>q))
        value = 2 if any(on(c,d,b[0]) for c,d in edges) else crossings%2
        return f"assert classify({x}, {p}i16, {q}i16)? == {value}u8"
    elif name == "nearest_site":
        out = [min(range(len(b)), key=lambda i:sum((u-v)**2 for u,v in zip(p,b[i]))) for p in a]
        call = f"assign({x}, {y}, mut dst)"
    elif name == "line_reduce":
        out = []
        for i,p in enumerate(a):
            if out and a[out[-1]]==p:
                continue
            while len(out)>1 and on(a[out[-2]],p,a[out[-1]]):
                out.pop()
            out.append(i)
        call = f"corners({x}, mut dst)"
    elif name == "grid_ray":
        from fractions import Fraction
        from math import floor
        p,q = a[0]
        r,s = a[-1]
        cuts = sorted({Fraction(0),Fraction(1)}|{
            Fraction(2*i+1,2*k) for k in (abs(r-p),abs(s-q)) for i in range(k)})
        kind = "i16"
        out = [floor(u+Fraction(1,2)+(v-u)*(l+h)/2) for l,h in zip(cuts,cuts[1:])
               for u,v in ((p,r),(q,s))]
        call = f"traverse({p}i16, {q}i16, {r}i16, {s}i16, mut dst)"
    elif name == "rectangle_union":
        rects = [(*sorted((p,r)),*sorted((q,s))) for (p,q),(r,s) in zip(a,points(n))]
        cells = {(u,v) for l,r,b,t in rects for u in range(l,r) for v in range(b,t)}
        return f"assert area({packed(rects)})? == {len(cells)}u64"
    elif name == "pareto_front":
        out = [i for i,(p,q) in enumerate(a) if not any(u<=p and v<=q and (u,v)!=(p,q) for u,v in a)]
        call = f"front({x}, mut dst)"
    elif name == "segment_hits":
        out = [i for i,e in enumerate(zip(a,a[1:])) if hit(*e,b[0],b[-1])]
        call = f"contacts({x}, {y}[0usize], {y}[1usize], {y}[{2*len(b)-2}usize], {y}[{2*len(b)-1}usize], mut dst)"
    elif name == "path_frechet":
        from functools import cache
        @cache
        def cost(i,j):
            if i<0 or j<0:
                return 10**10
            d = max(abs(u-v) for u,v in zip(a[i],b[j]))
            return max(d,min(cost(i-1,j),cost(i,j-1),cost(i-1,j-1))) if i or j else d
        return f"let mut row = [0u32; {len(b)}]\nassert distance({x}, {y}, mut row)? == {cost(n-1,len(b)-1)}u32"
    elif name == "polygon_simple":
        edges = list(zip(a,a[1:]+a[:1]))
        ok = n>=3 and len(set(a))==n and all(not on(a[i-1],a[i],a[(i+1)%n])
            and not on(a[i],a[(i+1)%n],a[i-1]) for i in range(n)) and all(
            not hit(*edges[i],*edges[j]) for i in range(n) for j in range(i+2,n) if (i,j)!=(0,n-1))
        return f"assert simple({x})? == {str(ok).lower()}"
    else:
        raise ValueError(name)
    return f"""let mut dst = [0{kind}; {len(out)+1}]
let expected = {literal(out+[0],kind)}
assert {call}? == {len(out)}usize
for i in 0usize..expected.len() {{ assert dst[i] == expected[i] }}"""



def cases(name):
    rng = random.Random(130819)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in (1, 2, 3, 5, 11, 23, 45):
        checks = reference(name, n, rng)
        text.extend([f'test "input {n}" {{', checks, '}'])
    return "\n".join(text)


class GeometryClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "geometry_consumer"\nversion = "0.1.0"\nedition = "0.5"\n'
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
