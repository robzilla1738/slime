"""Freeze and audit the paired agent trial. Never dispatch paid work here."""
import argparse
from collections import defaultdict
import hashlib
import json
from pathlib import Path
import random

ARMS = ("cli", "structured")
FAMILIES = {"durability", "effects", "handles", "device", "cache", "packages", "performance"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def positive(value):
    return type(value) is int and value > 0


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True, separators=(",", ":"),
                                      allow_nan=False).encode()).hexdigest()


def pinned(value):
    return isinstance(value, str) and len(value) == 64 and all(c in "0123456789abcdef" for c in value)


def parse(raw):
    def unique(pairs):
        result = dict(pairs)
        require(len(result) == len(pairs), "duplicate trial field")
        return result

    def invalid(value):
        raise ValueError(f"non-finite trial number {value}")

    return json.loads(raw, object_pairs_hook=unique, parse_constant=invalid)


def label(value):
    return type(value) is str and bool(value) and value == value.strip()


def schedule(plan):
    require(type(plan["version"]) is int and plan["version"] == 1, "unknown trial format")
    tasks, models = plan["tasks"], plan["models"]
    require(isinstance(tasks, list) and all(type(t["id"]) is int or label(t["id"]) for t in tasks),
            "task IDs must be integers or nonempty strings")
    require(len(tasks) == 60 and len({t["id"] for t in tasks}) == 60, "need 60 unique tasks")
    require(isinstance(models, list) and len(models) == 2
            and all(label(m["provider"]) and (label(m["version"]) or positive(m["version"])) for m in models),
            "missing provider or version")
    require(len({m["provider"].casefold() for m in models}) == 2, "two distinct providers required")
    require(FAMILIES <= {t["family"] for t in tasks}, "missing required issue family")
    require(all(positive(plan[k]) for k in ("timeout_ms", "token_budget", "seed")), "invalid trial limits")
    for key in ("compiler", "context", "cli_tools", "structured_tools", "criteria"):
        require(pinned(plan[key]), f"missing digest for {key}")
    require(plan["cli_tools"] != plan["structured_tools"], "identical tool sets")
    for key in ("issue", "oracle"):
        hashes = [t[key] for t in tasks]
        require(all(map(pinned, hashes)) and len(set(hashes)) == 60, f"invalid or repeated {key}")
    require({t["issue"] for t in tasks}.isdisjoint(t["oracle"] for t in tasks),
            "hidden oracle reused as an issue")
    rng = random.Random(plan["seed"])
    pairs = [(t["id"], m["provider"], n) for t in tasks for m in models for n in range(5)]
    rng.shuffle(pairs)
    order = []
    for task, provider, repeat in pairs:
        for arm in rng.sample(ARMS, 2):
            order.append(dict(task=task, provider=provider, repeat=repeat, arm=arm))
    return order


def metrics(rows):
    passed = sum(r["accepted"] for r in rows)
    elapsed = sum(r["elapsed_ms"] for r in rows)
    cost = sum(r["cost_microusd"] for r in rows)
    return dict(attempts=len(rows), accepted=passed, elapsed_ms=elapsed,
                accepted_per_hour=passed * 3600000 / elapsed,
                success_rate=passed / len(rows), first_pass_rate=sum(r["first_pass"] for r in rows) / len(rows),
                false_accepts=sum(r["proposed_pass"] and not r["accepted"] for r in rows),
                cost_per_repair_usd=cost / 1e6 / passed if passed else None,
                **{k: sum(r[k] for r in rows) for k in
                   ("tokens", "model_ms", "tool_ms", "reviewer_interventions", "timeout", "cost_microusd")})


def interval(groups, seed):
    # Each cluster contains both arms and all five repeats for a task.
    rng = random.Random(seed)
    ratios = []
    clusters = []
    for group in groups:
        a, b = (metrics([r for r in group if r["arm"] == arm]) for arm in ARMS)
        clusters.append((a["accepted"], a["elapsed_ms"], b["accepted"], b["elapsed_ms"]))
    for _ in range(5000):
        ac, at, bc, bt = map(sum, zip(*rng.choices(clusters, k=len(clusters))))
        if not ac:
            return None
        ratios.append((bc * at) / (bt * ac))
    ratios.sort()
    return [ratios[124], ratios[4874]]


def audit(plan, rows, frozen):
    order = schedule(plan)
    require(frozen == digest([plan, order]), "trial definition or order changed")
    require(len(rows) == len(order), "incomplete trial")
    grouped = defaultdict(lambda: defaultdict(list))
    seen = set()
    tasks = {t["id"]: t for t in plan["tasks"]}
    for n, (expected, row) in enumerate(zip(order, rows)):
        require(all(type(row[k]) is type(v) and row[k] == v for k, v in expected.items()), f"wrong assignment at {n}")
        require(row["frozen"] == frozen and row["oracle"] == tasks[row["task"]]["oracle"],
                f"changed evidence at {n}")
        require(pinned(row["evidence"]) and row["evidence"] not in seen, "missing or reused evidence")
        seen.add(row["evidence"])
        for k in ("accepted", "first_pass", "proposed_pass", "timeout"):
            require(type(row[k]) is bool, f"invalid {k}")
        for k in ("tokens", "model_ms", "tool_ms", "reviewer_interventions", "cost_microusd"):
            require(type(row[k]) is int and row[k] >= 0, f"invalid {k}")
        require(positive(row["elapsed_ms"]) and row["elapsed_ms"] >= max(row["model_ms"], row["tool_ms"]),
                "invalid elapsed time")
        require(row["tokens"] <= plan["token_budget"], "token limit exceeded")
        require(row["timeout"] == (row["elapsed_ms"] >= plan["timeout_ms"]), "invalid timeout flag")
        require(not row["accepted"] or not row["timeout"], "timeout cannot count as a repair")
        require(not row["first_pass"] or row["accepted"], "false first pass")
        grouped[row["provider"]][row["task"]].append(row)
    # A false acceptance anywhere stops the campaign. Keep each
    # provider's rate, uncertainty and arm-level counts independent.
    false_accept = any(r["proposed_pass"] and not r["accepted"] for r in rows)
    result = {}
    for provider, clusters in grouped.items():
        arms = {a: metrics([r for group in clusters.values() for r in group if r["arm"] == a]) for a in ARMS}
        base, plus = (arms[a] for a in ARMS)
        ratio = plus["accepted_per_hour"] / base["accepted_per_hour"] if base["accepted"] else None
        ci = interval(clusters.values(), plan["seed"])
        result[provider] = dict(arms=arms, ratio=ratio, ratio_ci95=ci,
                                meets_goal=bool(ci and ci[0] >= 2 and plus["success_rate"] >= base["success_rate"]
                                                and not false_accept))
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("plan", type=Path)
    parser.add_argument("--results", type=Path)
    parser.add_argument("--frozen")
    args = parser.parse_args()
    plan = parse(args.plan.read_text())
    order = schedule(plan)
    if args.results:
        rows = [parse(line) for line in args.results.read_text().splitlines()]
        result = audit(plan, rows, args.frozen)
    else:
        result = dict(frozen=digest([plan, order]), order=order)
    print(json.dumps(result, indent=2, allow_nan=False))
