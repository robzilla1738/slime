#!/usr/bin/env python3
"""Score the E08 simple selection rule on held-out kernels and sizes.

Reads the raw benchmark CSV, setup timing JSON, kernel metadata and the
pre-registered protocol. Fits the rule on training cells only, then reports
held-out regret against the per-cell oracle and best fixed choice, the
trial-run fallback, and the A11 burst ratios (cold and warm).
"""
import argparse
import csv
import json
import math
import os
import random
import statistics
import sys

BACKENDS = ["scalar", "simd", "cores", "gpu"]
TIE_ORDER = {b: i for i, b in enumerate(BACKENDS)}


def median(vals):
    return statistics.median(vals)


def nearest_rank(vals, p):
    s = sorted(vals)
    if not s:
        return None
    idx = max(0, min(len(s) - 1, int(math.ceil(p * len(s))) - 1))
    return s[idx]


def geomean(vals):
    return math.exp(sum(math.log(v) for v in vals) / len(vals))


def features(kmeta, n):
    ops = kmeta["ops"]
    loads = kmeta["loads"]
    strided = kmeta["strided"]
    return [
        1.0,
        n / 1e6,
        n * ops / 1e8,
        n * loads / 1e8,
        n * strided / 1e8,
        n * math.log2(n) / 1e8,
    ]


def nnls(X, y):
    """Nonnegative least squares by projected coordinate descent."""
    m = len(X[0])
    norms = []
    for j in range(m):
        norm = math.sqrt(sum(row[j] * row[j] for row in X))
        norms.append(norm if norm > 0 else 1.0)
    Xs = [[row[j] / norms[j] for j in range(m)] for row in X]
    A = [[sum(Xs[i][a] * Xs[i][b] for i in range(len(Xs))) for b in range(m)] for a in range(m)]
    b = [sum(Xs[i][a] * y[i] for i in range(len(Xs))) for a in range(m)]
    w = [0.0] * m
    for _ in range(20000):
        max_delta = 0.0
        for j in range(m):
            num = b[j] - sum(A[j][k] * w[k] for k in range(m) if k != j)
            den = A[j][j] if A[j][j] > 0 else 1.0
            nw = num / den
            if nw < 0.0:
                nw = 0.0
            delta = abs(nw - w[j])
            if delta > max_delta:
                max_delta = delta
            w[j] = nw
        scale = max(1.0, max(abs(v) for v in w))
        if max_delta < 1e-12 * scale:
            break
    return [w[j] / norms[j] for j in range(m)]


def dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def predict(weights, feat):
    costs = {b: dot(weights[b], feat) for b in BACKENDS}
    return min(BACKENDS, key=lambda b: (costs[b], TIE_ORDER[b]))


def pick_winner(times):
    return min(BACKENDS, key=lambda b: (times[b], TIE_ORDER[b]))


def bootstrap_upper(pairs, seed, resamples):
    """pairs: [(num, den)] per cell; bootstrap upper 95% of sum(num)/sum(den)."""
    rng = random.Random(seed)
    n = len(pairs)
    if n == 0:
        return None
    vals = []
    for _ in range(resamples):
        sn = 0.0
        sd = 0.0
        for _ in range(n):
            i = rng.randrange(n)
            sn += pairs[i][0]
            sd += pairs[i][1]
        vals.append(sn / sd if sd > 0 else float("inf"))
    vals.sort()
    idx = min(len(vals) - 1, int(math.ceil(0.95 * len(vals))) - 1)
    return vals[idx]


def fit_rule(train_cells, meta):
    weights = {}
    for b in BACKENDS:
        X = [features(meta[c["kid"]], c["size"]) for c in train_cells]
        y = [c["times"][b] for c in train_cells]
        weights[b] = nnls(X, y)
    return weights


def rule_selection(weights, meta, kid, size):
    return predict(weights, features(meta[kid], size))


