#!/usr/bin/env python3
"""Post-hoc supplementary analysis of E08 raw trials.

This does not change the pre-registered primary result in summary.json. It
computes, from the saved raw trial samples: fallback selection regret, fixed
choice regret against the per-cell oracle, minimum-statistic sensitivity,
host-noise ratios, and exploratory simple threshold rules trained only on the
training split. Label all of these as post-hoc in the evidence.
"""
import collections
import csv
import gzip
import json
import math
import statistics
import sys

sys.path.insert(0, __file__.rsplit("/", 1)[0])
import score as scoring  # noqa: E402

BACKENDS = scoring.BACKENDS
TO = scoring.TIE_ORDER


def main():
    import argparse
    ap = argparse.ArgumentParser()
    ap.add_argument("--results", required=True)
    ap.add_argument("--meta", required=True)
    ap.add_argument("--protocol", required=True)
    args = ap.parse_args()
    res = args.results
    meta = {k["id"]: k for k in json.load(open(args.meta))["kernels"]}
    proto = json.load(open(args.protocol))
    summary = json.load(open(f"{res}/summary.json"))
    weights = summary["rule_weights"]
    sizes = proto["sizes"]
    sizes_idx = {n: i for i, n in enumerate(sizes)}
    train_k = set(proto["kernels"]["train_ids"])
    hold_k = set(proto["kernels"]["holdout_ids"])
    train_s = {sizes[i] for i in proto["sizes_train_indices"]}
    hold_s = {sizes[i] for i in proto["sizes_holdout_indices"]}
    prim = [(k, n) for k in sorted(hold_k) for n in sizes if n in hold_s]
    train_cells = [(k, n) for k in sorted(train_k) for n in sizes if n in train_s]

    samples = collections.defaultdict(list)
    with gzip.open(f"{res}/bench_raw.csv.gz", "rt") as f:
        for r in csv.DictReader(f):
            samples[(int(r["kernel_id"]), int(r["size"]), r["backend"])].append(
                (int(r["trial"]), float(r["ns_per_call"])))
    first = {}
    for key, vals in samples.items():
        for t, v in vals:
            if t == 0:
                first[key] = v

    def times(kid, n, stat="median"):
        if stat == "median":
            return {b: statistics.median([v for _, v in samples[(kid, n, b)]]) for b in BACKENDS}
        if stat == "min":
            return {b: min(v for _, v in samples[(kid, n, b)]) for b in BACKENDS}
        raise ValueError(stat)

    def gm(vals):
        return math.exp(sum(math.log(v) for v in vals) / len(vals))

    def pick(t):
        return min(BACKENDS, key=lambda b: (t[b], TO[b]))

    def eval_rule(sel_fn, cells=prim, stat="median"):
        ratios = []
        acc = 0
        picks = collections.Counter()
        wins = collections.Counter()
        for kid, n in cells:
            t = times(kid, n, stat)
            w = pick(t)
            p = sel_fn(kid, n, t)
            acc += p == w
            picks[p] += 1
            wins[w] += 1
            ratios.append(t[p] / t[w])
        return {
            "cells": len(cells),
            "winner_accuracy": acc / len(cells),
            "within_10pct_frac": sum(1 for r in ratios if r <= 1.10) / len(ratios),
            "geomean_ratio_to_cell_oracle": gm(ratios),
            "mean_ratio_to_cell_oracle": sum(ratios) / len(ratios),
            "p95_ratio_to_cell_oracle": scoring.nearest_rank(ratios, 0.95),
            "max_ratio_to_cell_oracle": max(ratios),
            "picks": dict(picks),
            "winners": dict(wins),
        }

    rule_pred = lambda kid, n, t=None: scoring.predict(weights, scoring.features(meta[kid], n))

    # Fixed choices and rule against per-cell oracle, plus total against minimum-total fixed.
    fixed_eval = {}
    fixed_totals = {}
    for b in BACKENDS:
        m = eval_rule(lambda kid, n, t, b=b: b)
        m["total_ns"] = sum(times(kid, n)[b] for kid, n in prim)
        fixed_totals[b] = m["total_ns"]
        fixed_eval[b] = m
    rule_total = sum(times(kid, n)[rule_pred(kid, n)] for kid, n in prim)
    min_total_backend = min(BACKENDS, key=lambda b: (fixed_totals[b], TO[b]))

    # Fallback selection regret against median oracle.
    def trial_sample(kid, n, t=None):
        s = {b: first[(kid, n, b)] for b in BACKENDS}
        return min(BACKENDS, key=lambda b: (s[b], TO[b]))

    def trial_median(kid, n, t=None):
        return pick(times(kid, n))

    fallback = {
        "trial1_sample_vs_median_oracle": eval_rule(trial_sample),
        "trial1_median_vs_median_oracle": eval_rule(trial_median),
    }

    # Min-statistic sensitivity and a post-hoc refit on min train samples.
    min_sensitivity = {
        "preregistered_rule_vs_min_oracle": eval_rule(rule_pred, stat="min"),
    }
    X = [scoring.features(meta[k], n) for k, n in train_cells]
    min_weights = {}
    for b in BACKENDS:
        y = [times(k, n, "min")[b] for k, n in train_cells]
        min_weights[b] = scoring.nnls(X, y)
    min_pred = lambda kid, n, t=None: scoring.predict(min_weights, scoring.features(meta[kid], n))
    min_sensitivity["posthoc_min_refit_vs_min_oracle"] = eval_rule(min_pred, stat="min")
    min_sensitivity["posthoc_min_refit_vs_median_oracle"] = eval_rule(min_pred, stat="median")
    min_sensitivity["min_refit_weights"] = min_weights

    # Host noise: min/median ratio distribution per backend.
    noise = {}
    for b in BACKENDS:
        ratios = []
        for kid in range(30):
            for n in sizes:
                vals = [v for _, v in samples[(kid, n, b)]]
                ratios.append(min(vals) / statistics.median(vals))
        noise[b] = {
            "min_over_median_median": statistics.median(ratios),
            "min_over_median_p10": scoring.nearest_rank(ratios, 0.10),
        }

    # Exploratory threshold rules trained only on the training split.
    explored = {}
    for stat in ("median", "min"):
        best = None
        for N in sizes:
            for O in [1, 2, 3, 4, 5, 6, 8, 10, 20, 30, 40, 50, 60, 80]:
                for special in ("cores", "gpu"):
                    pred = lambda kid, n, t=None, N=N, O=O, special=special: (
                        special if (n >= N and meta[kid]["ops"] >= O) else "simd")
                    tr = eval_rule(pred, cells=train_cells, stat=stat)
                    objective = (tr["within_10pct_frac"], -tr["geomean_ratio_to_cell_oracle"],
                                 tr["winner_accuracy"])
                    if best is None or objective > best["objective"]:
                        best = {
                            "objective": objective,
                            "rule": f"{special} if n >= {N} and ops >= {O} else simd",
                            "train": tr,
                            "holdout": eval_rule(pred, stat=stat),
                        }
        maj = {}
        for n in sizes:
            cnt = collections.Counter()
            for kid in train_k:
                cnt[pick(times(kid, n, stat))] += 1
            maj[n] = cnt.most_common(1)[0][0]
        majority = {
            "rule": "size-majority from train kernels: " + json.dumps(maj, sort_keys=True),
            "holdout": eval_rule(lambda kid, n, t=None, maj=maj: maj[n], stat=stat),
        }
        explored[stat] = {"best_threshold_grid": best, "size_majority": majority}

    extra = {
        "note": "Post-hoc supplementary analysis of saved raw trials; primary pre-registered result is in summary.json/summary.md.",
        "fixed_choices_vs_cell_oracle": fixed_eval,
        "preregistered_rule_total_ns": rule_total,
        "min_total_fixed_backend": min_total_backend,
        "preregistered_rule_vs_min_total_fixed": rule_total / fixed_totals[min_total_backend],
        "fallback": fallback,
        "min_statistic_sensitivity": min_sensitivity,
        "noise_min_over_median": noise,
        "exploratory_simple_rules_trained_on_train_only": explored,
    }
    with open(f"{res}/extra_analysis.json", "w") as f:
        json.dump(extra, f, indent=2, sort_keys=True)
        f.write("\n")

    rows = list(csv.DictReader(open(f"{res}/cell_medians.csv")))
    prim_rows = [r for r in rows if r["kernel_split"] == "holdout" and r["size_split"] == "holdout"]
    misses = sorted(prim_rows, key=lambda r: float(r["rule_ratio"]), reverse=True)[:10]

    lines = ["# E08 post-hoc supplementary analysis", "",
             "Primary pre-registered results are in `summary.md` / `summary.json`. "
             "This file only adds sensitivity and exploratory checks from the same saved raw trials.", ""]
    lines.append("## Fixed choices against per-cell oracle (primary holdout, median)")
    lines.append("")
    lines.append("| Backend | Winner acc | <=1.10 | Geo ratio | Max ratio | Total ns |")
    lines.append("| --- | ---: | ---: | ---: | ---: | ---: |")
    for b in BACKENDS:
        m = fixed_eval[b]
        lines.append(f"| {b} | {m['winner_accuracy']:.3f} | {m['within_10pct_frac']:.3f} | "
                     f"{m['geomean_ratio_to_cell_oracle']:.4f} | {m['max_ratio_to_cell_oracle']:.3f} | "
                     f"{m['total_ns']:.1f} |")
    lines.append("")
    lines.append(f"Pre-registered rule total = {rule_total:.1f} ns; minimum-total fixed backend is "
                 f"`{min_total_backend}` ({fixed_totals[min_total_backend]:.1f} ns), ratio "
                 f"{rule_total / fixed_totals[min_total_backend]:.4f}.")
    lines.append("")
    lines.append("## Fallback selection against median oracle (primary holdout)")
    lines.append("")
    lines.append("| Fallback | Winner acc | <=1.10 | Geo ratio | Max ratio | Picks |")
    lines.append("| --- | ---: | ---: | ---: | ---: | --- |")
    for name, m in fallback.items():
        lines.append(f"| `{name}` | {m['winner_accuracy']:.3f} | {m['within_10pct_frac']:.3f} | "
                     f"{m['geomean_ratio_to_cell_oracle']:.4f} | {m['max_ratio_to_cell_oracle']:.3f} | "
                     f"{m['picks']} |")
    lines.append("")
    lines.append("## Minimum-statistic sensitivity (primary holdout)")
    lines.append("")
    lines.append("| Analysis | Winner acc | <=1.10 | Geo ratio | Max ratio |")
    lines.append("| --- | ---: | ---: | ---: | ---: |")
    for name in ("preregistered_rule_vs_min_oracle", "posthoc_min_refit_vs_min_oracle",
                 "posthoc_min_refit_vs_median_oracle"):
        m = min_sensitivity[name]
        lines.append(f"| `{name}` | {m['winner_accuracy']:.3f} | {m['within_10pct_frac']:.3f} | "
                     f"{m['geomean_ratio_to_cell_oracle']:.4f} | {m['max_ratio_to_cell_oracle']:.3f} |")
    lines.append("")
    lines.append("## Host noise: minimum / median ratio per backend across 300 cells")
    lines.append("")
    lines.append("| Backend | Median min/median | p10 min/median |")
    lines.append("| --- | ---: | ---: |")
    for b in BACKENDS:
        lines.append(f"| {b} | {noise[b]['min_over_median_median']:.3f} | {noise[b]['min_over_median_p10']:.3f} |")
    lines.append("")
    lines.append("## Exploratory simple rules trained only on the training split")
    lines.append("")
    for stat in ("median", "min"):
        e = explored[stat]
        best = e["best_threshold_grid"]
        lines.append(f"- `{stat}` threshold grid best on train: `{best['rule']}`; train cells "
                     f"within10={best['train']['within_10pct_frac']:.3f}, geo={best['train']['geomean_ratio_to_cell_oracle']:.4f}; "
                     f"holdout within10={best['holdout']['within_10pct_frac']:.3f}, "
                     f"geo={best['holdout']['geomean_ratio_to_cell_oracle']:.4f}, "
                     f"max={best['holdout']['max_ratio_to_cell_oracle']:.3f}.")
        maj = e["size_majority"]
        lines.append(f"- `{stat}` size-majority from train: {maj['rule']}; holdout "
                     f"within10={maj['holdout']['within_10pct_frac']:.3f}, "
                     f"geo={maj['holdout']['geomean_ratio_to_cell_oracle']:.4f}, "
                     f"max={maj['holdout']['max_ratio_to_cell_oracle']:.3f}.")
    lines.append("")
    lines.append("## Ten largest pre-registered rule misses on primary holdout")
    lines.append("")
    lines.append("| Kernel | Size | Winner | Rule pick | Ratio | Scalar ns | SIMD ns | Cores ns | GPU ns |")
    lines.append("| --- | ---: | --- | --- | ---: | ---: | ---: | ---: | ---: |")
    for r in misses:
        lines.append(f"| {r['kernel_name']} | {r['size']} | {r['winner']} | {r['rule_choice']} | "
                     f"{float(r['rule_ratio']):.3f} | {float(r['scalar_ns']):.0f} | "
                     f"{float(r['simd_ns']):.0f} | {float(r['cores_ns']):.0f} | {float(r['gpu_ns']):.0f} |")
    lines.append("")
    lines.append("## Primary holdout oracle winners by size")
    lines.append("")
    lines.append("| Size | Scalar | SIMD | Cores | GPU |")
    lines.append("| ---: | ---: | ---: | ---: | ---: |")
    for n in sizes:
        if n not in hold_s:
            continue
        cnt = collections.Counter(r["winner"] for r in prim_rows if int(r["size"]) == n)
        lines.append(f"| {n} | {cnt['scalar']} | {cnt['simd']} | {cnt['cores']} | {cnt['gpu']} |")
    lines.append("")
    with open(f"{res}/extra_analysis.md", "w") as f:
        f.write("\n".join(lines) + "\n")
    print("\n".join(lines))


if __name__ == "__main__":
    main()
