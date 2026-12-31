#!/usr/bin/env python3
"""Independent verifier and tamper controls for Q08 `results.json`."""

from __future__ import annotations

import copy
import hashlib
import json
import math
import sys
import tempfile
from pathlib import Path

EXPECTED_SCENARIOS = [
    "private_edit",
    "public_api_change",
    "ownership_repair",
    "deployment_change",
    "incident_repair",
]
EXPECTED_LANGS = ["slime", "rust", "blood"]

BASELINE_OUT = (
    "deploy=v1 port=8080 max_total=500000\n"
    "order=1 subtotal=5000 fee=47 total=4797 accepted=true\n"
    "order=2 subtotal=12000 fee=324 total=11124 accepted=true\n"
    "order=3 subtotal=600000 fee=6000 total=606000 accepted=false\n"
)
PRIVATE_EDIT_OUT = (
    "deploy=v1 port=8080 max_total=500000\n"
    "order=1 subtotal=5000 fee=71 total=4821 accepted=true\n"
    "order=2 subtotal=12000 fee=486 total=11286 accepted=true\n"
    "order=3 subtotal=600000 fee=9000 total=609000 accepted=false\n"
)
PUBLIC_API_OUT = (
    "deploy=v1 port=8080 max_total=500000\n"
    "order=1 subtotal=5000 fee=47 total=5177 accepted=true\n"
    "order=2 subtotal=12000 fee=324 total=11988 accepted=true\n"
    "order=3 subtotal=600000 fee=6000 total=654000 accepted=false\n"
)
DEPLOY_CHANGE_OUT = (
    "deploy=v2 port=9090 max_total=700000\n"
    "order=1 subtotal=5000 fee=47 total=4797 accepted=true\n"
    "order=2 subtotal=12000 fee=324 total=11124 accepted=true\n"
    "order=3 subtotal=600000 fee=6000 total=606000 accepted=true\n"
)
EXPECTED_OUTPUT_SHA = {
    "private_edit": hashlib.sha256(PRIVATE_EDIT_OUT.encode("utf-8")).hexdigest(),
    "public_api_change": hashlib.sha256(PUBLIC_API_OUT.encode("utf-8")).hexdigest(),
    "ownership_repair": hashlib.sha256(BASELINE_OUT.encode("utf-8")).hexdigest(),
    "deployment_change": hashlib.sha256(DEPLOY_CHANGE_OUT.encode("utf-8")).hexdigest(),
    "incident_repair": hashlib.sha256(BASELINE_OUT.encode("utf-8")).hexdigest(),
}


def _manifest_sha(ver: str, port: int, limit: int) -> str:
    txt = json.dumps(
        {"service": "q08_order_svc", "version": ver, "port": port, "max_total_cents": limit},
        indent=2,
    ) + "\n"
    return hashlib.sha256(txt.encode("utf-8")).hexdigest()


def _reject_dup_keys(pairs: list[tuple[str, object]]) -> dict[str, object]:
    obj: dict[str, object] = {}
    for k, v in pairs:
        if k in obj:
            raise AssertionError(f"duplicate JSON key: {k!r}")
        obj[k] = v
    return obj


def _percentile(vals: list[float], p: float) -> float:
    s = sorted(vals)
    idx = max(0, min(len(s) - 1, math.ceil((p / 100.0) * len(s)) - 1))
    return round(s[idx], 3)


def _summarize(vals: list[float]) -> dict[str, float]:
    s = sorted(vals)
    return {
        "min": round(s[0], 3),
        "p50": _percentile(s, 50.0),
        "p95": _percentile(s, 95.0),
        "max": round(s[-1], 3),
    }


def _check_pos_finite(val: object, label: str) -> float:
    if isinstance(val, bool) or not isinstance(val, (int, float)):
        raise AssertionError(f"non-numeric timing {label}: {val!r}")
    f = float(val)
    if not math.isfinite(f) or f <= 0.0:
        raise AssertionError(f"non-positive or non-finite timing {label}: {val!r}")
    return f


