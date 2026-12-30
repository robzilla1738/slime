#!/usr/bin/env python3
"""Verification and scoring for the Slime v0.1.0 evaluation register.

The register freezes hosts, peer commits, flags, workload weights, limits,
statistical analysis and custody rules before measurements are scored.  This
module checks that frozen register, recomputes an archived historical result
from its raw samples, and validates a comparison claim against the frozen
protocol.  Every invalidation is reported with a stable code.
"""
import argparse
from collections import defaultdict
import copy
import hashlib
import json
import math
from pathlib import Path
import random
import re
import statistics
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
REGISTER_PATH = Path("bench/evaluation/register.json")
HISTORY_CLAIM_PATH = Path("bench/evaluation/history/v010-macos-arm64.claim.json")

HEX40 = re.compile(r"^[0-9a-f]{40}$")
HEX64 = re.compile(r"^[0-9a-f]{64}$")
HEX_PEER = re.compile(r"^[0-9a-f]{7,40}$")

REQUIRED_ROWS = (
    "A01", "A03", "A04", "A07", "A10", "A17", "A18", "A19", "A20",
    "A21", "A22", "A23", "A25", "A26", "A33", "A35",
)
REQUIRED_FAMILIES = (
    "parsing", "streaming_text", "filtering", "particles",
    "graph", "dsp", "service",
)

# Inherited floors.  A resolved limit may be stricter but never weaker.
ROW_FLOORS = {
    "A01": {
        "unresolved_defects_max": ("max", 0),
        "guarded_slowdown_max_pct": ("max", 2),
        "guarded_binary_growth_max_pct": ("max", 1),
    },
    "A03": {
        "accepted_programs_min": ("min", 100000),
        "intended_rejections_min": ("min", 10000),
        "historical_cases_min": ("min", 1167),
        "unresolved_differences_max": ("max", 0),
    },
    "A04": {
        "inherited_operations_min": ("min", 142),
        "sealed_tasks_min": ("min", 40),
        "first_attempt_passed_min": ("min", 40),
    },
    "A07": {
        "cpu_per_success_ratio_max": ("max", 1.20),
        "p99_max_ms": ("max", 100),
        "idle_cpu_max_pct": ("max", 0.5),
        "incorrect_responses_max": ("max", 0),
        "comparative_blocks_min": ("min", 30),
    },
    "A10": {
        "input_points_min": ("min", 100003),
        "measured_queries_min": ("min", 1000),
        "steady_p99_ms": ("max", 16.67),
        "result_readback_bytes": ("max", 64),
        "cpu_only_gpu_transfers_max": ("max", 0),
    },
    "A17": {
        "comment_save_p95_ms": ("max", 20),
        "private_diagnostics_p95_ms": ("max", 30),
        "signature_10_50_p95_ms": ("max", 150),
        "private_edit_tests_p95_ms": ("max", 250),
        "fresh_cli_warm_daemon_p95_ms": ("max", 100),
        "resident_max_gib": ("max", 2),
        "resident_growth_max_pct": ("max", 10),
        "ownership_fixture_max_s": ("max", 0.5),
        "scaling_max_ratio": ("max", 5),
    },
    "A18": {
        "w7_native_p95_ms": ("max", 2000),
        "studio_first_frame_p95_ms": ("max", 150),
        "change_to_verified_ci_p95_s": ("max", 90),
    },
    "A19": {
        "geo_mean_upper95_max": ("max", 1.15),
        "family_upper95_max": ("max", 1.50),
        "advantage_pct_min": ("min", 20),
        "paired_blocks_min": ("min", 30),
    },
    "A20": {
        "hidden_tasks": ("min", 60),
        "providers_min": ("min", 2),
        "repeats_min": ("min", 5),
        "arms_min": ("min", 2),
        "false_acceptances_max": ("max", 0),
    },
    "A21": {
        "independent_clean_installs_min": ("min", 2),
        "external_consumers_min": ("min", 5),
        "packages_min": ("min", 50),
    },
    "A22": {
        "duration_s": ("min", 7200),
        "receipts_min": ("min", 20000),
        "retained_rss_growth_max_pct": ("max", 10),
    },
    "A23": {
        "first_time_developers_min": ("min", 20),
        "success_pct_min": ("min", 90),
    },
    "A25": {
        "win_pct_min": ("min", 20),
        "distinct_products_min": ("min", 2),
    },
    "A26": {
        "independent_teams_min": ("min", 1),
    },
    "A33": {
        "kernels_min": ("min", 60),
        "max_behind_pct": ("max", 2),
        "ahead_kernels_min": ("min", 20),
        "ahead_pct_min": ("min", 10),
        "max_behind_rust_default_pct": ("max", 5),
    },
    "A35": {
        "tasks_min": ("min", 200),
        "reference_score_min": ("min", 200),
        "fresh_agents_solved_pct_min": ("min", 95),
    },
}


class ScorerError(ValueError):
    def __init__(self, code, message):
        super().__init__(f"[{code}] {message}")
        self.code = code


