"""Seeded numerical clients with independent exact, brute-force or library references."""
import functools
from fractions import Fraction
import itertools
import json
import math
import os
from pathlib import Path
import random
import statistics
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.getenv("SLIME_BIN", ROOT / "target/release/slime")).resolve()
LIBS = {
    "tridiagonal": "solve", "isotonic": "fit", "linear_fit": "fit",
    "poly_eval": "evaluate", "holt_trend": "forecast", "kalman_scalar": "filter_series",
    "time_warp": "distance", "trapezoid": "integral", "natural_spline": "prepare, sample",
    "sample_quantile": "quantile", "spearman": "correlation", "hampel": "smooth",
}


def literal(xs):
    return "["+", ".join(str(float(x))+"f64" for x in xs)+"]"


def oracle(name, n, rng):
    n += 2
    y = [rng.randint(-8,8) for _ in range(n-2)]+[1,2]
    x = list(itertools.accumulate(rng.randint(1,5) for _ in range(n)))
    code = [f"let y = {literal(y)}",f"let x = {literal(x)}"]
    scratch = lambda *names: code.extend(f"let mut {v} = [0.0f64; {n}]" for v in names)

    def compare(expr, target):
        code.append(f"assert abs({expr} - ({float(target)}f64)) < 0.000000001f64")

    def result(values):
        code.append(f"let expected = {literal(values)}")
        code.append("for i in 0usize..y.len() { assert abs(out[i]-expected[i]) < 0.000000001f64 }")

    if name == "tridiagonal":
        a,b = [rng.choice((-1,1)) for _ in x[:-1]], [rng.choice((-2,2)) for _ in x[:-1]]
        rhs = [5*z+(a[i-1]*y[i-1] if i else 0)+(b[i]*y[i+1] if i+1<n else 0)
               for i,z in enumerate(y)]
        scratch("out","work")
        code.append(f"solve({literal(a)}, [5.0f64; {n}], {literal(b)}, {literal(rhs)}, mut out, mut work)?")
        result(y)
    elif name == "isotonic":
        scratch("out")
        code.append(f"let mut sizes = [0usize; {n}]")
        code.append("fit(y, mut out, mut sizes)?")
        # Min-max formula for the least-squares monotone projection.
        result([max(min((sum(y[i:j])/(j-i)) for j in range(k+1,n+1)) for i in range(k+1)) for k in range(n)])
    elif name == "linear_fit":
        code.append("let (slope, intercept) = fit(x,y)?")
        m,b = statistics.linear_regression(x,y)
        compare("slope",m)
        compare("intercept",b)
    elif name == "poly_eval":
        code.append("let (value, derivative) = evaluate(y,-0.75f64)?")
        t = Fraction(-3,4)
        compare("value",sum(v*t**i for i,v in enumerate(y)))
        compare("derivative",sum(i*v*t**(i-1) for i,v in enumerate(y)))
    elif name == "holt_trend":
        level,trend = Fraction(y[0]),Fraction(y[1]-y[0])
        for v in y[1:]:
            old = level
            level = (v+3*(old+trend))/4
            trend = (level-old+trend)/2
        compare("forecast(y,0.25f64,0.5f64,7usize)?",level+7*trend)
    elif name == "kalman_scalar":
        scratch("out")
        code.append("let variance = filter_series(y,0.0f64,1.0f64,0.25f64,2.0f64,mut out)?")
        mean,var = Fraction(0),Fraction(1)
        estimates = []
        for v in y:
            prior = var+Fraction(1,4)
            var = 1/(1/prior+Fraction(1,2))
            mean = var*(mean/prior+Fraction(v,2))
            estimates.append(mean)
        result(estimates)
        compare("variance",var)
    elif name == "time_warp":
        @functools.cache
        def walk(i,j):
            if i < 0 or j < 0:
                return math.inf
            cost = (x[i]-y[j])**2
            return cost if i==j==0 else cost+min(walk(i-1,j),walk(i,j-1),walk(i-1,j-1))
        scratch("work")
        compare("distance(x,y,mut work)?", walk(n-1,n-1))
    elif name == "trapezoid":
        compare("integral(x,y)?",sum(Fraction((b-a)*(c+d),2) for a,b,c,d in zip(x,x[1:],y,y[1:])))
    elif name == "natural_spline":
        # Solve the interior second derivatives by exact Gaussian elimination.
        h = [b-a for a,b in itertools.pairwise(x)]
        m = [[Fraction(0)]*(n+1) for _ in x]
        m[0][0] = m[-1][-2] = Fraction(1)
        for i in range(1,n-1):
            a,b = h[i-1],h[i]
            m[i][i-1:i+2] = list(map(Fraction,(a,2*(a+b),b)))
            m[i][n] = 6*(Fraction(y[i+1]-y[i],b)-Fraction(y[i]-y[i-1],a))
        for j in range(n):
            pivot = m[j][j]
            m[j] = [v/pivot for v in m[j]]
            for i,row in enumerate(m):
                if i != j and row[j]:
                    m[i] = [a-row[j]*b for a,b in zip(row,m[j])]
        scratch("out","work")
        code.append("prepare(x,y,mut out,mut work)?")
        result([row[n] for row in m])
        i = n//2
        mid = (x[i]+x[i+1])/2
        target = (y[i]+y[i+1])/2-h[i]**2*(m[i][n]+m[i+1][n])/16
        compare(f"sample(x,y,out,{mid}f64)?",target)
    elif name == "sample_quantile":
        scratch("work")
        compare("quantile(y,0.75f64,mut work)?",statistics.quantiles(y,method="inclusive")[2])
    elif name == "spearman":
        scratch("a","b")
        def ranks(values):
            return [sum((z<v)+0.5*(z==v) for z in values) for v in values]
        x = [v%3 for v in x[:-2]]+[0,1]
        compare(f"correlation({literal(x)},y,mut a,mut b)?",statistics.correlation(ranks(x),ranks(y)))
    elif name == "hampel":
        scratch("out","work")
        code.append("smooth(y,3usize,2.0f64,mut out,mut work)?")
        expected = []
        for i,v in enumerate(y):
            win = y[max(0,i-3):i+4]
            center = statistics.median(win)
            mad = statistics.median(abs(z-center) for z in win)
            expected.append(center if abs(v-center)>2*mad else v)
        result(expected)
    else:
        raise AssertionError(name)
    return "\n".join(code)

def cases(name):
    rng = random.Random(91074)
    text = [f"use {name}.{{{LIBS[name]}}}"]
    for n in (1, 2, 3, 5, 11, 23, 45):
        checks = oracle(name, n, rng)
        text.extend([f'test "input {n+2}" {{', checks, '}'])
    return "\n".join(text)


class NumericalClients(unittest.TestCase):
    def test_consumers(self):
        for name in ["delta_frame", *LIBS]:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                (root / "src").mkdir()
                package = ROOT / "packages" / name
                (root / "slime.toml").write_text(
                    '[package]\nname = "numerical_client"\nversion = "0.1.0"\nedition = "0.5"\n'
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
