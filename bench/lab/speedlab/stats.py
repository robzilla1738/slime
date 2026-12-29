"""Statistics helpers for paired blocks, ranges and growth curves.

All ratios are computed from independent samples.  We never replace a
distribution with a single point estimate in reports: every reported result
carries its observed range and, for paired blocks, a block-bootstrap 95%
interval from a fixed deterministic seed.
"""
from __future__ import annotations

import math
import random


def median(values):
    vals = sorted(float(v) for v in values)
    if not vals:
        raise ValueError("median of empty sequence")
    n = len(vals)
    mid = n // 2
    if n % 2:
        return vals[mid]
    return (vals[mid - 1] + vals[mid]) / 2.0


def summarize(values) -> dict:
    vals = [float(v) for v in values]
    if not vals:
        return {"n": 0, "min": None, "max": None, "median": None, "mean": None}
    return {
        "n": len(vals),
        "min": min(vals),
        "max": max(vals),
        "median": median(vals),
        "mean": sum(vals) / len(vals),
    }


def ratio(new, old):
    if old == 0:
        return None
    return float(new) / float(old)


def paired_ratios(old_values, new_values):
    if len(old_values) != len(new_values):
        raise ValueError("paired samples must have equal lengths")
    out = []
    for old, new in zip(old_values, new_values):
        r = ratio(new, old)
        if r is not None:
            out.append(r)
    return out


def bootstrap_ci(values, resamples: int = 2000, alpha: float = 0.05, seed: int = 0x5101):
    """Percentile bootstrap interval for the median of paired ratios."""
    vals = [float(v) for v in values]
    if not vals:
        return None
    if len(vals) == 1:
        return [vals[0], vals[0]]
    rng = random.Random(seed)
    n = len(vals)
    meds = []
    for _ in range(resamples):
        sample = [vals[rng.randrange(n)] for _ in range(n)]
        meds.append(median(sample))
    meds.sort()
    lo_idx = max(0, int(math.floor((alpha / 2.0) * resamples)) - 1)
    hi_idx = min(resamples - 1, int(math.ceil((1.0 - alpha / 2.0) * resamples)) - 1)
    return [meds[lo_idx], meds[hi_idx]]


def paired_summary(old_samples, new_samples, *, resamples: int | None = 2000) -> dict:
    """Summarize old/new distributions and their paired ratios.

    `old_samples` and `new_samples` are lists of observations where index i of
    each belongs to alternating block i (old/new order was counterbalanced by
    the caller).  Set resamples=None when only the observed range is needed.
    """
    ratios = paired_ratios(old_samples, new_samples)
    summary = {
        "n": len(ratios),
        "values": ratios,
        **summarize(ratios),
    }
    summary["ci95"] = bootstrap_ci(ratios, resamples=resamples) if resamples else None
    return {
        "old": summarize(old_samples),
        "new": summarize(new_samples),
        "paired_ratio": summary,
    }


def growth_fit(sizes, values_by_size, sample_key=None, aggregate="median") -> dict:
    """Fit log(value) = a + b*log(size) over an aggregate of samples per size.

    `values_by_size` maps size -> list of observations (or list of dicts when
    `sample_key` selects a numeric field).  `aggregate` is median, min or max.
    Returns per-size summaries, slope, and 4x-input scaling ratio (computed
    from the fitted slope and reported next to the raw endpoint ratio).
    """
    points = []
    by_size = {}
    for size in sizes:
        raw = values_by_size[size]
        if sample_key is not None:
            vals = [float(item[sample_key]) for item in raw if item.get(sample_key) is not None]
        else:
            vals = [float(item) for item in raw]
        if not vals:
            by_size[str(size)] = {"n": 0}
            continue
        summary = summarize(vals)
        by_size[str(size)] = summary
        if aggregate == "min":
            value = summary["min"]
        elif aggregate == "max":
            value = summary["max"]
        else:
            value = summary["median"]
        points.append((float(size), value))
    if len(points) < 2:
        raise ValueError("growth fit needs at least two populated sizes")
    xs = [math.log(x) for x, _ in points]
    ys = [math.log(y) for _, y in points if y > 0]
    if len(ys) != len(xs) or any(y <= 0 for _, y in points):
        return {
            "points": by_size,
            "slope": None,
            "intercept": None,
            "r2": None,
            "endpoint_ratio": None,
            "scaling_4x": None,
        }
    x_mean = sum(xs) / len(xs)
    y_mean = sum(ys) / len(ys)
    denom = sum((x - x_mean) ** 2 for x in xs)
    slope = sum((x - x_mean) * (y - y_mean) for x, y in zip(xs, ys)) / denom
    intercept = y_mean - slope * x_mean
    ss_tot = sum((y - y_mean) ** 2 for y in ys)
    ss_res = sum((y - (intercept + slope * x)) ** 2 for x, y in zip(xs, ys))
    r2 = 1.0 - ss_res / ss_tot if ss_tot > 0 else 1.0
    endpoint = points[-1][1] / points[0][1] if points[0][1] > 0 else None
    return {
        "points": by_size,
        "slope": slope,
        "intercept": intercept,
        "r2": r2,
        "endpoint_ratio": endpoint,
        "scaling_4x": 4.0 ** slope,
        "size_span": points[-1][0] / points[0][0],
    }


def fmt_ms(ns) -> str:
    if ns is None:
        return "n/a"
    return f"{ns / 1e6:.3f}ms"


def pct_range(summary: dict, digits: int = 3) -> str:
    if not summary or summary.get("median") is None:
        return "n/a"
    lo = summary["min"]
    hi = summary["max"]
    med = summary["median"]
    return f"{med:.{digits}f} [{lo:.{digits}f}, {hi:.{digits}f}]"
