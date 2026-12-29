#!/usr/bin/env python3
"""Proof tests for the v0.1.0 evaluation register and scorer.

Run from the repository root:
    python3 -B bench/evaluation/test_scorer.py
"""
from copy import deepcopy
import json
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))

import scorer


def approx(actual, expected, tolerance=0.0015):
    assert abs(actual - expected) <= tolerance, (actual, expected, tolerance)


_CLAIM_CACHE = {}


def make_claim(register):
    key = scorer.canonical_sha256(register)
    if key not in _CLAIM_CACHE:
        _CLAIM_CACHE[key] = _build_claim(register)
    return deepcopy(_CLAIM_CACHE[key])


def _build_claim(register):
    host_id = "macos-arm64-primary"
    host = register["hosts"][host_id]
    build_sha = "ab" * 32
    commit = "cd" * 20
    workloads = {wid: {"input_sha256": w["input_sha256"]}
                 for wid, w in register["workloads"].items()}
    attempts = []
    sequence = 0
    for block in range(1, 31):
        for family_index, (family, family_info) in enumerate(register["families"].items()):
            workload_id = family_info["workloads"][0]
            workload = register["workloads"][workload_id]
            base = 1_000_000 + block * 1_000 + family_index * 100
            # Slime is consistently more than 20% faster with small deterministic noise.
            slime_ns = base * (74 + ((block + family_index) % 5)) // 100
            rust_ns = base
            for variant, elapsed in (("slime", slime_ns), ("rust", rust_ns)):
                sequence += 1
                attempts.append({
                    "attempt_id": f"attempt-{sequence:04d}",
                    "block": block,
                    "family": family,
                    "workload": workload_id,
                    "variant": variant,
                    "status": "ok",
                    "elapsed_ns": elapsed,
                    "input_sha256": workload["input_sha256"],
                    "build_sha256": build_sha,
                    "host_id": host_id,
                })
    claim = {
        "schema": 1,
        "claim_type": "comparison",
        "claim_id": "unit-a19-macos-arm64-rust",
        "register_id": register["register_id"],
        "register_sha256": scorer.canonical_sha256(register),
        "scorecard_row": "A19",
        "author": "sage",
        "implementation_authors": ["sage"],
        "reviewer": "independent-reviewer",
        "build": {
            "commit": commit,
            "tree_sha": "ef" * 20,
            "binary_sha256": build_sha,
            "compiler_version": "slime 0.1.0",
            "dirty": False,
        },
        "host": {
            "host_id": host_id,
            "platform": host["platform"],
            "arch": host["arch"],
            "cpu_model": host["cpu_model"],
            "logical_cpus": host["logical_cpus"],
            "os_version": host["os_version"],
        },
        "workloads": workloads,
        "attempts": attempts,
    }
    claim["summary"] = scorer.summarize_attempts(register, claim)
    return claim


def errors_codes(result):
    return {error["code"] for error in result["errors"]}


def test_register_is_complete_and_immutable():
    register = scorer.verify_register(ROOT)
    required = {
        "A01", "A03", "A04", "A07", "A10", "A17", "A18", "A19", "A20",
        "A21", "A22", "A23", "A25", "A26", "A33", "A35",
    }
    assert required <= set(register["scorecard_rows"]), sorted(required - set(register["scorecard_rows"]))
    assert set(register["families"]) == {
        "parsing", "streaming_text", "filtering", "particles",
        "graph", "dsp", "service",
    }
    assert len({f["weight"] for f in register["families"].values()}) == 1
    assert all(w["weight"] == 1 for w in register["families"].values())

    # Reviewer independence and exam rules must be frozen up front.
    review = register["review"]
    assert review["assigned_reviewer"] not in review["implementation_authors"]
    exam = register["exam_registration"]
    assert exam["rules_frozen_before_scoring"] is True
    assert exam["rules_sha256"] == scorer.canonical_sha256(exam["rules"])
    assert exam["hidden_tests_custodian"]
    assert exam["hidden_tests_custodian"] not in review["implementation_authors"]

    # A weaker limit than the inherited floor must fail register verification.
    weak = deepcopy(register)
    weak["scorecard_rows"]["A19"]["resolved_limits"]["geo_mean_upper95_max"] = 1.20
    try:
        scorer.verify_register_data(weak, ROOT)
    except scorer.ScorerError as exc:
        assert exc.code == "WEAKER_LIMIT", exc
    else:
        raise AssertionError("weaker A19 limit was accepted")

    weak_a33 = deepcopy(register)
    weak_a33["scorecard_rows"]["A33"]["resolved_limits"]["max_behind_pct"] = 2.5
    try:
        scorer.verify_register_data(weak_a33, ROOT)
    except scorer.ScorerError as exc:
        assert exc.code == "WEAKER_LIMIT", exc
    else:
        raise AssertionError("weaker A33 limit was accepted")


