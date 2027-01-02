"""Independent external clients for the twelve numerical packages."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[4]

CASES = {
    "hampel": ("smooth", """
    let mut out = [0.0f64; 4]
    let mut work = [0.0f64; 3]
    smooth([1.0f64,9.0f64,1.0f64,9.0f64],1usize,1.0f64,mut out,mut work)?
    assert out[0usize] == 1.0f64 && out[1usize] == 1.0f64
    assert out[2usize] == 9.0f64 && out[3usize] == 9.0f64
    assert smooth([1.0f64; 4],2usize,1.0f64,mut out,mut work).is_err()
    """),
    "holt_trend": ("forecast", """
    let data = [8.0f64,6.0f64,20.0f64]
    assert forecast(data,0.0f64,1.0f64,3usize)? == -2.0f64
    assert forecast(data,1.0f64,0.0f64,0usize)? == 20.0f64
    assert forecast(data,1.0f64,-0.1f64,0usize).is_err()
    """),
    "isotonic": ("fit", """
    let mut out = [0.0f64; 4]
    let mut sizes = [0usize; 4]
    let mut short = [0usize; 3]
    let data = [4.0f64,5.0f64,-6.0f64,5.0f64]
    fit(data,mut out,mut sizes)?
    // The 2/3 weight in the final merge is not exactly representable.
    for i in 0usize..3usize { assert abs(out[i] - 1.0f64) < 0.000000000000001f64 }
    assert out[3usize] == 5.0f64
    assert fit(data,mut out,mut short).is_err()
    """),
    "kalman_scalar": ("filter_series", """
    let mut out = [0.0f64; 2]
    let data = [2.0f64,6.0f64]
    assert filter_series(data,7.0f64,0.0f64,0.0f64,0.0f64,mut out).is_err()
    let v = filter_series(data,0.0f64,100000000000000000000.0f64,0.0f64,1.0f64,mut out)?
    assert abs(v - 0.5f64) < 0.000000001f64
    assert abs(out[1usize] - 4.0f64) < 0.000000001f64
    """),
    "linear_fit": ("fit", """
    let y = [4.0f64,8.0f64]
    assert fit([3.0f64,3.0f64],y).is_err()
    let (m,b) = fit([4503599627370497.0f64,4503599627370498.0f64],y)?
    assert m == 4.0f64
    assert b == -18014398509481984.0f64
    """),
    "natural_spline": ("prepare, sample", """
    let mut d = [0.0f64; 3]
    let mut work = [0.0f64; 3]
    let x = [-1.0f64,0.0f64,3.0f64]
    let y = [4.0f64,2.0f64,-4.0f64]
    prepare(x,y,mut d,mut work)?
    assert sample(x,y,d,3.0f64)? == -4.0f64
    assert sample(x,y,d,1.25f64)? == -0.5f64
    assert sample(x,y,d,-1.125f64).is_err()
    assert prepare([1.0f64; 3],y,mut d,mut work).is_err()
    """),
    "poly_eval": ("evaluate", """
    let (v,s) = evaluate([1.0f64,2.0f64,1.0f64],-1.0f64)?
    assert v == 0.0f64 && s == 0.0f64
    let h = 1.0e200f64
    assert evaluate([0.0f64,h],h).is_err()
    """),
    "sample_quantile": ("quantile", """
    let mut work = [0.0f64; 4]
    let x = [7.0f64,7.0f64,1.0f64,4.0f64]
    assert quantile(x,0.5f64,mut work)? == 5.5f64
    assert work[0usize] == 1.0f64 && x[0usize] == 7.0f64
    assert quantile(x,1.0f64,mut work)? == 7.0f64
    assert quantile(x,1.01f64,mut work).is_err()
    """),
    "spearman": ("correlation", """
    let mut a = [0.0f64; 4]
    let mut b = [0.0f64; 4]
    let x = [0.0f64,0.0f64,1.0f64,1.0f64]
    let y = [1.0f64,3.0f64,1.0f64,3.0f64]
    assert correlation(x,y,mut a,mut b)? == 0.0f64
    assert correlation(x,[1.0f64; 4],mut a,mut b).is_err()
    """),
    "time_warp": ("distance", """
    let mut work = [0.0f64; 3]
    let y = [4.0f64,0.0f64,3.0f64]
    assert distance([2.0f64],y,mut work)? == 9.0f64
    assert distance(y,[2.0f64],mut work)? == 9.0f64
    assert distance(y,[2.0f64; 4],mut work).is_err()
    """),
    "trapezoid": ("integral", """
    let y = [2.0f64,-2.0f64,-4.0f64]
    assert integral([-1.0f64,3.0f64,5.0f64],y)? == -6.0f64
    assert integral([1.0f64,3.0f64,3.0f64],y).is_err()
    """),
    "tridiagonal": ("solve", """
    let mut x = [0.0f64; 3]
    let mut work = [0.0f64; 3]
    let off = [-1.0f64,-1.0f64]
    solve(off,[4.0f64; 3],off,[5.0f64,-7.0f64,9.0f64],mut x,mut work)?
    assert abs(x[0usize]-1.0f64) < 0.000000001f64
    assert abs(x[1usize]+1.0f64) < 0.000000001f64
    assert abs(x[2usize]-2.0f64) < 0.000000001f64
    assert solve(off,[1.0f64; 3],off,[1.0f64; 3],mut x,mut work).is_err()
    """),
}


class NumericalEdges(unittest.TestCase):
    def test_external_clients(self):
        for name, (imports, body) in CASES.items():
            with self.subTest(name=name), tempfile.TemporaryDirectory() as folder:
                path = Path(folder)
                (path / "src").mkdir()
                manifest = ['[package]', 'name = "edge_client"', 'version = "0.1.0"',
                            'edition = "2026"', '[lib]', 'path = "src/lib.slime"', '[dependencies]',
                            f'{name} = {{ path = "{ROOT / "packages" / name}", capabilities = [] }}']
                (path / "slime.toml").write_text("\n".join(manifest) + "\n")
                source = f'use {name}.{{{imports}}}\n\ntest "edge" {{\n{body}\n}}\n'
                (path / "src/lib.slime").write_text(source)
                result = subprocess.run([os.environ.get("SLIME_BIN", ROOT / "target/release/slime"),
                                         "test", path, "--offline", "--no-record", "--json"],
                                        text=True, capture_output=True)
                self.assertEqual(result.returncode, 0, result.stderr + result.stdout)
                self.assertEqual(json.loads(result.stdout)["passed"], 1)


if __name__ == "__main__":
    unittest.main()