def eval_subset(cells, weights, meta):
    rows = []
    for c in cells:
        kid = c["kid"]
        size = c["size"]
        times = c["times"]
        winner = pick_winner(times)
        best = times[winner]
        chosen = rule_selection(weights, meta, kid, size)
        t_chosen = times[chosen]
        ratio = t_chosen / best
        rows.append({
            "kid": kid, "size": size, "times": times, "chosen": chosen,
            "winner": winner, "best": best, "t_chosen": t_chosen, "ratio": ratio,
        })
    ratios = [r["ratio"] for r in rows]
    fixed = {}
    for b in BACKENDS:
        ts = [r["times"][b] for r in rows]
        fixed[b] = {
            "geomean_ns": geomean(ts),
            "total_ns": sum(ts),
        }
    best_fixed_backend = min(BACKENDS, key=lambda b: (fixed[b]["geomean_ns"], TIE_ORDER[b]))
    bf = fixed[best_fixed_backend]
    bf_ratios = [r["times"][r["chosen"]] / r["times"][best_fixed_backend] for r in rows]
    winner_counts = {b: 0 for b in BACKENDS}
    chosen_counts = {b: 0 for b in BACKENDS}
    for r in rows:
        winner_counts[r["winner"]] += 1
        chosen_counts[r["chosen"]] += 1
    return {
        "cells": len(rows),
        "winner_accuracy": sum(1 for r in rows if r["chosen"] == r["winner"]) / len(rows),
        "within_10pct_frac": sum(1 for v in ratios if v <= 1.10) / len(rows),
        "within_25pct_frac": sum(1 for v in ratios if v <= 1.25) / len(rows),
        "geomean_ratio_to_cell_oracle": geomean(ratios),
        "mean_ratio_to_cell_oracle": sum(ratios) / len(ratios),
        "total_ratio_to_cell_oracle": sum(r["t_chosen"] for r in rows) / sum(r["best"] for r in rows),
        "p95_ratio_to_cell_oracle": nearest_rank(ratios, 0.95),
        "max_ratio_to_cell_oracle": max(ratios),
        "chosen_counts": chosen_counts,
        "oracle_winner_counts": winner_counts,
        "fixed_choices": fixed,
        "best_fixed_backend": best_fixed_backend,
        "rule_total_vs_best_fixed_total": sum(r["t_chosen"] for r in rows) / bf["total_ns"],
        "rule_geomean_vs_best_fixed_geomean": geomean([r["t_chosen"] for r in rows]) / bf["geomean_ns"],
        "within_10pct_vs_best_fixed_frac": sum(1 for v in bf_ratios if v <= 1.10) / len(rows),
        "max_ratio_vs_best_fixed": max(bf_ratios),
    }