def test_recompute_old_result_from_raw_samples():
    register = scorer.verify_register(ROOT)
    claim = scorer.load_history_claim(ROOT)
    result = scorer.recompute_history(claim, register, ROOT)
    assert result["verdict"] == "pass"
    assert set(result["groups"]) == {"256-baseline", "256-candidate", "4095-baseline", "4095-candidate"}
    groups = result["groups"]
    assert groups["256-baseline"]["pairs"] == 4
    approx(groups["256-baseline"]["drain_ms"], 5.030)
    approx(groups["256-baseline"]["park_ms"], 56.453)
    assert groups["256-baseline"]["parked_rss_kib"] == 6848
    approx(groups["256-candidate"]["drain_ms"], 4.754)
    approx(groups["256-candidate"]["park_ms"], 56.839)
    assert groups["256-candidate"]["drained_rss_kib"] == 3312
    assert groups["4095-baseline"]["pairs"] == 3
    approx(groups["4095-baseline"]["drain_ms"], 295.643)
    approx(groups["4095-candidate"]["drain_ms"], 94.194)
    approx(groups["4095-candidate"]["park_ms"], 3661.634)
    assert groups["4095-candidate"]["drained_rss_kib"] == 6176
    assert result["raw_sha256"] == claim["source"]["raw_samples_sha256"]

    # Failing control: a claimed number that differs from the raw records is rejected.
    bad = deepcopy(claim)
    bad["groups"][0]["expected"]["drain_ms"] = 5.200
    try:
        scorer.recompute_history(bad, register, ROOT)
    except scorer.ScorerError as exc:
        assert exc.code == "HISTORY_MISMATCH", exc
    else:
        raise AssertionError("recomputation accepted a wrong old result")

    # A mismatched host in the claim is rejected too.
    bad_host = deepcopy(claim)
    bad_host["host"]["cpu_model"] = "Apple M4"
    try:
        scorer.recompute_history(bad_host, register, ROOT)
    except scorer.ScorerError as exc:
        assert exc.code == "MISMATCHED_HOST", exc
    else:
        raise AssertionError("old result accepted a mismatched host")


def test_valid_claim_passes():
    register = scorer.verify_register(ROOT)
    claim = make_claim(register)
    result = scorer.score_claim(claim, register, ROOT)
    assert result["valid"] is True, result
    assert result["claim_upheld"] is True, result
    assert result["errors"] == []
    computed = result["computed"]
    assert 0.75 < computed["geo_mean_ratio"] < 0.83, computed
    assert computed["ci95_high"] < 1.0, computed
    assert computed["blocks"] == 30


def test_dropped_failure_invalidates_claim():
    register = scorer.verify_register(ROOT)
    claim = make_claim(register)
    claim["attempts"][0]["status"] = "failed"
    claim["attempts"][0].pop("elapsed_ns")
    result = scorer.score_claim(claim, register, ROOT)
    assert result["valid"] is False
    assert result["claim_upheld"] is False
    assert "DROPPED_FAILURE" in errors_codes(result), result

    timeout_claim = make_claim(register)
    timeout_claim["attempts"][0]["status"] = "timeout"
    timeout_claim["attempts"][0].pop("elapsed_ns")
    result = scorer.score_claim(timeout_claim, register, ROOT)
    assert result["valid"] is False and result["claim_upheld"] is False
    assert "DROPPED_FAILURE" in errors_codes(result), result