def canonical_sha256(value):
    data = json.dumps(value, sort_keys=True, separators=(",", ":"),
                      ensure_ascii=False, allow_nan=False).encode("utf-8")
    return hashlib.sha256(data).hexdigest()


def sha256_file(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def _unique_pairs(pairs):
    out = {}
    for key, value in pairs:
        if key in out:
            raise ValueError(f"duplicate JSON key {key!r}")
        out[key] = value
    return out


def load_json_file(path, code="INVALID_JSON"):
    try:
        text = Path(path).read_text(encoding="utf-8")
        return json.loads(text, object_pairs_hook=_unique_pairs,
                          parse_constant=lambda value: (_ for _ in ()).throw(
                              ValueError(f"non-finite JSON number {value}")))
    except (OSError, ValueError) as exc:
        raise ScorerError(code, f"{path}: {exc}") from exc


def is_number(value):
    return isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(value)


def require(condition, code, message):
    if not condition:
        raise ScorerError(code, message)


def _safe_repo_path(repo_root, relative):
    require(isinstance(relative, str) and relative and not relative.startswith("/")
            and ".." not in Path(relative).parts,
            "INVALID_PATH", f"unsafe repository path {relative!r}")
    root = Path(repo_root).resolve()
    path = (root / relative).resolve()
    require(path == root or root in path.parents, "INVALID_PATH",
            f"path escapes repository: {relative}")
    return path


def verify_register(repo_root=ROOT):
    path = _safe_repo_path(repo_root, str(REGISTER_PATH))
    return verify_register_data(load_json_file(path, "REGISTER_MISSING"), repo_root)


def verify_register_data(register, repo_root=ROOT):
    require(isinstance(register, dict) and register.get("schema") == 1, "INVALID_REGISTER",
            "expected schema 1 register")
    require(register.get("frozen") is True, "INVALID_REGISTER", "register must be frozen")
    for key in ("register_id", "reference_artifacts", "hosts", "peers", "families",
                "workloads", "scorecard_rows", "statistical_analysis",
                "missing_data_policy", "timeout_policy", "holdout_custody",
                "exam_registration", "review"):
        require(key in register, "INVALID_REGISTER", f"missing register field {key}")

    # Immutable reference artifact digests.
    refs = register["reference_artifacts"]
    require(isinstance(refs, dict) and refs, "INVALID_REGISTER", "empty reference_artifacts")
    for relative, expected in refs.items():
        path = _safe_repo_path(repo_root, relative)
        require(path.is_file(), "REFERENCE_MISSING", f"missing reference artifact {relative}")
        require(HEX64.fullmatch(str(expected)) and sha256_file(path) == expected,
                "REFERENCE_CHANGED", f"reference artifact changed: {relative}")

    # Frozen host profiles.
    hosts = register["hosts"]
    for host_id in ("macos-arm64-primary", "linux-x86_64-primary"):
        require(host_id in hosts, "INVALID_REGISTER", f"missing host profile {host_id}")
    for host_id, host in hosts.items():
        for key in ("platform", "arch", "cpu_model", "logical_cpus", "os_version",
                    "power", "quiet", "toolchain_versions", "flags"):
            require(key in host, "INVALID_REGISTER", f"host {host_id} missing {key}")
        require(isinstance(host["logical_cpus"], int) and host["logical_cpus"] > 0,
                "INVALID_REGISTER", f"invalid logical_cpus for {host_id}")

    # Pinned peer commits and toolchain flags.
    peers = register["peers"]
    for peer_id in ("rust", "blood"):
        require(peer_id in peers, "INVALID_REGISTER", f"missing peer {peer_id}")
        peer = peers[peer_id]
        require(HEX_PEER.fullmatch(str(peer.get("commit", ""))), "INVALID_REGISTER",
                f"peer {peer_id} needs a pinned commit identifier")
        require(peer.get("version") and isinstance(peer.get("flags"), list) and peer["flags"],
                "INVALID_REGISTER", f"peer {peer_id} needs version and flags")

    # Input distributions and equal family weights.
    families = register["families"]
    workloads = register["workloads"]
    require(set(families) == set(REQUIRED_FAMILIES), "INVALID_REGISTER",
            "the seven comparison families must be registered exactly")
    weights = {families[f].get("weight") for f in REQUIRED_FAMILIES}
    require(len(weights) == 1 and next(iter(weights)) > 0, "INVALID_REGISTER",
            "families require equal positive weights")
    used = set()
    for family in REQUIRED_FAMILIES:
        info = families[family]
        require(isinstance(info.get("workloads"), list) and info["workloads"],
                "INVALID_REGISTER", f"family {family} has no workloads")
        for workload_id in info["workloads"]:
            require(workload_id in workloads, "INVALID_REGISTER",
                    f"unknown workload {workload_id}")
            used.add(workload_id)
            workload = workloads[workload_id]
            require(workload.get("family") == family, "INVALID_REGISTER",
                    f"workload {workload_id} has wrong family")
            require(is_number(workload.get("weight")) and workload["weight"] > 0,
                    "INVALID_REGISTER", f"workload {workload_id} needs positive weight")
            require(HEX64.fullmatch(str(workload.get("input_sha256", ""))),
                    "INVALID_REGISTER", f"workload {workload_id} needs input distribution hash")
            distribution = workload.get("input_distribution")
            require(isinstance(distribution, dict) and distribution.get("generator")
                    and distribution.get("seed_policy") and distribution.get("contract"),
                    "INVALID_REGISTER", f"workload {workload_id} needs a frozen input distribution")
            require(workload.get("measurement_boundary"), "INVALID_REGISTER",
                    f"workload {workload_id} needs measurement boundary")
            require(is_number(workload.get("timeout_ms")) and workload["timeout_ms"] > 0,
                    "MISSING_TIMEOUT", f"workload {workload_id} needs a positive timeout_ms")
            contract_path = _safe_repo_path(repo_root, workload["contract"])
            require(contract_path.is_file(), "REFERENCE_MISSING",
                    f"missing contract for {workload_id}")
            require(sha256_file(contract_path) == workload["input_sha256"],
                    "REFERENCE_CHANGED", f"workload input distribution changed: {workload_id}")
    require(used == set(workloads), "INVALID_REGISTER",
            "registered workload is not assigned to a family")

    # Requested scorecard rows and inherited stricter limits.
    rows = register["scorecard_rows"]
    require(set(REQUIRED_ROWS) <= set(rows), "INVALID_REGISTER",
            "a required scorecard row is missing")
    for row_id in REQUIRED_ROWS:
        row = rows[row_id]
        require(row.get("required") and row.get("resolved_limits")
                and row.get("inherited_references"), "INVALID_REGISTER",
                f"scorecard row {row_id} is incomplete")
        resolved = row["resolved_limits"]
        for key, (direction, floor) in ROW_FLOORS[row_id].items():
            require(key in resolved and is_number(resolved[key]), "INVALID_REGISTER",
                    f"{row_id} resolved limit {key} missing")
            value = resolved[key]
            if direction == "max":
                require(value <= floor, "WEAKER_LIMIT",
                        f"{row_id}.{key}={value} is weaker than inherited floor {floor}")
            else:
                require(value >= floor, "WEAKER_LIMIT",
                        f"{row_id}.{key}={value} is weaker than inherited floor {floor}")

    # Statistical analysis.
    stats = register["statistical_analysis"]
    require(stats.get("paired_blocks_min", 0) >= 30, "WEAKER_LIMIT",
            "comparative claims require at least 30 paired blocks")
    require(stats.get("bootstrap_resamples", 0) >= 10000, "WEAKER_LIMIT",
            "bootstrap requires at least 10,000 resamples")
    require(stats.get("alpha", 1) <= 0.05 and stats.get("confidence", 0) >= 0.95,
            "WEAKER_LIMIT", "alpha/confidence interval is too weak")
    require(stats.get("material_win_pct_min", 0) >= 20, "WEAKER_LIMIT",
            "material win margin is weaker than 20 percent")
    require(stats.get("p99_min_observations", 0) >= 1000, "WEAKER_LIMIT",
            "p99 claims require at least 1,000 observations")
    for key in ("balanced_order", "family_aggregation", "ratio_rule",
                "multiple_test", "interactive_min_observations",
                "cold_starts_min", "warm_operations_min", "w5", "endurance",
                "regression_guard", "bootstrap_seed"):
        require(key in stats, "INVALID_REGISTER", f"missing statistical analysis {key}")

    # Missing data and timeout policy.
    require(register["missing_data_policy"].get("imputation_allowed") is False
            and register["missing_data_policy"].get("missing_invalidates_claim") is True,
            "INVALID_REGISTER", "missing data policy must fail closed")
    require(register["timeout_policy"].get("timeouts_count_as_failures") is True
            and register["timeout_policy"].get("exclude_timeouts_allowed") is False,
            "INVALID_REGISTER", "timeout policy must retain failures")

    # Holdout custody and review independence.
    custody = register["holdout_custody"]
    require(custody.get("policy") and isinstance(custody.get("holds"), list)
            and custody["holds"], "INVALID_REGISTER", "holdout custody is incomplete")
    for hold in custody["holds"]:
        require(hold.get("id") and hold.get("custodian"), "INVALID_REGISTER",
                "holdout needs id and custodian")
        if hold.get("status") == "sealed":
            require(HEX64.fullmatch(str(hold.get("commitment_sha256", ""))),
                    "INVALID_REGISTER", f"sealed holdout {hold['id']} needs commitment hash")
        else:
            require(hold.get("binding_file"), "INVALID_REGISTER",
                    f"pending holdout {hold['id']} needs a binding path")

    review = register["review"]
    authors = review.get("implementation_authors")
    reviewer = review.get("assigned_reviewer")
    require(isinstance(authors, list) and authors and reviewer,
            "INVALID_REGISTER", "review assignment is incomplete")
    require(reviewer not in authors and review.get("independence_required") is True,
            "INVALID_REGISTER", "reviewer must be independent of implementation authors")

    # Final exam registration: scoring rules are frozen before any answer is scored.
    exam = register["exam_registration"]
    require(exam.get("owner_order") == "H05" and exam.get("rules_frozen_before_scoring") is True,
            "INVALID_REGISTER", "exam rules must be fixed before scoring")
    require(isinstance(exam.get("rules"), dict) and exam["rules"].get("hidden_tests_owner")
            and exam["rules"].get("scoring") and exam["rules"].get("limits"),
            "INVALID_REGISTER", "exam rules need custody, scoring and limits")
    require(exam.get("rules_sha256") == canonical_sha256(exam["rules"]),
            "RULES_CHANGED", "exam rules digest does not match the frozen rules")
    custodian = exam.get("hidden_tests_custodian")
    require(custodian and custodian not in authors, "INVALID_REGISTER",
            "exam hidden tests need an independent custodian")
    require(exam.get("binding_file"), "INVALID_REGISTER", "exam registration needs a binding path")
    return register


def load_history_claim(repo_root=ROOT, path=HISTORY_CLAIM_PATH):
    return load_json_file(_safe_repo_path(repo_root, str(path)), "HISTORY_CLAIM_MISSING")


def recompute_history(claim, register, repo_root=ROOT):
    """Recompute the v0.10 parked-reader medians directly from raw pair samples."""
    verify_register_data(register, repo_root)
    require(isinstance(claim, dict) and claim.get("schema") == 1
            and claim.get("claim_type") == "historical_recompute",
            "INVALID_CLAIM", "not a historical recomputation claim")
    require(claim.get("register_id") == register["register_id"]
            and claim.get("register_sha256") == canonical_sha256(register),
            "STALE_REGISTER", "historical claim was registered against another register")
    source = claim.get("source", {})
    raw_relative = source.get("raw_samples")
    raw_path = _safe_repo_path(repo_root, raw_relative)
    require(HEX64.fullmatch(str(source.get("raw_samples_sha256", "")))
            and sha256_file(raw_path) == source["raw_samples_sha256"],
            "HISTORY_MISMATCH", "raw samples differ from their recorded digest")
    require(register["reference_artifacts"].get(raw_relative) == source["raw_samples_sha256"],
            "REFERENCE_CHANGED", "raw samples are not the frozen reference artifact")
    result_relative = source.get("recorded_result")
    result_path = _safe_repo_path(repo_root, result_relative)
    require(HEX64.fullmatch(str(source.get("recorded_result_sha256", "")))
            and sha256_file(result_path) == source["recorded_result_sha256"],
            "HISTORY_MISMATCH", "recorded result differs from its recorded digest")

    host = claim.get("host", {})
    profile = register["hosts"].get(host.get("host_id"))
    require(profile is not None, "MISMATCHED_HOST", "unknown host profile")
    for key in ("platform", "arch", "cpu_model", "logical_cpus", "os_version"):
        require(host.get(key) == profile.get(key), "MISMATCHED_HOST",
                f"claim host {key} does not match frozen profile {host.get('host_id')}")
    raw = load_json_file(raw_path, "HISTORY_MISMATCH")
    observed = raw.get("host", {})
    require(observed.get("cpu") == profile["cpu_model"]
            and observed.get("logical_cpus") == profile["logical_cpus"]
            and str(profile["os_version"]) in str(observed.get("os", ""))
            and profile["arch"] in str(observed.get("os", "")),
            "MISMATCHED_HOST", "raw samples were recorded on a different host")
    raw_toolchain = raw.get("toolchain", {})
    for key in ("rustc", "clang"):
        if key in raw_toolchain and key in profile.get("toolchain_versions", {}):
            require(raw_toolchain[key] == profile["toolchain_versions"][key],
                    "TOOLCHAIN_MISMATCH", f"raw {key} differs from the frozen toolchain")

    section = source.get("section", "primary")
    rows = raw.get(section)
    require(isinstance(rows, list) and rows, "HISTORY_MISMATCH",
            f"raw samples lack section {section}")
    tolerance = claim.get("recomputation", {}).get("tolerance", 0.001)
    require(is_number(tolerance) and tolerance >= 0, "INVALID_CLAIM", "invalid tolerance")
    groups = {}
    for group in claim.get("groups", []):
        name = group.get("name")
        match = group.get("match", {})
        expected = group.get("expected", {})
        require(isinstance(name, str) and name and isinstance(match, dict)
                and match and isinstance(expected, dict), "INVALID_CLAIM",
                "malformed historical group")
        require(name not in groups, "DOUBLE_COUNTED_SAMPLE", f"repeated group {name}")
        selected = [row for row in rows if all(row.get(k) == v for k, v in match.items())]
        require("pairs" in expected and isinstance(expected["pairs"], int),
                "INVALID_CLAIM", f"group {name} needs expected pair count")
        require(len(selected) == expected["pairs"], "HISTORY_MISMATCH",
                f"group {name} has {len(selected)} raw pairs, expected {expected['pairs']}")
        # Reject replayed rows inside a group: every raw pair key is unique.
        keys = [(row.get("pair"), row.get("build"), row.get("readers")) for row in selected]
        require(len(set(keys)) == len(keys), "DOUBLE_COUNTED_SAMPLE",
                f"group {name} repeats a raw pair")
        calculated = {"pairs": len(selected)}
        for metric, want in expected.items():
            if metric == "pairs":
                continue
            require(isinstance(rows[0].get(metric), (int, float))
                    or any(metric in row for row in selected), "INVALID_CLAIM",
                    f"unknown historical metric {metric}")
            values = [row[metric] for row in selected if metric in row]
            require(len(values) == len(selected), "HISTORY_MISMATCH",
                    f"group {name} lacks metric {metric}")
            value = statistics.median(values)
            if isinstance(want, int):
                value_int = int(round(value))
                calculated[metric] = value_int
                ok = abs(value - want) <= tolerance
            else:
                value_rounded = round(float(value), 6)
                calculated[metric] = value_rounded
                ok = abs(value - want) <= tolerance
            require(ok, "HISTORY_MISMATCH",
                    f"group {name} {metric}: raw median {value} != recorded {want}")
        groups[name] = calculated
    require(set(groups) == {"256-baseline", "256-candidate", "4095-baseline", "4095-candidate"},
            "INVALID_CLAIM", "expected all four frozen historical groups")
    return {
        "verdict": "pass",
        "claim_id": claim.get("claim_id"),
        "raw_sha256": source["raw_samples_sha256"],
        "groups": groups,
    }


def _geo_mean(values):
    return math.exp(sum(math.log(v) for v in values) / len(values))


def _quantile(sorted_values, p):
    if len(sorted_values) == 1:
        return sorted_values[0]
    h = (len(sorted_values) - 1) * p
    lo = math.floor(h)
    hi = math.ceil(h)
    return sorted_values[lo] + (sorted_values[hi] - sorted_values[lo]) * (h - lo)


def _attempt_errors(register, claim):
    """Return (errors, cleaned) structural validation errors for a claim."""
    errors = []

    def add(code, message):
        errors.append({"code": code, "message": message})

    if claim.get("register_id") != register["register_id"]:
        add("STALE_REGISTER", "claim names another register")
    if claim.get("register_sha256") != canonical_sha256(register):
        add("STALE_REGISTER", "claim register digest differs from the frozen register")

    author = claim.get("author")
    authors = claim.get("implementation_authors")
    reviewer = claim.get("reviewer")
    if (not isinstance(author, str) or not author
            or not isinstance(authors, list) or not authors
            or not isinstance(reviewer, str) or not reviewer):
        add("INVALID_CLAIM", "author, implementation_authors and reviewer are required")
    elif reviewer == author or reviewer in authors:
        add("SELF_REVIEW", "reviewer is the author or an implementation author")

    build = claim.get("build") or {}
    if (not HEX40.fullmatch(str(build.get("commit", "")))
            or not HEX40.fullmatch(str(build.get("tree_sha", "")))
            or not HEX64.fullmatch(str(build.get("binary_sha256", "")))
            or not build.get("compiler_version")
            or build.get("dirty") is not False):
        add("UNLINKED_BUILD", "measurement is not linked to one clean exact build")

    host_id = claim.get("host", {}).get("host_id")
    profile = register["hosts"].get(host_id)
    if profile is None:
        add("MISMATCHED_HOST", f"unregistered host {host_id!r}")
    else:
        for key in ("platform", "arch", "cpu_model", "logical_cpus", "os_version"):
            if claim.get("host", {}).get(key) != profile.get(key):
                add("MISMATCHED_HOST", f"claim host {key} does not match {host_id}")

    row_id = claim.get("scorecard_row")
    if row_id not in register["scorecard_rows"]:
        add("UNKNOWN_ROW", f"scorecard row {row_id!r} is not registered")

    attempts = claim.get("attempts")
    if not isinstance(attempts, list) or not attempts:
        add("INVALID_CLAIM", "claim needs raw attempt samples")
        return errors

    claimed_workloads = claim.get("workloads")
    if not isinstance(claimed_workloads, dict):
        add("INVALID_CLAIM", "claim needs workloads input digests")
        claimed_workloads = {}

    seen_ids = set()
    seen_keys = set()
    families = defaultdict(int)
    valid_attempts = []
    counts = defaultdict(int)
    for index, attempt in enumerate(attempts):
        if not isinstance(attempt, dict):
            add("INVALID_CLAIM", f"attempt {index} is not an object")
            continue
        attempt_id = attempt.get("attempt_id")
        if not isinstance(attempt_id, str) or not attempt_id:
            add("INVALID_CLAIM", f"attempt {index} lacks attempt_id")
            continue
        if attempt_id in seen_ids:
            add("DOUBLE_COUNTED_SAMPLE", f"attempt {attempt_id} appears twice")
            continue
        seen_ids.add(attempt_id)
        key = (attempt.get("block"), attempt.get("family"), attempt.get("workload"),
               attempt.get("variant"))
        if key in seen_keys:
            add("DOUBLE_COUNTED_SAMPLE",
                f"attempt {attempt_id} repeats the sample key {key}")
            continue
        seen_keys.add(key)
        if attempt.get("host_id") != host_id:
            add("MISMATCHED_HOST",
                f"attempt {attempt_id} ran on {attempt.get('host_id')!r}, not {host_id!r}")
        if attempt.get("build_sha256") != build.get("binary_sha256"):
            add("UNLINKED_BUILD", f"attempt {attempt_id} ran another build")
        workload_id = attempt.get("workload")
        workload = register["workloads"].get(workload_id)
        if workload is None:
            add("CHANGED_WORKLOAD", f"attempt {attempt_id} uses unregistered workload {workload_id!r}")
        else:
            if attempt.get("family") != workload["family"]:
                add("CHANGED_WORKLOAD", f"attempt {attempt_id} has wrong family")
            if attempt.get("input_sha256") != workload["input_sha256"]:
                add("CHANGED_WORKLOAD",
                    f"attempt {attempt_id} input distribution differs from the register")
            claimed = claimed_workloads.get(workload_id)
            if (not isinstance(claimed, dict)
                    or claimed.get("input_sha256") != workload["input_sha256"]):
                add("CHANGED_WORKLOAD",
                    f"claim workload {workload_id} input distribution differs from the register")
        if attempt.get("variant") not in ("slime", "rust"):
            add("INVALID_CLAIM", f"attempt {attempt_id} has unknown variant")
        if not isinstance(attempt.get("block"), int) or attempt["block"] <= 0:
            add("INVALID_CLAIM", f"attempt {attempt_id} has invalid block")
        status = attempt.get("status")
        if status not in ("ok", "failed", "timeout"):
            add("INVALID_CLAIM", f"attempt {attempt_id} has invalid status")
            continue
        counts["attempts"] += 1
        if status == "failed":
            counts["failed_attempts"] += 1
        elif status == "timeout":
            counts["timeout_attempts"] += 1
        else:
            elapsed = attempt.get("elapsed_ns")
            if not is_number(elapsed) or elapsed <= 0:
                add("INVALID_CLAIM", f"ok attempt {attempt_id} lacks positive elapsed_ns")
                continue
            counts["ok_attempts"] += 1
            families[attempt.get("family")] += 1
            valid_attempts.append(attempt)

    missing = [family for family in REQUIRED_FAMILIES if not families.get(family)]
    if missing:
        add("MISSING_FAMILY", "missing comparison families: " + ", ".join(missing))

    summary = claim.get("summary")
    if not isinstance(summary, dict):
        add("INVALID_CLAIM", "claim needs a summary")
        summary = {}
    for key in ("attempts", "ok_attempts", "failed_attempts", "timeout_attempts"):
        claimed = summary.get(key)
        if not isinstance(claimed, int):
            add("INVALID_CLAIM", f"summary lacks {key}")
            continue
        actual = counts.get(key, 0)
        if claimed != actual:
            if key in ("failed_attempts", "timeout_attempts") and claimed < actual:
                add("DROPPED_FAILURE",
                    f"summary reports {key}={claimed} but raw records contain {actual}")
            elif key == "ok_attempts" and claimed > actual:
                add("DROPPED_FAILURE",
                    f"summary overstates ok_attempts ({claimed} > {actual})")
            elif key == "attempts" and claimed > actual:
                add("DROPPED_FAILURE",
                    f"summary overstates attempts ({claimed} > {actual})")
            else:
                add("SUMMARY_MISMATCH",
                    f"summary {key}={claimed} differs from raw {actual}")
    if counts.get("failed_attempts", 0) or counts.get("timeout_attempts", 0):
        add("INCOMPLETE_PAIR",
            "failed or timed-out attempts cannot establish a paired comparison claim")

    # Require complete paired blocks for every registered family.
    block_sets = defaultdict(lambda: {"slime": set(), "rust": set()})
    for attempt in valid_attempts:
        block_sets[attempt["family"]][attempt["variant"]].add(attempt["block"])
    all_blocks = None
    for family in REQUIRED_FAMILIES:
        slime_blocks = block_sets[family]["slime"]
        rust_blocks = block_sets[family]["rust"]
        if slime_blocks != rust_blocks or not slime_blocks:
            add("MISSING_DATA", f"family {family} lacks paired blocks for both variants")
            continue
        if all_blocks is None:
            all_blocks = slime_blocks
        elif slime_blocks != all_blocks:
            add("MISSING_DATA", f"family {family} has a different block set")
    if all_blocks is not None and len(all_blocks) < register["statistical_analysis"]["paired_blocks_min"]:
        add("MISSING_DATA",
            f"only {len(all_blocks)} paired blocks; need {register['statistical_analysis']['paired_blocks_min']}")
    return errors


def summarize_attempts(register, claim):
    """Recompute paired block statistics from the raw attempt records."""
    stats = register["statistical_analysis"]
    attempts = claim.get("attempts") or []
    counts = defaultdict(int)
    by_key = defaultdict(list)
    for attempt in attempts:
        status = attempt.get("status")
        counts["attempts"] += 1
        counts[f"{status}_attempts"] += 1
        if status != "ok":
            continue
        key = (attempt.get("block"), attempt.get("family"), attempt.get("variant"))
        by_key[key].append(attempt.get("elapsed_ns"))
    families = list(REQUIRED_FAMILIES)
    blocks = sorted({attempt.get("block") for attempt in attempts if attempt.get("status") == "ok"})
    log_ratios = {}
    for family in families:
        per_block = {}
        for block in blocks:
            slime = by_key.get((block, family, "slime"))
            rust = by_key.get((block, family, "rust"))
            if slime and rust:
                per_block[block] = math.log(_geo_mean(slime)) - math.log(_geo_mean(rust))
        log_ratios[family] = per_block
    usable_blocks = [b for b in blocks
                     if all(b in log_ratios[f] for f in families)]
    if not usable_blocks:
        return {
            "attempts": counts.get("attempts", 0),
            "ok_attempts": counts.get("ok_attempts", 0),
            "failed_attempts": counts.get("failed_attempts", 0),
            "timeout_attempts": counts.get("timeout_attempts", 0),
            "blocks": 0,
            "geo_mean_ratio": None,
            "ci95_low": None,
            "ci95_high": None,
            "family_ratios": {},
            "family_upper95": {},
        }
    weights = {family: register["families"][family]["weight"] for family in families}
    total_weight = sum(weights.values())
    n = len(usable_blocks)
    point_logs = {family: sum(log_ratios[family][b] for b in usable_blocks) / n
                  for family in families}
    point = sum(weights[f] * point_logs[f] for f in families) / total_weight
    resamples = stats["bootstrap_resamples"]
    rng = random.Random(stats["bootstrap_seed"])
    overall = []
    per_family = {family: [] for family in families}
    for _ in range(resamples):
        chosen = [usable_blocks[rng.randrange(n)] for _ in range(n)]
        family_logs = {}
        for family in families:
            family_logs[family] = sum(log_ratios[family][b] for b in chosen) / n
            per_family[family].append(family_logs[family])
        overall.append(sum(weights[f] * family_logs[f] for f in families) / total_weight)
    overall.sort()
    family_ratios = {f: math.exp(point_logs[f]) for f in families}
    family_upper = {}
    for family in families:
        values = sorted(per_family[family])
        family_upper[family] = math.exp(_quantile(values, 0.975))
    low = math.exp(_quantile(overall, 0.025))
    high = math.exp(_quantile(overall, 0.975))
    geo = math.exp(point)
    summary = {
        "attempts": counts.get("attempts", 0),
        "ok_attempts": counts.get("ok_attempts", 0),
        "failed_attempts": counts.get("failed_attempts", 0),
        "timeout_attempts": counts.get("timeout_attempts", 0),
        "blocks": n,
        "geo_mean_ratio": round(geo, 6),
        "ci95_low": round(low, 6),
        "ci95_high": round(high, 6),
        "family_ratios": {f: round(family_ratios[f], 6) for f in families},
        "family_upper95": {f: round(family_upper[f], 6) for f in families},
        "claims_faster": high < 1.0,
        "meets_a19_bounds": (
            high <= register["scorecard_rows"]["A19"]["resolved_limits"]["geo_mean_upper95_max"]
            and max(family_upper.values()) <=
            register["scorecard_rows"]["A19"]["resolved_limits"]["family_upper95_max"]
            and n >= register["scorecard_rows"]["A19"]["resolved_limits"]["paired_blocks_min"]
        ),
        "material_win_pct": round((1.0 - geo) * 100.0, 4),
        "material_win": ((1.0 - geo) * 100.0 >=
                         register["scorecard_rows"]["A19"]["resolved_limits"]["advantage_pct_min"]
                         and high < 1.0),
    }
    return summary


def _compare_summary(claimed, computed, errors):
    def add(message):
        errors.append({"code": "SUMMARY_MISMATCH", "message": message})

    for key in ("attempts", "ok_attempts", "failed_attempts", "timeout_attempts", "blocks"):
        if key in claimed and claimed[key] != computed.get(key):
            add(f"summary {key}={claimed[key]} != recomputed {computed.get(key)}")
    for key in ("geo_mean_ratio", "ci95_low", "ci95_high"):
        if key in claimed:
            value = claimed[key]
            actual = computed.get(key)
            if not is_number(value) or actual is None or abs(value - actual) > 1e-3:
                add(f"summary {key}={value} != recomputed {actual}")
    for group in ("family_ratios", "family_upper95"):
        claimed_group = claimed.get(group)
        actual_group = computed.get(group) or {}
        if claimed_group is not None:
            if not isinstance(claimed_group, dict) or set(claimed_group) != set(actual_group):
                add(f"summary {group} does not cover the registered families")
            else:
                for key, value in claimed_group.items():
                    if not is_number(value) or abs(value - actual_group[key]) > 1e-3:
                        add(f"summary {group}.{key}={value} != recomputed {actual_group[key]}")
    for key in ("claims_faster", "meets_a19_bounds", "material_win"):
        if key in claimed and claimed[key] != computed.get(key):
            add(f"summary {key}={claimed[key]} != recomputed {computed.get(key)}")


def _check_row_limits(register, claim, computed, errors):
    row_id = claim.get("scorecard_row")
    if row_id not in register["scorecard_rows"]:
        return
    row = register["scorecard_rows"][row_id]
    if row_id == "A19":
        limits = row["resolved_limits"]
        if computed["ci95_high"] is None:
            return
        if computed["ci95_high"] > limits["geo_mean_upper95_max"]:
            errors.append({"code": "LIMIT_EXCEEDED",
                           "message": "95% upper time ratio bound exceeds A19 limit"})
        if max(computed["family_upper95"].values()) > limits["family_upper95_max"]:
            errors.append({"code": "LIMIT_EXCEEDED",
                           "message": "95% family upper bound exceeds A19 limit"})
        if computed["blocks"] < limits["paired_blocks_min"]:
            errors.append({"code": "MISSING_DATA", "message": "fewer blocks than A19 requires"})
        if computed["material_win_pct"] < limits["advantage_pct_min"] or computed["ci95_high"] >= 1.0:
            errors.append({"code": "LIMIT_EXCEEDED",
                           "message": "A19 requires a >=20% advantage with interval excluding parity"})
        return
    # Other rows carry numeric resolved limits; validate any supplied metrics.
    metrics = claim.get("metrics")
    if not isinstance(metrics, dict):
        return
    for key, (direction, floor) in ROW_FLOORS.get(row_id, {}).items():
        if key not in metrics:
            continue
        value = metrics[key]
        if not is_number(value):
            errors.append({"code": "INVALID_CLAIM", "message": f"metric {key} is not numeric"})
            continue
        if direction == "max" and value > row["resolved_limits"][key]:
            errors.append({"code": "LIMIT_EXCEEDED", "message": f"{row_id}.{key} exceeds limit"})
        if direction == "min" and value < row["resolved_limits"][key]:
            errors.append({"code": "LIMIT_EXCEEDED", "message": f"{row_id}.{key} misses limit"})


def score_claim(claim, register, repo_root=ROOT):
    """Validate one claim against the frozen register and recompute its result."""
    verify_register_data(register, repo_root)
    errors = _attempt_errors(register, claim)
    computed = None
    # Structural errors that make ratio recomputation meaningless stop here.
    fatal = {"MISSING_FAMILY", "DOUBLE_COUNTED_SAMPLE", "CHANGED_WORKLOAD",
             "MISMATCHED_HOST", "UNLINKED_BUILD", "SELF_REVIEW", "DROPPED_FAILURE",
             "INCOMPLETE_PAIR", "MISSING_DATA", "STALE_REGISTER", "UNKNOWN_ROW"}
    if not (fatal & {e["code"] for e in errors}):
        computed = summarize_attempts(register, claim)
        claimed_summary = claim.get("summary")
        if isinstance(claimed_summary, dict):
            _compare_summary(claimed_summary, computed, errors)
        _check_row_limits(register, claim, computed, errors)
    else:
        # Still provide a recomputed summary when cheap and safe.
        try:
            computed = summarize_attempts(register, claim)
        except Exception:
            computed = None
    # If validation errors appeared after recomputation, do not uphold the claim.
    return {
        "valid": len(errors) == 0,
        "claim_upheld": len(errors) == 0,
        "errors": errors,
        "computed": computed,
    }


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=ROOT)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("verify-register")
    history = sub.add_parser("recompute-history")
    history.add_argument("claim", nargs="?", type=Path, default=HISTORY_CLAIM_PATH)
    score = sub.add_parser("score")
    score.add_argument("claim", type=Path)
    args = parser.parse_args(argv)
    try:
        register = verify_register(args.root)
        if args.command == "verify-register":
            print(json.dumps({
                "verdict": "pass",
                "register_id": register["register_id"],
                "register_sha256": canonical_sha256(register),
                "families": sorted(register["families"]),
                "scorecard_rows": sorted(register["scorecard_rows"]),
            }, indent=2, sort_keys=True))
            return 0
        if args.command == "recompute-history":
            claim = load_history_claim(args.root, args.claim)
            result = recompute_history(claim, register, args.root)
            print(json.dumps(result, indent=2, sort_keys=True))
            return 0
        if args.command == "score":
            claim = load_json_file(_safe_repo_path(args.root, str(args.claim)), "CLAIM_MISSING")
            result = score_claim(claim, register, args.root)
            print(json.dumps(result, indent=2, sort_keys=True))
            return 0 if result["valid"] and result["claim_upheld"] else 1
    except ScorerError as exc:
        print(json.dumps({"verdict": "error", "code": exc.code, "detail": str(exc)},
                         indent=2, sort_keys=True), file=sys.stderr)
        return 2
    return 2


if __name__ == "__main__":
    sys.exit(main())