def burst_analysis(holdout_cells, weights, meta, setup, protocol, first_samples):
    sizes = protocol["sizes"]
    base_gpu = setup["metal_device_ns"] + setup["metal_library_ns"] + setup["metal_queue_ns"]
    pipes = setup["metal_pipelines_ns"]
    buf_by_size = setup["metal_buffer_alloc_by_size_ns"]
    pool = setup["pool_spawn_ns"]

    def setup_backend(b, kid, size):
        if b in ("scalar", "simd"):
            return 0.0
        if b == "cores":
            return float(pool)
        si = sizes.index(size)
        return float(base_gpu + pipes[kid] + buf_by_size[si])

    def setup_all(kid, size):
        si = sizes.index(size)
        return float(pool + base_gpu + pipes[kid] + buf_by_size[si])

    modes = ["rule", "trial1_sample", "trial1_median"]
    bursts = protocol["metrics"]["a11_bursts"]["bursts_short"] + [protocol["metrics"]["a11_bursts"]["burst_long"]]
    seed = protocol["bootstrap_seed"]
    resamples = protocol["bootstrap_resamples"]
    out = {}
    for mode in modes:
        out[mode] = {}
        for B in bursts:
            out[mode][str(B)] = {"cold": {}, "warm": {}}
            for temp in ("cold", "warm"):
                pairs = []
                best_fixed_global_pairs = []
                cell_ratios = []
                chosen_backends = []
                for c in holdout_cells:
                    kid = c["kid"]
                    size = c["size"]
                    times = c["times"]
                    scalar_t = times["scalar"]
                    if mode == "rule":
                        winner = rule_selection(weights, meta, kid, size)
                        if temp == "cold":
                            num = setup_backend(winner, kid, size) + B * times[winner]
                        else:
                            num = B * times[winner]
                        chosen_backends.append(winner)
                    else:
                        if mode == "trial1_sample":
                            sample = first_samples[(kid, size)]
                            winner = min(BACKENDS, key=lambda b: (sample[b], TIE_ORDER[b]))
                            trial_cost = sum(sample[b] for b in BACKENDS)
                        else:
                            winner = pick_winner(times)
                            trial_cost = sum(times[b] for b in BACKENDS)
                        chosen_backends.append(winner)
                        if temp == "cold":
                            num = setup_all(kid, size) + trial_cost + (B - 1) * times[winner]
                        else:
                            num = trial_cost + (B - 1) * times[winner]
                    if B in protocol["metrics"]["a11_bursts"]["bursts_short"]:
                        den = B * scalar_t
                    else:
                        if temp == "cold":
                            den = min(setup_backend(b, kid, size) + B * times[b] for b in BACKENDS)
                        else:
                            den = min(B * times[b] for b in BACKENDS)
                    pairs.append((num, den))
                    cell_ratios.append(num / den)
                agg = sum(p[0] for p in pairs) / sum(p[1] for p in pairs)
                ub = bootstrap_upper(pairs, seed, resamples)
                out[mode][str(B)][temp] = {
                    "aggregate_ratio": agg,
                    "bootstrap_upper_95": ub,
                    "worst_cell_ratio": max(cell_ratios),
                    "p95_cell_ratio": nearest_rank(cell_ratios, 0.95),
                    "within_1_10_frac": sum(1 for r in cell_ratios if r <= 1.10) / len(cell_ratios),
                    "selected_counts": {b: chosen_backends.count(b) for b in BACKENDS},
                }
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--raw", required=True)
    ap.add_argument("--setup", required=True)
    ap.add_argument("--meta", required=True)
    ap.add_argument("--protocol", required=True)
    ap.add_argument("--outdir", required=True)
    args = ap.parse_args()

    meta_json = json.load(open(args.meta))
    meta = {k["id"]: k for k in meta_json["kernels"]}
    protocol = json.load(open(args.protocol))
    setup = json.load(open(args.setup))
    os.makedirs(args.outdir, exist_ok=True)

    raw = list(csv.DictReader(open(args.raw)))
    if not raw:
        print("empty raw CSV", file=sys.stderr)
        return 1
    build_ids = sorted(set(r["build_id"] for r in raw))
    hosts = sorted(set(r["host"] for r in raw))
    if len(build_ids) != 1 or len(hosts) != 1:
        print(f"multiple build ids or hosts: {build_ids} {hosts}", file=sys.stderr)
        return 1
    if any(r["verified"] != "1" for r in raw):
        print("unverified measurement rows present", file=sys.stderr)
        return 1

    samples = {}
    first_samples = {}
    row_count = 0
    for r in raw:
        kid = int(r["kernel_id"])
        size = int(r["size"])
        b = r["backend"]
        trial = int(r["trial"])
        val = float(r["ns_per_call"])
        samples.setdefault((kid, size, b), []).append((trial, val))
        if trial == 0:
            first_samples.setdefault((kid, size), {})[b] = val
        row_count += 1

    sizes = protocol["sizes"]
    kernels = list(range(30))
    trials_expected = protocol["measurement"]["trials"]
    for kid in kernels:
        for size in sizes:
            for b in BACKENDS:
                key = (kid, size, b)
                if key not in samples:
                    print(f"missing cell {key}", file=sys.stderr)
                    return 1
                if len(samples[key]) != trials_expected:
                    print(f"cell {key} has {len(samples[key])} trials, expected {trials_expected}", file=sys.stderr)
                    return 1
            for b in BACKENDS:
                if b not in first_samples[(kid, size)]:
                    print(f"missing first trial sample {kid},{size},{b}", file=sys.stderr)
                    return 1

    train_kernels = set(protocol["kernels"]["train_ids"])
    holdout_kernels = set(protocol["kernels"]["holdout_ids"])
    train_sizes = {sizes[i] for i in protocol["sizes_train_indices"]}
    holdout_sizes = {sizes[i] for i in protocol["sizes_holdout_indices"]}
    assert train_kernels | holdout_kernels == set(kernels)
    assert not (train_kernels & holdout_kernels)
    assert train_sizes | holdout_sizes == set(sizes)
    assert not (train_sizes & holdout_sizes)

    cells = []
    medians = {}
    for kid in kernels:
        for size in sizes:
            times = {b: median([v for _, v in samples[(kid, size, b)]]) for b in BACKENDS}
            medians[(kid, size)] = times
            cells.append({
                "kid": kid, "size": size, "times": times,
                "kmeta": meta[kid],
            })

    def is_train_k(c):
        return c["kid"] in train_kernels

    def is_train_s(c):
        return c["size"] in train_sizes

    train_cells = [c for c in cells if is_train_k(c) and is_train_s(c)]
    holdout_primary = [c for c in cells if c["kid"] in holdout_kernels and c["size"] in holdout_sizes]
    holdout_k_train_s = [c for c in cells if c["kid"] in holdout_kernels and c["size"] in train_sizes]
    train_k_holdout_s = [c for c in cells if c["kid"] in train_kernels and c["size"] in holdout_sizes]
    holdout_k_all_s = [c for c in cells if c["kid"] in holdout_kernels]
    all_cells = cells

    weights = fit_rule(train_cells, meta)
    evaluations = {
        "train_in_sample": eval_subset(train_cells, weights, meta),
        "primary_holdout_unseen_kernel_and_size": eval_subset(holdout_primary, weights, meta),
        "holdout_kernels_seen_sizes": eval_subset(holdout_k_train_s, weights, meta),
        "seen_kernels_holdout_sizes": eval_subset(train_k_holdout_s, weights, meta),
        "holdout_kernels_all_sizes": eval_subset(holdout_k_all_s, weights, meta),
        "all_cells_including_train": eval_subset(all_cells, weights, meta),
    }

    # Oracle rule control and always-single-backend controls on primary holdout.
    oracle_metrics = {
        "winner_accuracy": 1.0,
        "within_10pct_frac": 1.0,
        "geomean_ratio_to_cell_oracle": 1.0,
        "max_ratio_to_cell_oracle": 1.0,
    }
    fixed_primary = evaluations["primary_holdout_unseen_kernel_and_size"]["fixed_choices"]

    bursts = burst_analysis(holdout_primary, weights, meta, setup, protocol, first_samples)

    # Global best fixed backend for 1000-call comparator (geomean winner over holdout cells).
    gm = {}
    for b in BACKENDS:
        gm[b] = geomean([c["times"][b] for c in holdout_primary])
    global_best_fixed = min(BACKENDS, key=lambda b: (gm[b], TIE_ORDER[b]))

    # Cell medians table.
    with open(os.path.join(args.outdir, "cell_medians.csv"), "w", newline="") as f:
        w = csv.writer(f)
        w.writerow([
            "kernel_id", "kernel_name", "category", "ops", "loads", "strided",
            "size", "kernel_split", "size_split",
            "scalar_ns", "simd_ns", "cores_ns", "gpu_ns", "winner", "best_ns",
            "rule_choice", "rule_ratio",
        ])
        for c in cells:
            kid = c["kid"]
            size = c["size"]
            times = c["times"]
            winner = pick_winner(times)
            chosen = rule_selection(weights, meta, kid, size)
            w.writerow([
                kid, meta[kid]["name"], meta[kid]["category"], meta[kid]["ops"],
                meta[kid]["loads"], meta[kid]["strided"], size,
                "train" if kid in train_kernels else "holdout",
                "train" if size in train_sizes else "holdout",
                f"{times['scalar']:.3f}", f"{times['simd']:.3f}",
                f"{times['cores']:.3f}", f"{times['gpu']:.3f}",
                winner, f"{times[winner]:.3f}", chosen, f"{times[chosen] / times[winner]:.5f}",
            ])

    summary = {
        "build_ids": build_ids,
        "hosts": hosts,
        "raw_rows": row_count,
        "trials": trials_expected,
        "protocol": protocol,
        "setup": setup,
        "rule_weights": weights,
        "rule_feature_names": protocol["rule"]["features"],
        "evaluations": evaluations,
        "oracle_control": oracle_metrics,
        "fixed_choice_controls_primary_holdout": fixed_primary,
        "global_best_fixed_backend": global_best_fixed,
        "global_best_fixed_geomean_ns": gm,
        "a11_bursts_primary_holdout": bursts,
    }
    with open(os.path.join(args.outdir, "summary.json"), "w") as f:
        json.dump(summary, f, indent=2, sort_keys=True)
        f.write("\n")

    lines = []
    lines.append("# E08 held-out scoring summary")
    lines.append("")
    lines.append(f"Build: `{build_ids[0]}`; host: `{hosts[0]}`; raw rows: {row_count}; trials per cell: {trials_expected}")
    lines.append("")
    lines.append("## Rule weights (nonnegative least squares on 17 train kernels x 6 train sizes = 102 cells)")
    lines.append("")
    lines.append("Features: " + ", ".join(f"`{x}`" for x in protocol["rule"]["features"]))
    lines.append("")
    lines.append("| Backend | " + " | ".join(f"w{i}" for i in range(len(protocol["rule"]["features"]))) + " |")
    lines.append("| --- | " + " | ".join("---:" for _ in protocol["rule"]["features"]) + " |")
    for b in BACKENDS:
        lines.append(f"| {b} | " + " | ".join(f"{v:.6g}" for v in weights[b]) + " |")
    lines.append("")
    lines.append("## Evaluation subsets")
    lines.append("")
    lines.append("| Subset | Cells | Winner acc | <=1.10 | Geo ratio vs cell oracle | Max ratio | Total vs best fixed total | Fixed choice |")
    lines.append("| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |")
    for name in [
        "train_in_sample",
        "primary_holdout_unseen_kernel_and_size",
        "holdout_kernels_seen_sizes",
        "seen_kernels_holdout_sizes",
        "holdout_kernels_all_sizes",
        "all_cells_including_train",
    ]:
        m = evaluations[name]
        lines.append(
            f"| `{name}` | {m['cells']} | {m['winner_accuracy']:.3f} | "
            f"{m['within_10pct_frac']:.3f} | {m['geomean_ratio_to_cell_oracle']:.4f} | "
            f"{m['max_ratio_to_cell_oracle']:.3f} | {m['rule_total_vs_best_fixed_total']:.4f} | "
            f"{m['best_fixed_backend']} |"
        )
    lines.append("")
    lines.append("## Fixed-choice controls on primary holdout (13 unseen kernels x 4 unseen sizes = 52 cells)")
    lines.append("")
    lines.append("| Backend | Geomean ns | Total ns |")
    lines.append("| --- | ---: | ---: |")
    for b in BACKENDS:
        fc = fixed_primary[b]
        lines.append(f"| {b} | {fc['geomean_ns']:.1f} | {fc['total_ns']:.1f} |")
    lines.append("")
    lines.append(f"Best fixed choice by geometric mean: `{evaluations['primary_holdout_unseen_kernel_and_size']['best_fixed_backend']}`; "
                 f"global best fixed backend for 1000-call comparator: `{global_best_fixed}`.")
    lines.append("")
    lines.append("## A11 burst ratios on primary holdout (cold includes setup once and all trial calls; warm has no setup)")
    lines.append("")
    lines.append("| Mode | Burst | Temp | Aggregate ratio | Bootstrap upper 95% | Worst cell | p95 cell | <=1.10 frac |")
    lines.append("| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: |")
    for mode in ["rule", "trial1_sample", "trial1_median"]:
        for B in [1, 8, 38, 1000]:
            for temp in ["cold", "warm"]:
                m = bursts[mode][str(B)][temp]
                lines.append(
                    f"| {mode} | {B} | {temp} | {m['aggregate_ratio']:.4f} | "
                    f"{m['bootstrap_upper_95']:.4f} | {m['worst_cell_ratio']:.3f} | "
                    f"{m['p95_cell_ratio']:.3f} | {m['within_1_10_frac']:.3f} |"
                )
    lines.append("")
    with open(os.path.join(args.outdir, "summary.md"), "w") as f:
        f.write("\n".join(lines) + "\n")
    print("\n".join(lines))
    return 0


if __name__ == "__main__":
    sys.exit(main())