def test_missing_data_invalidates_claim():
    register = scorer.verify_register(ROOT)
    claim = make_claim(register)
    # Drop one whole block for one family.
    claim["attempts"] = [a for a in claim["attempts"]
                         if not (a["block"] == 7 and a["family"] == "graph")]
    result = scorer.score_claim(claim, register, ROOT)
    assert result["valid"] is False and result["claim_upheld"] is False
    assert "MISSING_DATA" in errors_codes(result), result


def test_changed_workload_invalidates_claim():
    register = scorer.verify_register(ROOT)
    claim = make_claim(register)
    claim["attempts"][0]["input_sha256"] = "0" * 64
    result = scorer.score_claim(claim, register, ROOT)
    assert result["valid"] is False and result["claim_upheld"] is False
    assert "CHANGED_WORKLOAD" in errors_codes(result), result


def test_missing_family_invalidates_claim():
    register = scorer.verify_register(ROOT)
    claim = make_claim(register)
    claim["attempts"] = [a for a in claim["attempts"] if a["family"] != "service"]
    result = scorer.score_claim(claim, register, ROOT)
    assert result["valid"] is False and result["claim_upheld"] is False
    assert "MISSING_FAMILY" in errors_codes(result), result


def test_double_counted_sample_invalidates_claim():
    register = scorer.verify_register(ROOT)
    claim = make_claim(register)
    claim["attempts"].append(deepcopy(claim["attempts"][0]))
    result = scorer.score_claim(claim, register, ROOT)
    assert result["valid"] is False and result["claim_upheld"] is False
    assert "DOUBLE_COUNTED_SAMPLE" in errors_codes(result), result


def test_mismatched_host_invalidates_claim():
    register = scorer.verify_register(ROOT)
    claim = make_claim(register)
    claim["host"]["cpu_model"] = "Apple M4"
    result = scorer.score_claim(claim, register, ROOT)
    assert result["valid"] is False and result["claim_upheld"] is False
    assert "MISMATCHED_HOST" in errors_codes(result), result

    claim2 = make_claim(register)
    claim2["attempts"][0]["host_id"] = "linux-x86_64-primary"
    result2 = scorer.score_claim(claim2, register, ROOT)
    assert result2["valid"] is False and result2["claim_upheld"] is False
    assert "MISMATCHED_HOST" in errors_codes(result2), result2


def test_workload_timeouts_are_frozen():
    register = scorer.verify_register(ROOT)
    for workload_id, workload in register["workloads"].items():
        assert scorer.is_number(workload.get("timeout_ms")) and workload["timeout_ms"] > 0, workload_id

    missing_timeout = deepcopy(register)
    del missing_timeout["workloads"]["W5_service"]["timeout_ms"]
    try:
        scorer.verify_register_data(missing_timeout, ROOT)
    except scorer.ScorerError as exc:
        assert exc.code == "MISSING_TIMEOUT", exc
    else:
        raise AssertionError("register accepted a workload with no frozen timeout")


def test_summary_mismatch_and_self_review_invalidate_claim():
    register = scorer.verify_register(ROOT)
    claim = make_claim(register)
    claim["summary"]["geo_mean_ratio"] = 0.5
    result = scorer.score_claim(claim, register, ROOT)
    assert result["valid"] is False
    assert "SUMMARY_MISMATCH" in errors_codes(result), result

    self_reviewed = make_claim(register)
    self_reviewed["reviewer"] = "sage"
    result = scorer.score_claim(self_reviewed, register, ROOT)
    assert result["valid"] is False
    assert "SELF_REVIEW" in errors_codes(result), result

    same_author = make_claim(register)
    same_author["reviewer"] = "sage"
    same_author["author"] = "someone-else"
    result = scorer.score_claim(same_author, register, ROOT)
    assert result["valid"] is False
    assert "SELF_REVIEW" in errors_codes(result), result


if __name__ == "__main__":
    tests = [value for name, value in sorted(globals().items()) if name.startswith("test_")]
    for test in tests:
        test()
        print(f"ok {test.__name__}")
    print(f"{len(tests)} scorer tests passed")