def verify_report(report_path: Path, base_dir: Path) -> None:
    raw = report_path.read_text(encoding="utf-8")
    low = raw.lower()
    if "/users/" in low or "/home/" in low or "c:\\users\\" in low or "c:\\\\users\\\\" in low:
        raise AssertionError("personal path leak in results.json")
    rep = json.loads(raw, object_pairs_hook=_reject_dup_keys)
    if rep.get("schema") != "slime.q08.change_to_result.v1":
        raise AssertionError(f"bad schema: {rep.get('schema')!r}")
    if rep.get("scenarios") != EXPECTED_SCENARIOS:
        raise AssertionError(f"missing/reordered scenarios: {rep.get('scenarios')!r}")
    if sorted(rep.get("languages", [])) != sorted(EXPECTED_LANGS):
        raise AssertionError(f"missing languages: {rep.get('languages')!r}")
    host = rep.get("host", {})
    rounds = int(rep.get("paired_rounds", 0))
    if rounds < 1:
        raise AssertionError("paired_rounds must be >= 1")
    if (rounds < 30 or not host.get("quiet_host")) and not rep.get("advantage_claims_withheld"):
        raise AssertionError("advantage claims MUST be withheld when rounds < 30 or host not quiet")

    expected_src_hashes: dict[str, str] = {}
    for lang in EXPECTED_LANGS:
        for p in sorted((base_dir / f"{lang}_svc").rglob("*")):
            if p.is_file():
                key = f"{lang}/{p.relative_to(base_dir / f'{lang}_svc').as_posix()}"
                expected_src_hashes[key] = hashlib.sha256(p.read_bytes()).hexdigest()
    src_hashes = rep.get("source_hashes", {})
    if set(src_hashes.keys()) != set(expected_src_hashes.keys()):
        raise AssertionError(
            f"source_hashes key mismatch: extra={sorted(set(src_hashes) - set(expected_src_hashes))} "
            f"missing={sorted(set(expected_src_hashes) - set(src_hashes))}"
        )
    for key, want in expected_src_hashes.items():
        if src_hashes.get(key) != want:
            raise AssertionError(f"source hash mismatch for {key}")

    v1_manifest = hashlib.sha256((base_dir / "deploy.json").read_bytes()).hexdigest()
    v2_manifest = _manifest_sha("v2", 9090, 700000)

    trials = rep.get("trials", [])
    expected_keys = {
        (lang, sc, mode, rnd)
        for lang in EXPECTED_LANGS
        for sc in EXPECTED_SCENARIOS
        for mode in ("cold", "warm")
        for rnd in range(rounds)
    }
    if len(trials) != len(expected_keys):
        raise AssertionError(f"expected {len(expected_keys)} trials, got {len(trials)}")

    seen_keys: set[tuple[str, str, str, int]] = set()
    by_scenario_shas: dict[str, set[str]] = {sc: set() for sc in EXPECTED_SCENARIOS}
    for t in trials:
        rnd = t.get("round")
        if isinstance(rnd, bool) or not isinstance(rnd, int):
            raise AssertionError(f"invalid round field: {t}")
        key = (t.get("language"), t.get("scenario"), t.get("mode"), rnd)
        if key not in expected_keys or key in seen_keys:
            raise AssertionError(f"duplicate or unexpected trial key: {key}")
        seen_keys.add(key)

        sc = t["scenario"]
        if not t.get("clean_parity_exact"):
            raise AssertionError(f"clean parity failed: {t}")
        out_sha = t.get("output_sha256")
        clean_sha = t.get("clean_output_sha256")
        if out_sha != clean_sha:
            raise AssertionError(f"incremental vs clean hash mismatch: {t}")
        want_out_sha = EXPECTED_OUTPUT_SHA[sc]
        if out_sha != want_out_sha:
            raise AssertionError(f"unexpected stdout sha for {key}: got={out_sha} want={want_out_sha}")
        by_scenario_shas[sc].add(out_sha)

        want_msha = v2_manifest if sc == "deployment_change" else v1_manifest
        if t.get("manifest_sha256") != want_msha:
            raise AssertionError(f"manifest_sha256 mismatch for {key}: got={t.get('manifest_sha256')} want={want_msha}")

        if sc in ("public_api_change", "ownership_repair", "incident_repair"):
            _check_pos_finite(t.get("neg_check_ms"), f"{key}.neg_check_ms")
        elif t.get("neg_check_ms") is not None:
            raise AssertionError(f"unexpected neg_check_ms for {key}: {t.get('neg_check_ms')!r}")

        chk = _check_pos_finite(t.get("check_ms"), f"{key}.check_ms")
        tst = _check_pos_finite(t.get("test_ms"), f"{key}.test_ms")
        bld = _check_pos_finite(t.get("build_ms"), f"{key}.build_ms")
        obs = _check_pos_finite(t.get("observe_ms"), f"{key}.observe_ms")
        tot = _check_pos_finite(t.get("total_ms"), f"{key}.total_ms")
        if abs(tot - (chk + tst + bld + obs)) > 0.005:
            raise AssertionError(f"total_ms phase sum mismatch for {key}: tot={tot} sum={chk + tst + bld + obs}")

    if seen_keys != expected_keys:
        raise AssertionError(f"missing trial keys: {sorted(expected_keys - seen_keys)}")
    for sc, shas in by_scenario_shas.items():
        if shas != {EXPECTED_OUTPUT_SHA[sc]}:
            raise AssertionError(f"cross-language stdout parity failed for {sc}: {shas}")

    summary = rep.get("summary", {})
    if set(summary.keys()) != set(EXPECTED_LANGS):
        raise AssertionError(f"summary language keys mismatch: {sorted(summary.keys())}")
    for lang in EXPECTED_LANGS:
        if set(summary[lang].keys()) != set(EXPECTED_SCENARIOS):
            raise AssertionError(f"summary scenario keys mismatch for {lang}")
        for sc in EXPECTED_SCENARIOS:
            if set(summary[lang][sc].keys()) != {"cold", "warm"}:
                raise AssertionError(f"summary mode keys mismatch for {lang}/{sc}")
            for mode in ("cold", "warm"):
                rows = [t for t in trials if t["language"] == lang and t["scenario"] == sc and t["mode"] == mode]
                got_s = summary[lang][sc][mode]
                want_s = {
                    "count": len(rows),
                    "total_ms": _summarize([float(r["total_ms"]) for r in rows]),
                    "check_ms": _summarize([float(r["check_ms"]) for r in rows]),
                    "test_ms": _summarize([float(r["test_ms"]) for r in rows]),
                    "build_ms": _summarize([float(r["build_ms"]) for r in rows]),
                    "observe_ms": _summarize([float(r["observe_ms"]) for r in rows]),
                    "max_rss_bytes": max(int(r["max_rss_bytes"]) for r in rows),
                    "all_clean_parity_exact": all(bool(r["clean_parity_exact"]) for r in rows),
                }
                if got_s != want_s:
                    raise AssertionError(f"summary mismatch {lang}/{sc}/{mode}: got={got_s} want={want_s}")


