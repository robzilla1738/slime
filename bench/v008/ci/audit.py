#!/usr/bin/env python3
"""Offline Slime CI shadow audit. Never schedules jobs or authorizes skips."""
import argparse
import functools
import hashlib
import json
import math
import posixpath
import random
import re
import statistics
import subprocess
import sys
import time
import tomllib
from collections import Counter
from pathlib import Path

# Whole Actions jobs are indivisible. A logical check can have multiple hosts.
GROUPS = {
    "linux": set("compiler workspace wasm site docs editor linux-integration shop shop-recovery importer order-service perf wasm-linux".split()),
    "macos": set("compiler workspace wasm site docs editor shop importer order-service perf wasm-macos".split()),
    "windows-msvc": {"windows-msvc"},
    "wasm-determinism": {"wasm-determinism"},
}
LOGICAL = set.union(*GROUPS.values())
WORKFLOW = ".github/workflows/ci.yml"
POLICY = "slime-ci.toml"
# Job IDs alone cannot bind their implementation to the GROUPS map.
# Linux includes WebGL2 readback in Chrome and the GTK viewer in an AT-SPI session.
# The v0.1.0 release, packaging and CI self-check jobs are reviewed workflow
# jobs outside the four shadow runner providers; REVIEWED_WORKFLOW pins the
# exact workflow bytes for all of them.
NON_SHADOW_JOBS = {"changes", "cross-targets", "desktop-package", "windows-installer-verify", "ci-self-check", "p05-rustdoc", "macos-intel-tests", "macos-intel", "promotion"}
REVIEWED_WORKFLOW = "92d057221496ac62a9e0a4efa4134098fa6aac01edc95cad081ed8f6060b0059"
SHARED = {POLICY, "Cargo.toml", "slime.toml", "build.rs", "rust-toolchain",
          "rust-toolchain.toml", "package.json", "package-lock.json", "pnpm-lock.yaml", ".gitmodules"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def integer(value, minimum=0):
    require(type(value) is int and minimum <= value <= 2**63 - 1, f"invalid integer: {value!r}")
    return value


def digest(data):
    return hashlib.sha256(data).hexdigest()


def unique(pairs):
    obj = dict(pairs)
    require(len(obj) == len(pairs), "duplicate JSON key")
    return obj


def read(path, expected):
    raw = path.read_bytes()
    require(digest(raw) == expected, f"digest mismatch: {path}")
    return json.loads(raw.decode(), object_pairs_hook=unique,
                      parse_constant=lambda name: require(False, f"invalid number {name}"))


def git(*args):
    # No object downloads from partial clones, external diff drivers or replace refs.
    return subprocess.check_output(["git", "--no-lazy-fetch", "--no-replace-objects", *args])


def checkout(pair):
    base, tip = pair["base"], pair["candidate"]
    for rev in (base, tip):
        require(git("rev-parse", "--verify", rev + "^{commit}").decode().strip() == rev, "not a commit")
    paths = git("diff", "--no-ext-diff", "--no-textconv", "--no-renames", "--name-only", "-z",
                base, tip, "--").decode().split("\0")[:-1]
    if "seed" in pair:
        change = git("diff", "--raw", "-z", "--no-abbrev", "--no-renames", "--no-ext-diff",
                     "--no-textconv", base, tip, "--")
        require(pair["seed"]["mutation_sha256"] == digest(change), "wrong control diff")

    def read_file(name):
        return git("show", tip + ":" + name)

    return sorted(paths), read_file(POLICY), read_file(WORKFLOW), read_file


@functools.lru_cache(maxsize=64)
def manifest_data(raw):
    return tomllib.loads(raw.decode())


def closure(names, graph):
    seen, pending = set(), list(names)
    while pending:
        name = pending.pop()
        if name not in seen:
            seen.add(name)
            pending.extend(graph[name])
    return seen


def matches(path, patterns):
    return any(p in (".", path) or (p.endswith("/") and path.startswith(p)) for p in patterns)


def local_path(root, path):
    require(isinstance(path, str) and path and not path.startswith("/") and "\\" not in path,
            "unsupported manifest path")
    target = posixpath.normpath(posixpath.join(root, path))
    require(not target.startswith("../") and target not in ("..", "."), "nonlocal manifest path")
    return target


def dependencies(data, root, workspace=None):
    # Read the candidate as data. Do not run Cargo, build scripts or package
    # resolvers. Native and web dependencies both contribute to Slime jobs.
    targets = data.get("target", {})
    tables = [data] + list(targets.values())
    groups = ["dependencies"]
    if workspace is not None:
        groups += ["dev-dependencies", "build-dependencies"]
    else:
        require(set(targets) <= {"native", "web"}, "unknown Slime target")
    for table in tables:
        for group in groups:
            for name, spec in table.get(group, {}).items():
                base = root
                if workspace is not None:
                    if isinstance(spec, dict) and spec.get("workspace") is True:
                        spec = workspace["dependencies"][name]
                        base = ""
                    if not isinstance(spec, dict) or "path" not in spec:
                        continue
                elif isinstance(spec, str):
                    spec = {"path": spec}
                require(isinstance(spec, dict) and "path" in spec, "unresolved Slime dependency")
                yield local_path(base, spec["path"])


def candidate_inputs(policy, read_file):
    """Independently resolve the explicit local manifests in the reviewed policy."""
    workspace = manifest_data(read_file("Cargo.toml"))["workspace"]
    crates, graph = {}, {}
    for member in workspace["members"]:
        root = local_path("", member)
        require(not any(c in root for c in "*?[]"), "unsupported Cargo member pattern")
        data = manifest_data(read_file(root + "/Cargo.toml"))
        name = data["package"]["name"]
        require(name not in crates and root not in graph, "duplicate workspace member")
        crates[name] = root
        graph[root] = set(dependencies(data, root, workspace))
    require(all(edges <= graph.keys() for edges in graph.values()), "unknown Cargo dependency")

    packages = {}
    inputs = {}
    for name, job in policy["jobs"].items():
        roots = set()
        for crate in job.get("cargo", []):
            roots.update(graph if crate == "*" else closure([crates[crate]], graph))
        pending = [local_path("", path) for path in job.get("packages", [])]
        visited = set()
        while pending:
            path = pending.pop()
            if path in visited:
                continue
            visited.add(path)
            if path not in packages:
                data = manifest_data(read_file(path + "/slime.toml"))
                packages[path] = set(dependencies(data, path))
            pending.extend(packages[path])
        inputs[name] = set(job.get("paths", [])) | {p + "/" for p in roots | visited}
    return inputs


def prediction(plan, paths, policy, read_file):
    require(integer(plan["schema_version"]) == 1 and plan["dirty"] is False
            and plan["shadow_only"] is True and plan["summary_required"] is True
            and plan["historical_projection"] is False and plan["assumed_changed"] == [],
            "dirty, projected or unsupported plan")
    require(paths and paths == plan["changed"], "empty or stale diff")
    jobs = policy["jobs"]
    graph = {k: set(v.get("needs", [])) for k, v in jobs.items()}
    require(set(jobs) == LOGICAL and integer(policy["version"]) == 1, "unreviewed policy map")
    for name, deps in graph.items():
        require(name not in closure(deps, graph), "cyclic policy")
    full = plan["full"]
    reasons = plan["fallback_reasons"]
    require(type(full) is bool and isinstance(reasons, list) and all(isinstance(r, str) and r for r in reasons)
            and full == bool(reasons), "inconsistent fallback")
    selected = set(plan["required"])
    require(selected and sorted(selected) == plan["required"] and selected <= LOGICAL, "bad required set")
    require((not full or selected == LOGICAL) and closure(selected, graph) == selected, "missing prerequisite")
    require(sorted(j["id"] for j in plan["jobs"]) == sorted(LOGICAL), "incomplete logical inventory")
    direct = {path: set() for path in paths}
    for job in plan["jobs"]:
        name = job["id"]
        run = name in selected
        require(job["needs"] == sorted(graph[name]) and job["action"] == ("run" if run else "unaffected")
                and isinstance(job["reasons"], list) and bool(job["reasons"]) == run, "inconsistent job plan")
        if full:
            require(job["reasons"] == ["full suite"], "incomplete fallback evidence")
        for reason in job["reasons"]:
            require(isinstance(reason, str) and reason, "invalid planner reason")
            if reason.startswith("input: "):
                require(reason[7:] in direct, "stale input reason")
                direct[reason[7:]].add(name)
    if not full:
        inputs = candidate_inputs(policy, read_file)
        for path in paths:
            file = path.split("/")[-1]
            require(not (path.startswith((".github/", ".cargo/")) or file in SHARED or file.endswith(".lock")
                         or matches(path, policy.get("full", []))), "shared path requires full fallback")
            owners = {name for name, patterns in inputs.items() if matches(path, patterns)}
            if path.startswith("crates/"):
                require("workspace" in owners, "unreviewed Cargo path")
            require(owners and owners == direct[path] and owners <= selected,
                    "unknown path or incorrect direct owners")
        changed = set.union(*direct.values())
        affected = {name for name in graph if closure([name], graph) & changed}
        require(selected == closure(affected, graph), "wrong downstream consumers or prerequisites")
        for job in plan["jobs"]:
            name, reasons = job["id"], job["reasons"]
            if name in affected:
                expected = ["input: " + path for path in paths if name in direct[path]]
                expected += ["changed dependency: " + dep for dep in graph[name] & affected]
                require(reasons == sorted(expected), "wrong input or dependency reasons")
            elif name in selected:
                callers = {"required by: " + caller for caller in selected if name in graph[caller]}
                require(len(reasons) == 1 and reasons[0] in callers, "wrong setup reason")
    return selected, graph


def observe(pair, row, weights, planner, cutoff, force, source):
    tip = pair["candidate"]
    plan = row["plan"]
    for key in ("candidate", "base", "run_id", "attempt", "release"):
        require(row[key] == pair[key] and type(row[key]) is type(pair[key]), f"stale {key}")
    require(type(pair["release"]) is bool and row["planner_sha256"] == planner, "wrong planner or release flag")
    require(plan["base"] == pair["base"] and plan["candidate"] == tip
            and plan.get("base_requested") == pair["base"], "stale plan")
    paths, policy, workflow, read_file = source(pair)
    require(pair["policy_sha256"] == row["policy_sha256"] == digest(policy)
            and pair["workflow_sha256"] == row["workflow_sha256"] == digest(workflow), "stale policy or workflow")
    providers = re.findall(r"^  ([\w-]+):\s*$", workflow.decode().split("\njobs:\n", 1)[-1], re.M)
    require(sorted(providers) == sorted(set(GROUPS) | NON_SHADOW_JOBS) and digest(workflow) == REVIEWED_WORKFLOW,
            "unreviewed provider inventory or workflow")
    selected, graph = prediction(plan, paths, manifest_data(policy), read_file)
    keep = {name for name, checks in GROUPS.items() if selected & checks}
    if "wasm-determinism" in keep:
        keep.update(("linux", "macos"))
    fallback = plan["full"] or pair["release"] or force
    if fallback:
        keep = set(GROUPS)
    ready = integer(row["ready_ms"], 1)
    planned = integer(row["planned_ms"], ready + 1)
    require(row["full_suite"] is True and set(row["jobs"]) == set(GROUPS), "incomplete provider suite")
    costs, caches, ends, failures = {}, {}, {}, {}
    misses = []
    for name, job in row["jobs"].items():
        require(all(job[k] == pair[k] and type(job[k]) is type(pair[k])
                    for k in ("candidate", "run_id", "attempt")), "mixed job provenance")
        start = integer(job["start_ms"], ready)
        end = ends[name] = integer(job["end_ms"], start + 1)
        cache = integer(job["cache_ms"])
        require(cache <= end - start and job["completed"] is True, "partial timing or job")
        costs[name] = weights[name] * (end - start)
        caches[name] = weights[name] * cache
        result = job["result"]
        require(result in ("success", "failure"), "cancelled or skipped job")
        checks = job["failed_checks"]
        require(isinstance(checks, list) and set(checks) <= GROUPS[name] and len(checks) == len(set(checks))
                and bool(checks) == (result == "failure"), "missing or inconsistent failure evidence")
        if checks:
            failures[name] = checks
            if not fallback and (name not in keep or set(checks) - selected):
                misses.append(name)
    require(row["jobs"]["linux"]["start_ms"] <= planned, "prediction predates Linux runner")
    require(row["jobs"]["wasm-determinism"]["start_ms"] >= max(ends["linux"], ends["macos"]),
            "impossible provider dependencies")
    summary = row["summary"]
    require(all(summary[k] == pair[k] and type(summary[k]) is type(pair[k])
                for k in ("candidate", "run_id", "attempt")) and summary["unconditional"] is True
            and summary["result"] == ("failure" if failures else "success")
            and max(ends.values()) <= integer(summary["end_ms"]) <= cutoff
            and planned < min(ends.values()), "stale, late or inconsistent summary/prediction")
    seed = pair.get("seed")
    if seed is not None:
        consumer = seed["consumer"]
        require(seed["producer"] in closure(graph[consumer], graph)
                and consumer in failures.get(seed["job"], []), "downstream control did not fail")
    overhead = weights["linux"] * (planned - ready)
    return dict(candidate=tip, base=pair["base"], run_id=pair["run_id"], attempt=pair["attempt"],
                ready_ms=ready, seed=seed is not None, failed=bool(failures), failures=failures, misses=misses,
                fallback=fallback, release=pair["release"], selected=sorted(keep), paths=paths,
                full_minutes=sum(costs.values()) / 60000,
                projected_minutes=(sum(costs[k] for k in keep) + overhead) / 60000,
                planner_minutes=overhead / 60000, cache_minutes=sum(caches.values()) / 60000,
                projected_cache_minutes=sum(caches[k] for k in keep) / 60000,
                wall_seconds=(max(ends.values()) - ready) / 1000,
                projected_wall_seconds=(max(ends[k] for k in keep) - ready + planned - ready) / 1000)


def summarize(rows):
    def total(key):
        return sum(r[key] for r in rows)

    def distribution(key):
        data = sorted(r[key] for r in rows)
        return {"median": statistics.median(data), "p95": data[math.ceil(.95 * len(data)) - 1]}

    def savings(sample):
        return 100 * (1 - sum(r["projected_minutes"] for r in sample) / sum(r["full_minutes"] for r in sample))

    rng = random.Random(8)
    estimates = sorted(savings(rng.choices(rows, k=len(rows))) for _ in range(2000))
    return dict(candidates=len(rows), distinct_diffs=len({tuple(r["paths"]) for r in rows}),
                fallback_fraction=total("fallback") / len(rows), releases=total("release"),
                full_minutes=total("full_minutes"), projected_minutes=total("projected_minutes"),
                planner_minutes=total("planner_minutes"), cache_minutes=total("cache_minutes"),
                projected_cache_minutes=total("projected_cache_minutes"),
                wall_seconds=distribution("wall_seconds"), projected_wall_seconds=distribution("projected_wall_seconds"),
                projected_savings_pct=savings(rows), paired_candidate_bootstrap_95_pct=[estimates[49], estimates[1949]])


def audit(path, anchor, planner, force=False, *, source=checkout, synthetic=False):
    manifest = read(path, anchor)
    require(manifest["kind"] == ("synthetic" if synthetic else "provider")
            and manifest["schema"] == "slime-ci-shadow/1", "unsupported or synthetic evidence")
    require(manifest["planner_sha256"] == planner and re.fullmatch("[0-9a-f]{64}", planner), "stale planner")
    cutoff = integer(manifest["reviewed_ms"], 1)
    require(cutoff <= time.time_ns() // 1_000_000 <= integer(manifest["expires_ms"]), "expired or future review")
    weights = manifest["weights"]
    require(set(weights) == set(GROUPS), "missing runner weights")
    for w in weights.values():
        require(type(w) in (int, float) and 0.000001 <= w <= 10000, "invalid runner weight")
    rows, tips, runs, mutations, baselines = [], set(), set(), set(), set()
    for pair in manifest["pairs"]:
        tip = pair["candidate"]
        require(all(re.fullmatch("[0-9a-f]{40}", rev) for rev in (pair["base"], tip))
                and tip != pair["base"] and tip not in tips, "invalid or repeated endpoint")
        run = integer(pair["run_id"], 1)
        integer(pair["attempt"], 1)
        require(run not in runs, "reused provider run")
        tips.add(tip)
        runs.add(run)
        if "seed" in pair:
            mutation = pair["seed"]["mutation_sha256"]
            require(re.fullmatch("[0-9a-f]{64}", mutation) and mutation not in mutations
                    and pair["base"] not in baselines and not pair["release"], "duplicate or invalid control")
            mutations.add(mutation)
            baselines.add(pair["base"])
        record = read(path.parent / (tip + ".json"), pair["sha256"])
        rows.append(observe(pair, record, weights, planner, cutoff, force, source))
    require(all(a["ready_ms"] <= b["ready_ms"] for a, b in zip(rows, rows[1:])), "not chronological")
    ordinary = [r for r in rows if not r["seed"]]
    require(len(ordinary) >= 100 and len(mutations) >= 20, "need 100 real candidates and 20 controls")
    require(baselines <= {r["candidate"] for r in ordinary if not r["failed"]}, "missing passing control baseline")
    require(any(not r["fallback"] for r in ordinary) or force, "only full-suite observations")
    misses = {r["candidate"]: r["misses"] for r in rows if r["misses"]}
    return dict(schema="slime-ci-shadow-report/1", status="miss" if misses else "observed", kind=manifest["kind"], manifest_sha256=anchor,
                planner_sha256=planner, advisory_only=True, skips_authorized=False, force_full=force,
                controls=len(mutations), misses=misses, metrics=summarize(ordinary),
                path_areas=dict(Counter(area for r in ordinary for area in {p.split("/")[0] for p in r["paths"]})),
                observations=rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--manifest-sha256", required=True)
    parser.add_argument("--planner", type=Path, required=True)
    parser.add_argument("--force-full", action="store_true")
    args = parser.parse_args()
    try:
        report = audit(args.manifest, args.manifest_sha256, digest(args.planner.read_bytes()), args.force_full)
    except (KeyError, AttributeError, TypeError, ValueError, OSError, subprocess.CalledProcessError) as error:
        print(json.dumps(dict(status="inconclusive", skips_authorized=False, error=str(error))))
        return 2
    print(json.dumps(report, sort_keys=True, allow_nan=False))
    return int(bool(report["misses"]))


if __name__ == "__main__":
    sys.exit(main())
