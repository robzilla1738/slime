"""Exact paired statistical summaries for native recording overhead benchmarks.

Preserves the historical five-pair exhaustive bootstrap alongside exact
one-sided 95% log-ratio confidence bounds using:
- Paired Student's t interval on log(record / default)
- Exact Wilcoxon signed-rank / Hodges-Lehmann interval on log(record / default)
"""
from functools import lru_cache
import itertools
import math
from statistics import mean, median, stdev

# Exact one-sided alpha = 0.05 Student's t critical values for df = 1..30.
_T95_1S = {
    1: 6.313751514800932, 2: 2.919985580355516, 3: 2.3533634348018264,
    4: 2.131846786326649, 5: 2.0150483733330233, 6: 1.9431802805153022,
    7: 1.894578605090005, 8: 1.859548037530902, 9: 1.8331129326562372,
    10: 1.8124611228116756, 11: 1.7958848187040433, 12: 1.7822875556493192,
    13: 1.7709333959867988, 14: 1.7613101357748905, 15: 1.7530503556925724,
    16: 1.7458836762762997, 17: 1.7396067260750672, 18: 1.7340636066175354,
    19: 1.729132811521367, 20: 1.7247182429207857, 21: 1.7207429028118775,
    22: 1.717144374380242, 23: 1.7138715277470473, 24: 1.7108820799094275,
    25: 1.7081407612518986, 26: 1.7056179197592727, 27: 1.7032884457221265,
    28: 1.701130934265931, 29: 1.6991270265334972, 30: 1.6972608865939571,
}


def _betacf(a, b, x):
    """Continued fraction for the regularized incomplete beta function."""
    fpmin = 1e-300
    qab, qap, qam = a + b, a + 1.0, a - 1.0
    c, d = 1.0, 1.0 - qab * x / qap
    if abs(d) < fpmin:
        d = fpmin
    d = 1.0 / d
    h = d
    for m in range(1, 201):
        m2 = 2 * m
        aa = m * (b - m) * x / ((qam + m2) * (a + m2))
        d = 1.0 + aa * d
        if abs(d) < fpmin:
            d = fpmin
        c = 1.0 + aa / c
        if abs(c) < fpmin:
            c = fpmin
        d = 1.0 / d
        h *= d * c
        aa = -(a + m) * (qab + m) * x / ((a + m2) * (qap + m2))
        d = 1.0 + aa * d
        if abs(d) < fpmin:
            d = fpmin
        c = 1.0 + aa / c
        if abs(c) < fpmin:
            c = fpmin
        d = 1.0 / d
        delta = d * c
        h *= delta
        if abs(delta - 1.0) < 1e-13:
            break
    return h


def _betai(a, b, x):
    if x <= 0.0:
        return 0.0
    if x >= 1.0:
        return 1.0
    bt = math.exp(
        math.lgamma(a + b) - math.lgamma(a) - math.lgamma(b)
        + a * math.log(x) + b * math.log1p(-x)
    )
    if x < (a + 1.0) / (a + b + 2.0):
        return bt * _betacf(a, b, x) / a
    return 1.0 - bt * _betacf(b, a, 1.0 - x) / b


def t_critical_95_1s(df):
    """Exact one-sided 95% Student's t critical value for df >= 1."""
    if df < 1:
        raise ValueError(f"degrees of freedom must be >= 1, got {df}")
    if df in _T95_1S:
        return _T95_1S[df]
    lo, hi = 1.64, 1.72
    while _betai(df / 2.0, 0.5, df / (df + hi * hi)) * 0.5 > 0.05:
        hi *= 1.5
    for _ in range(80):
        mid = 0.5 * (lo + hi)
        tail = 0.5 * _betai(df / 2.0, 0.5, df / (df + mid * mid))
        if tail > 0.05:
            lo = mid
        else:
            hi = mid
    return 0.5 * (lo + hi)


