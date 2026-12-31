#!/usr/bin/env python3
"""Failing-first baseline check for X09.

Passing control: pinned open fixture integrity + exact closed-form 9-point
isotropic Laplacian eigenmode verification against FP64 NumPy stepping.
Failing check (before implementation): packages/edge_science and x09_bench do not exist yet.
"""

from __future__ import annotations

import hashlib
import json
import math
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parents[3]
FIX_DIR = Path(__file__).resolve().parent / "fixtures"


def test_passing_control_fixture_and_stencil_oracle() -> None:
    manifest = json.loads((FIX_DIR / "manifest.json").read_text(encoding="utf-8"))
    img_bytes = (FIX_DIR / manifest["image_inference"]["file"]).read_bytes()
    wt_bytes = (FIX_DIR / manifest["image_inference"]["weights_file"]).read_bytes()
    assert hashlib.sha256(img_bytes).hexdigest() == manifest["image_inference"]["sha256"]
    assert hashlib.sha256(wt_bytes).hexdigest() == manifest["image_inference"]["weights_sha256"]

    # Independent analytical eigenvalue vs FP64 explicit 9-point stepping (small grid)
    h, w, r, steps = 32, 32, 0.08, 16
    m, n = 2, 3
    y = np.arange(1, h + 1, dtype=np.float64)[:, None]
    x = np.arange(1, w + 1, dtype=np.float64)[None, :]
    u0 = np.sin(m * math.pi * y / (h + 1)) * np.sin(n * math.pi * x / (w + 1))
    u = u0.copy()
    corner, axial, center = r / 6.0, 4.0 * r / 6.0, 1.0 - 20.0 * r / 6.0
    for _ in range(steps):
        p = np.pad(u, ((1, 1), (1, 1)), mode="constant", constant_values=0.0)
        u = (
            center * p[1:-1, 1:-1]
            + axial * (p[:-2, 1:-1] + p[2:, 1:-1] + p[1:-1, :-2] + p[1:-1, 2:])
            + corner * (p[:-2, :-2] + p[:-2, 2:] + p[2:, :-2] + p[2:, 2:])
        )
    cx = math.cos(n * math.pi / (w + 1))
    cy = math.cos(m * math.pi / (h + 1))
    lam = 1.0 - 20.0 * r / 6.0 + (8.0 * r / 6.0) * (cx + cy) + (4.0 * r / 6.0) * cx * cy
    exact = (lam ** steps) * u0
    err = float(np.max(np.abs(u - exact)))
    assert err < 1e-14, f"oracle mismatch: {err}"
    print(f"control PASS: fixtures verified, 9-pt stencil eigenmode max_abs={err:.3e}")


def test_missing_x09_deliverables() -> None:
    edge_pkg = ROOT / "packages" / "edge_science" / "slime.toml"
    bench_src = ROOT / "bench" / "v010" / "x09" / "x09_bench.m"
    missing = [str(p.relative_to(ROOT)) for p in (edge_pkg, bench_src) if not p.exists()]
    if missing:
        raise AssertionError(f"X09 deliverables missing: {missing}")
    print("deliverables present")


if __name__ == "__main__":
    test_passing_control_fixture_and_stencil_oracle()
    test_missing_x09_deliverables()