def run_tamper_controls(report_path: Path, base_dir: Path) -> None:
    rep = json.loads(report_path.read_text(encoding="utf-8"))
    with tempfile.TemporaryDirectory(prefix="q08_tamper_") as td:
        tmp = Path(td)
        text_cases: list[tuple[str, str]] = []

        c1 = copy.deepcopy(rep)
        c1["trials"][0]["clean_parity_exact"] = False
        text_cases.append(("parity_false", json.dumps(c1)))

        c2 = copy.deepcopy(rep)
        c2["trials"][0]["clean_output_sha256"] = "0" * 64
        text_cases.append(("hash_mismatch", json.dumps(c2)))

        c3 = copy.deepcopy(rep)
        c3["advantage_claims_withheld"] = False
        text_cases.append(("premature_advantage_claim", json.dumps(c3)))

        c4 = copy.deepcopy(rep)
        c4["trials"] = c4["trials"][:-1]
        text_cases.append(("missing_trial", json.dumps(c4)))

        c5 = copy.deepcopy(rep)
        k = next(iter(c5["source_hashes"]))
        c5["source_hashes"][k] = "f" * 64
        text_cases.append(("tampered_source_hash", json.dumps(c5)))

        c6 = copy.deepcopy(rep)
        bogus = hashlib.sha256(b"bogus output\n").hexdigest()
        for t in c6["trials"]:
            if t["language"] == "rust" and t["scenario"] == "private_edit":
                t["output_sha256"] = bogus
                t["clean_output_sha256"] = bogus
        text_cases.append(("cross_lang_bogus_stdout_sha", json.dumps(c6)))

        c7 = copy.deepcopy(rep)
        c7["trials"][0]["total_ms"] = round(float(c7["trials"][0]["total_ms"]) + 50.0, 3)
        text_cases.append(("phase_sum_drift", json.dumps(c7)))

        c8 = copy.deepcopy(rep)
        c8["trials"][0]["check_ms"] = 0.0
        text_cases.append(("non_positive_timing", json.dumps(c8)))

        c9 = copy.deepcopy(rep)
        c9["summary"]["slime"]["private_edit"]["warm"]["total_ms"]["p50"] = 1.0
        text_cases.append(("summary_mismatch", json.dumps(c9)))

        c10 = copy.deepcopy(rep)
        c10["trials"][0]["round"] = 1
        text_cases.append(("duplicate_round_key", json.dumps(c10)))

        raw_dup = report_path.read_text(encoding="utf-8").replace(
            '"advantage_claims_withheld": true,',
            '"advantage_claims_withheld": false,\n  "advantage_claims_withheld": true,',
            1,
        )
        text_cases.append(("duplicate_json_key", raw_dup))

        raw_win = report_path.read_text(encoding="utf-8").replace(
            '"python_version":',
            '"note": "C:\\\\Users\\\\alice\\\\tmp",\n    "python_version":',
            1,
        )
        text_cases.append(("windows_user_path", raw_win))

        c13 = copy.deepcopy(rep)
        c13["source_hashes"]["slime/extra.slime"] = "a" * 64
        text_cases.append(("extra_source_hash_key", json.dumps(c13)))

        c14 = copy.deepcopy(rep)
        c14["trials"][0]["manifest_sha256"] = "b" * 64
        text_cases.append(("manifest_sha_mismatch", json.dumps(c14)))

        for name, payload in text_cases:
            p = tmp / f"{name}.json"
            p.write_text(payload, encoding="utf-8")
            try:
                verify_report(p, base_dir)
            except AssertionError:
                continue
            raise AssertionError(f"tamper control {name} was NOT rejected!")


def main() -> int:
    if len(sys.argv) < 2:
        print("usage: verify_q08.py <results.json> [--controls]", file=sys.stderr)
        return 2
    rp = Path(sys.argv[1]).resolve()
    base_dir = Path(__file__).resolve().parent / "projects"
    verify_report(rp, base_dir)
    if "--controls" in sys.argv[2:]:
        run_tamper_controls(rp, base_dir)
        print("Q08_VERIFY_AND_CONTROLS_OK (14/14 tamper controls rejected)")
    else:
        print("Q08_VERIFY_OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
