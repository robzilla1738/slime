"""Exercise the twelve published APIs as isolated downstream packages."""
from fractions import Fraction
from itertools import product
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]
SLIME = Path(os.environ.get("SLIME_BIN", ROOT / "target/release/slime")).resolve()


def real(x):
    return f"{float(x)}f64"


def array(xs):
    return "[" + ", ".join(map(real, xs)) + "]"


class NumericDocsReview(unittest.TestCase):
    def client(self, lib, names, test):
        with tempfile.TemporaryDirectory(dir=ROOT) as tmp:
            work = Path(tmp)
            (work / "slime.toml").write_text(f"""
[package]
name = "review_numbers"
version = "0.1.0"
edition = "0.5"
[dependencies]
{lib} = {{ path = "../packages/{lib}", capabilities = [] }}
[lib]
path = "lib.slime"
""")
            (work / "lib.slime").write_text(f'use {lib}.{{{names}}}\ntest "boundary" {{\n{test}\n}}\n')
            result = subprocess.run([SLIME, "test", ".", "--offline", "--no-record", "--json"],
                                    cwd=work, text=True, capture_output=True, timeout=12)
            self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
            report = json.loads(result.stdout)
            self.assertEqual((report["executed"], report["passed"]), (1, 1))

    def test_hampel(self):
        data = [8, 2, -3, 4, -3, -3, 17]
        expected = []
        for i, x in enumerate(data):
            window = data[max(i-2, 0):i+3]
            m = statistics.median(window)
            mad = statistics.median(abs(t-m) for t in window)
            expected.append(m if abs(x-m) > mad else x)
        self.client("hampel", "smooth", f"""
            let mut out = [99.0f64; 7]
            let mut win = [99.0f64; 5]
            smooth({array(data)}, 2usize, 1.0f64, mut out, mut win)?
            let expected = {array(expected)}
            for i in 0usize..7usize {{ assert(out[i] == expected[i]) }}
            assert(smooth({array(data)}, 2usize, -1.0f64, mut out, mut win).is_err())
        """)

    def test_holt(self):
        self.client("holt_trend", "forecast", f"""
            let a = {array([9, 5, 4, 15])}
            assert(forecast(a, 0.0f64, 0.0f64, 0usize)? == -3.0f64)
            assert(forecast(a, 1.0f64, 1.0f64, 3usize)? == 48.0f64)
            assert(forecast(a, 1.01f64, 1.0f64, 3usize).is_err())
        """)

    def test_isotonic(self):
        # Exhaustive least-squares search over contiguous partitions.
        data = [8, -2, 1, 4, 10, 4, 3]
        fits = []
        for cuts in product((0, 1), repeat=len(data)-1):
            edges = [0] + [i+1 for i, flag in enumerate(cuts) if flag] + [len(data)]
            fit = []
            for i,j in zip(edges, edges[1:]):
                fit.extend([Fraction(sum(data[i:j]),j-i)]*(j-i))
            if sorted(fit) == fit:
                fits.append((sum((a-b)**2 for a,b in zip(data,fit)), fit))
        expected = min(fits)[1]
        self.client("isotonic", "fit", f"""
            let mut out = [99.0f64; 7]
            let mut work = [77usize; 7]
            fit({array(data)}, mut out, mut work)?
            let expected = {array(expected)}
            for i in 0usize..7usize {{ assert(abs(out[i] - expected[i]) < 1e-12f64) }}
            let mut short = [99.0f64; 6]
            assert(fit({array(data)}, mut short, mut work).is_err())
        """)

    def test_kalman(self):
        # With no process noise the posterior precision accumulates independently.
        data = [12, 9, -6, 3]
        expected = [Fraction(3 + sum(data[:i]), i + 1) for i in range(1,5)]
        self.client("kalman_scalar", "filter_series", f"""
            let mut out = [99.0f64; 4]
            let v = filter_series({array(data)}, 3.0f64, 2.0f64, 0.0f64, 2.0f64, mut out)?
            assert(abs(v - 0.4f64) < 1e-12f64)
            let expected = {array(expected)}
            for i in 0usize..4usize {{ assert(abs(out[i] - expected[i]) < 1e-12f64) }}
            assert(filter_series({array(data)}, 3.0f64, 2.0f64, 0.0f64, 0.0f64, mut out).is_err())
        """)

    def test_linear_fit(self):
        x = [-4,1,3,3,8]
        y = [6,5,-1,2,0]
        m,b = statistics.linear_regression(x,y)
        self.client("linear_fit", "fit", f"""
            let (m,b) = fit({array(x)}, {array(y)})?
            assert(abs(m - ({real(m)})) < 1e-12f64)
            assert(abs(b - ({real(b)})) < 1e-12f64)
            assert(fit({array([3,3])}, {array([2,4])}).is_err())
        """)

    def test_irregular_spline(self):
        self.client("natural_spline", "prepare, sample", f"""
            let x = {array([0,1,3])}
            let y = {array([0,2,0])}
            let mut d = [99.0f64; 3]
            let mut work = [77.0f64; 3]
            prepare(x, y, mut d, mut work)?
            assert(d[0usize] == 0.0f64 && d[1usize] == -3.0f64 && d[2usize] == 0.0f64)
            assert(sample(x, y, d, 2.0f64)? == 1.75f64)
            assert(sample(x, y, d, 3.0f64)? == 0.0f64)
            assert(sample(x, y, d, 3.1f64).is_err())
        """)

    def test_polynomial(self):
        a, x = [4,3,-5,0,7,1], -2
        y = sum(c * x**i for i,c in enumerate(a))
        dy = sum(i*c * x**(i-1) for i,c in enumerate(a) if i)
        self.client("poly_eval", "evaluate", f"""
            let (y,dy) = evaluate({array(a)}, {real(x)})?
            assert(y == {real(y)} && dy == {real(dy)})
            let bad = f64.from_bits(0x7ff0000000000000u64)
            assert(evaluate([bad], 1.0f64).is_err())
        """)

    def test_quantiles(self):
        a = [4, 5, -8, 12, 5, 0]
        self.client("sample_quantile", "quantile", f"""
            let a = {array(a)}
            let mut work = [33.0f64; 6]
            assert(quantile(a,0.0f64,mut work)? == -8.0f64)
            assert(quantile(a,1.0f64,mut work)? == 12.0f64)
            assert(quantile(a,0.25f64,mut work)? == 1.0f64)
            let sorted = {array(sorted(a))}
            let original = {array(a)}
            for i in 0usize..6usize {{ assert(a[i] == original[i] && work[i] == sorted[i]) }}
            assert(quantile(a,-0.5f64,mut work).is_err())
        """)

    def test_average_ranks(self):
        x, y = [4,4,1,2,2,8], [7,6,5,4,9,7]
        rho = statistics.correlation([4.5,4.5,1,2.5,2.5,6],[4.5,3,2,1,6,4.5])
        self.client("spearman", "correlation", f"""
            let mut a = [9.0f64; 6]
            let mut b = [9.0f64; 6]
            let r = correlation({array(x)}, {array(y)}, mut a, mut b)?
            assert(abs(r - {real(rho)}) < 1e-12f64)
            assert(correlation({array(x)}, [4.0f64; 6], mut a, mut b).is_err())
        """)

    def test_all_paths(self):
        x,y = [0,4,5,6,9], [-1,1,4,9]
        def cost(i,j):
            successors = [(i+1,j), (i,j+1), (i+1,j+1)]
            return (x[i]-y[j])**2 + min((cost(a,b) for a,b in successors
                                         if a < len(x) and b < len(y)),default=0)
        self.client("time_warp", "distance", f"""
            let mut w = [77.0f64; 4]
            assert(distance({array(x)}, {array(y)}, mut w)? == {real(cost(0,0))})
            assert(distance({array(y)}, {array(x)}, mut w).is_err())
        """)

    def test_trapezoid(self):
        self.client("trapezoid", "integral", f"""
            let y = {array([4,-4,-1,4])}
            assert(integral({array([-3,-2,2,5])}, y)? == -5.5f64)
            assert(integral({array([-3,-2,-2,5])}, y).is_err())
        """)

    def test_asymmetric_bands(self):
        # Construct the RHS directly from a known solution.
        self.client("tridiagonal", "solve", f"""
            let mut out = [99.0f64; 3]
            let mut work = [99.0f64; 3]
            solve({array([2,1])}, {array([4,6,9])}, {array([-1,3])}, {array([6,2,34])}, mut out, mut work)?
            let x = {array([1,-2,4])}
            for i in 0usize..3usize {{ assert(abs(out[i] - x[i]) < 1e-12f64) }}
            assert(solve({array([2])}, {array([1,2])}, {array([1])}, {array([3,6])}, mut out, mut work).is_err())
        """)


if __name__ == "__main__":
    unittest.main()