@lru_cache(maxsize=64)
def wilcoxon_lower_index(n, alpha=0.05):
    """0-based Walsh average index for the exact one-sided (1-alpha) lower bound.

    Returns the largest integer k such that P(W+ <= k) <= alpha under the exact
    null distribution of the Wilcoxon signed-rank statistic for n pairs.
    """
    if n < 5 or n > 50:
        raise ValueError(f"unsupported pair count for exact Wilcoxon CI: {n}")
    max_s = n * (n + 1) // 2
    dp = [0] * (max_s + 1)
    dp[0] = 1
    for k in range(1, n + 1):
        for s in range(max_s, k - 1, -1):
            dp[s] += dp[s - k]
    total = 1 << n
    cum = 0
    best = 0
    for k in range(max_s + 1):
        cum += dp[k]
        if cum / total <= alpha:
            best = k
        else:
            break
    return best


def _verdict(speed, tail):
    matched = tail["high"] <= 1.0
    return dict(
        record_over_default_rps=speed,
        record_over_default_p99=tail,
        within_10_percent=matched and speed["low"] >= 0.90,
        within_10_percent_p99_110=tail["high"] <= 1.10 and speed["low"] >= 0.90,
        within_3_percent=matched and speed["low"] >= 0.97,
    )


def bootstrap_summary(rows):
    """Legacy exhaustive percentile bootstrap over n paired ratios (n=5 -> 3,125 resamples)."""
    def ratios(metric):
        values = [row["record"][metric] / row["default"][metric] for row in rows]
        samples = sorted(median(draw) for draw in itertools.product(values, repeat=len(values)))
        return dict(
            median=median(values),
            low=samples[int(len(samples) * 0.025)],
            high=samples[math.ceil(len(samples) * 0.975) - 1],
        )

    return _verdict(ratios("rps"), ratios("p99_ns"))


def paired_t_summary(rows):
    """One-sided 95% Student's t interval on log(record / default)."""
    n = len(rows)
    if n < 2:
        raise ValueError(f"paired_t requires at least 2 pairs, got {n}")
    t = t_critical_95_1s(n - 1)
    root_n = math.sqrt(n)

    def bound(metric):
        diffs = [math.log(row["record"][metric] / row["default"][metric]) for row in rows]
        avg = mean(diffs)
        margin = t * stdev(diffs) / root_n
        return dict(median=math.exp(avg), low=math.exp(avg - margin), high=math.exp(avg + margin))

    return _verdict(bound("rps"), bound("p99_ns"))


def hodges_lehmann_summary(rows):
    """Exact nonparametric one-sided 95% Hodges-Lehmann interval on log(record / default)."""
    n = len(rows)
    low_idx = wilcoxon_lower_index(n, 0.05)
    high_idx = (n * (n + 1) // 2) - 1 - low_idx

    def bound(metric):
        diffs = [math.log(row["record"][metric] / row["default"][metric]) for row in rows]
        walsh = sorted((diffs[i] + diffs[j]) * 0.5 for i in range(n) for j in range(i, n))
        return dict(
            median=math.exp(median(walsh)),
            low=math.exp(walsh[low_idx]),
            high=math.exp(walsh[high_idx]),
        )

    return _verdict(bound("rps"), bound("p99_ns"))


def paired_summary(rows):
    """Primary summary: legacy bootstrap for n<=5, exact Hodges-Lehmann for n>5.

    When n > 5, preserves `paired_t`, `hodges_lehmann`, and `legacy_n5`
    (first five pairs via the original exhaustive bootstrap) alongside.
    """
    if len(rows) <= 5:
        return bootstrap_summary(rows)
    hl = hodges_lehmann_summary(rows)
    return dict(
        **hl,
        method="hodges_lehmann_1s95",
        pairs=len(rows),
        hodges_lehmann=hl,
        paired_t=paired_t_summary(rows),
        legacy_n5=bootstrap_summary(rows[:5]),
    )
