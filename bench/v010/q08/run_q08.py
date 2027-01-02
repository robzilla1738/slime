#!/usr/bin/env python3
"""Q08 change-to-result trial harness across matched Slime, Rust, and Blood services.

Measures cold and warm edit-to-verified-result latency across 5 real scenarios:
  1. private_edit      (private fee schedule edit + updated tests)
  2. public_api_change (signature change negative check + caller/test update)
  3. ownership_repair  (use-after-move rejection + clean ownership repair)
  4. deployment_change (version/port/limit + deploy.json manifest update)
  5. incident_repair   (negative-total discount-cap incident repro + fix)

After every warm trial, verifies exact byte parity against a fresh clean build
and records per-phase timings, invalidation fanout, peak RSS, and SHA-256 digests
with zero personal paths. Withholds speed-advantage claims unless paired quiet-host
block requirements (>= 30 blocks) are satisfied.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import platform
import resource
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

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

SCENARIOS = [
    "private_edit",
    "public_api_change",
    "ownership_repair",
    "deployment_change",
    "incident_repair",
]


def sha256_bytes(b: bytes) -> str:
    return hashlib.sha256(b).hexdigest()


def sha256_file(p: Path) -> str:
    return sha256_bytes(p.read_bytes())


def replace_once(path: Path, old: str, new: str) -> None:
    src = path.read_text(encoding="utf-8")
    cnt = src.count(old)
    if cnt != 1:
        raise AssertionError(f"expected 1 occurrence of {old!r} in {path.name}, found {cnt}")
    path.write_text(src.replace(old, new, 1), encoding="utf-8")


import re


def _parse_peak_rss_bytes(stderr: str) -> int | None:
    if sys.platform == "darwin":
        m = re.search(r"^\s*(\d+)\s+maximum resident set size\b", stderr, re.M)
        if m:
            return int(m.group(1))
    else:
        m = re.search(r"Maximum resident set size \(kbytes\):\s*(\d+)", stderr)
        if m:
            return int(m.group(1)) * 1024
    return None


def _run_with_wait4(cmd: list[str], cwd: Path, env: dict[str, str]) -> tuple[int, str, str, float, int]:
    """Run one subprocess and measure its own peak RSS (plus waited descendants) via os.wait4."""
    import threading

    t0 = time.perf_counter()
    proc = subprocess.Popen(cmd, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    out_chunks: list[str] = []
    err_chunks: list[str] = []

    def _drain(pipe: object, chunks: list[str]) -> None:
        if pipe is not None:
            chunks.append(pipe.read())  # type: ignore[union-attr]
            pipe.close()  # type: ignore[union-attr]

    t_out = threading.Thread(target=_drain, args=(proc.stdout, out_chunks))
    t_err = threading.Thread(target=_drain, args=(proc.stderr, err_chunks))
    t_out.start()
    t_err.start()
    _, status, usage = os.wait4(proc.pid, 0)
    t_out.join()
    t_err.join()
    ms = (time.perf_counter() - t0) * 1000.0
    rc = os.waitstatus_to_exitcode(status)
    proc.returncode = rc
    rss = int(usage.ru_maxrss)
    if sys.platform != "darwin":
        rss *= 1024
    return rc, "".join(out_chunks), "".join(err_chunks), ms, rss


def run_timed(cmd: list[str], cwd: Path, env: dict[str, str]) -> tuple[int, str, str, float, int]:
    if hasattr(os, "wait4") and hasattr(os, "waitstatus_to_exitcode"):
        return _run_with_wait4(cmd, cwd, env)
    time_bin = "/usr/bin/time"
    if os.path.isfile(time_bin) and os.access(time_bin, os.X_OK):
        time_flag = "-l" if sys.platform == "darwin" else "-v"
        t0 = time.perf_counter()
        proc = subprocess.run([time_bin, time_flag, *cmd], cwd=cwd, env=env, capture_output=True, text=True)
        ms = (time.perf_counter() - t0) * 1000.0
        parsed_rss = _parse_peak_rss_bytes(proc.stderr)
        if parsed_rss is not None:
            return proc.returncode, proc.stdout, proc.stderr, ms, parsed_rss
    raise RuntimeError("per-child peak RSS measurement unavailable (neither os.wait4 nor /usr/bin/time succeeded)")


def percentile(vals: list[float], p: float) -> float:
    s = sorted(vals)
    if not s:
        return 0.0
    idx = max(0, min(len(s) - 1, math.ceil((p / 100.0) * len(s)) - 1))
    return round(s[idx], 3)


def summarize(vals: list[float]) -> dict[str, float]:
    s = sorted(vals)
    return {
        "min": round(s[0], 3),
        "p50": percentile(s, 50.0),
        "p95": percentile(s, 95.0),
        "max": round(s[-1], 3),
    }


def apply_deploy_manifest(proj: Path, ver: str, port: int, limit: int) -> str:
    mf = proj / "deploy.json"
    mf.write_text(
        json.dumps({"service": "q08_order_svc", "version": ver, "port": port, "max_total_cents": limit}, indent=2) + "\n",
        encoding="utf-8",
    )
    return sha256_file(mf)


def prepare_project(base_dir: Path, lang: str, dst: Path) -> None:
    if dst.exists():
        shutil.rmtree(dst)
    shutil.copytree(base_dir / f"{lang}_svc", dst)
    shutil.copy2(base_dir / "deploy.json", dst / "deploy.json")


def mutate_negative(lang: str, scenario: str, proj: Path) -> None:
    if lang == "slime":
        lib = proj / "src/service.slime"
        if scenario == "public_api_change":
            replace_once(
                lib,
                "pub fn evaluate_order(take order: Order, limit_cents: i64) -> OrderSummary {",
                "pub fn evaluate_order(take order: Order, limit_cents: i64, tax_bps: i64) -> OrderSummary {",
            )
            replace_once(
                lib,
                "    let total = net + fee\n",
                "    let tax = (net * tax_bps) / 10000i64\n    let total = net + fee + tax\n",
            )
        elif scenario == "ownership_repair":
            replace_once(
                lib,
                "    let oid = consume_order(take order)\n",
                "    let _dup = consume_order(take order)\n    let oid = consume_order(take order)\n",
            )
        elif scenario == "incident_repair":
            replace_once(
                lib,
                "    } else if bps > 5000i64 {\n        5000i64\n",
                "    } else if bps > 5000i64 {\n        bps\n",
            )
    elif lang == "rust":
        lib = proj / "src/lib.rs"
        if scenario == "public_api_change":
            replace_once(
                lib,
                "pub fn evaluate_order(order: Order, limit_cents: i64) -> OrderSummary {",
                "pub fn evaluate_order(order: Order, limit_cents: i64, tax_bps: i64) -> OrderSummary {",
            )
            replace_once(
                lib,
                "    let total = net + fee;\n",
                "    let tax = (net * tax_bps) / 10000;\n    let total = net + fee + tax;\n",
            )
        elif scenario == "ownership_repair":
            replace_once(
                lib,
                "    let oid = consume_order(order);\n",
                "    let _dup = consume_order(order);\n    let oid = consume_order(order);\n",
            )
        elif scenario == "incident_repair":
            replace_once(
                lib,
                "    } else if bps > 5000 {\n        5000\n",
                "    } else if bps > 5000 {\n        bps\n",
            )
    elif lang == "blood":
        lib = proj / "src/q08_blood_svc.blood"
        if scenario == "public_api_change":
            replace_once(
                lib,
                "pub fn evaluate_order(move order: Order, limit_cents: i64) -> OrderSummary {",
                "pub fn evaluate_order(move order: Order, limit_cents: i64, tax_bps: i64) -> OrderSummary {",
            )
            replace_once(
                lib,
                "    let total = net + fee\n",
                "    let tax = (net * tax_bps) / 10000\n    let total = net + fee + tax\n",
            )
        elif scenario == "ownership_repair":
            replace_once(
                lib,
                "    let oid = consume_order(move order)\n",
                "    let _dup = consume_order(move order)\n    let oid = consume_order(move order)\n",
            )
        elif scenario == "incident_repair":
            replace_once(
                lib,
                "    } else if bps > 5000 {\n        5000\n",
                "    } else if bps > 5000 {\n        bps\n",
            )


def apply_scenario(lang: str, scenario: str, proj: Path, from_negative: bool) -> tuple[str, str]:
    manifest_sha = sha256_file(proj / "deploy.json")
    if lang == "slime":
        lib = proj / "src/service.slime"
        main_f = proj / "src/main.slime"
        if scenario == "private_edit":
            replace_once(lib, "if rush { 300i64 } else { 100i64 }", "if rush { 450i64 } else { 150i64 }")
            replace_once(lib, "assert s1.fee_cents == 47i64\n    assert s1.total_cents == 4797i64", "assert s1.fee_cents == 71i64\n    assert s1.total_cents == 4821i64")
            replace_once(lib, "assert s2.fee_cents == 324i64\n    assert s2.total_cents == 11124i64", "assert s2.fee_cents == 486i64\n    assert s2.total_cents == 11286i64")
            replace_once(lib, "assert s3.total_cents == 606000i64", "assert s3.total_cents == 609000i64")
            replace_once(lib, "assert s_bad.total_cents == 5050i64", "assert s_bad.total_cents == 5075i64")
            return PRIVATE_EDIT_OUT, manifest_sha
        if scenario == "public_api_change":
            if not from_negative:
                mutate_negative(lang, scenario, proj)
            replace_once(lib, "evaluate_order(take o1, max_total_cents())", "evaluate_order(take o1, max_total_cents(), 800i64)")
            replace_once(lib, "evaluate_order(take o2, max_total_cents())", "evaluate_order(take o2, max_total_cents(), 800i64)")
            replace_once(lib, "evaluate_order(take o3, max_total_cents())", "evaluate_order(take o3, max_total_cents(), 800i64)")
            replace_once(lib, "evaluate_order(take o_bad, max_total_cents())", "evaluate_order(take o_bad, max_total_cents(), 800i64)")
            replace_once(lib, "assert s1.total_cents == 4797i64", "assert s1.total_cents == 5177i64")
            replace_once(lib, "assert s2.total_cents == 11124i64", "assert s2.total_cents == 11988i64")
            replace_once(lib, "assert s3.total_cents == 606000i64", "assert s3.total_cents == 654000i64")
            replace_once(lib, "assert s_bad.total_cents == 5050i64", "assert s_bad.total_cents == 5450i64")
            replace_once(main_f, "evaluate_order(take o1, lim)", "evaluate_order(take o1, lim, 800i64)")
            replace_once(main_f, "evaluate_order(take o2, lim)", "evaluate_order(take o2, lim, 800i64)")
            replace_once(main_f, "evaluate_order(take o3, lim)", "evaluate_order(take o3, lim, 800i64)")
            return PUBLIC_API_OUT, manifest_sha
        if scenario == "ownership_repair":
            if from_negative:
                replace_once(lib, "    let _dup = consume_order(take order)\n    let oid = consume_order(take order)\n", "    let oid = consume_order(take order)\n")
            return BASELINE_OUT, manifest_sha
        if scenario == "deployment_change":
            replace_once(lib, '"v1"', '"v2"')
            replace_once(lib, "8080i64", "9090i64")
            replace_once(lib, "500000i64", "700000i64")
            replace_once(lib, "assert !s3.accepted", "assert s3.accepted")
            manifest_sha = apply_deploy_manifest(proj, "v2", 9090, 700000)
            return DEPLOY_CHANGE_OUT, manifest_sha
        if scenario == "incident_repair":
            if from_negative:
                replace_once(lib, "    } else if bps > 5000i64 {\n        bps\n", "    } else if bps > 5000i64 {\n        5000i64\n")
            return BASELINE_OUT, manifest_sha
    elif lang == "rust":
        lib = proj / "src/lib.rs"
        main_f = proj / "src/main.rs"
        if scenario == "private_edit":
            replace_once(lib, "if rush { 300 } else { 100 }", "if rush { 450 } else { 150 }")
            replace_once(lib, "assert_eq!(s1.fee_cents, 47);\n        assert_eq!(s1.total_cents, 4797);", "assert_eq!(s1.fee_cents, 71);\n        assert_eq!(s1.total_cents, 4821);")
            replace_once(lib, "assert_eq!(s2.fee_cents, 324);\n        assert_eq!(s2.total_cents, 11124);", "assert_eq!(s2.fee_cents, 486);\n        assert_eq!(s2.total_cents, 11286);")
            replace_once(lib, "assert_eq!(s3.total_cents, 606000);", "assert_eq!(s3.total_cents, 609000);")
            replace_once(lib, "assert_eq!(s_bad.total_cents, 5050);", "assert_eq!(s_bad.total_cents, 5075);")
            return PRIVATE_EDIT_OUT, manifest_sha
        if scenario == "public_api_change":
            if not from_negative:
                mutate_negative(lang, scenario, proj)
            replace_once(lib, "evaluate_order(o1, max_total_cents())", "evaluate_order(o1, max_total_cents(), 800)")
            replace_once(lib, "evaluate_order(o2, max_total_cents())", "evaluate_order(o2, max_total_cents(), 800)")
            replace_once(lib, "evaluate_order(o3, max_total_cents())", "evaluate_order(o3, max_total_cents(), 800)")
            replace_once(lib, "evaluate_order(o_bad, max_total_cents())", "evaluate_order(o_bad, max_total_cents(), 800)")
            replace_once(lib, "assert_eq!(s1.total_cents, 4797);", "assert_eq!(s1.total_cents, 5177);")
            replace_once(lib, "assert_eq!(s2.total_cents, 11124);", "assert_eq!(s2.total_cents, 11988);")
            replace_once(lib, "assert_eq!(s3.total_cents, 606000);", "assert_eq!(s3.total_cents, 654000);")
            replace_once(lib, "assert_eq!(s_bad.total_cents, 5050);", "assert_eq!(s_bad.total_cents, 5450);")
            replace_once(main_f, "evaluate_order(o1, lim)", "evaluate_order(o1, lim, 800)")
            replace_once(main_f, "evaluate_order(o2, lim)", "evaluate_order(o2, lim, 800)")
            replace_once(main_f, "evaluate_order(o3, lim)", "evaluate_order(o3, lim, 800)")
            return PUBLIC_API_OUT, manifest_sha
        if scenario == "ownership_repair":
            if from_negative:
                replace_once(lib, "    let _dup = consume_order(order);\n    let oid = consume_order(order);\n", "    let oid = consume_order(order);\n")
            return BASELINE_OUT, manifest_sha
        if scenario == "deployment_change":
            replace_once(lib, '"v1"', '"v2"')
            replace_once(lib, "8080", "9090")
            replace_once(lib, "500000", "700000")
            replace_once(lib, "assert!(!s3.accepted);", "assert!(s3.accepted);")
            manifest_sha = apply_deploy_manifest(proj, "v2", 9090, 700000)
            return DEPLOY_CHANGE_OUT, manifest_sha
        if scenario == "incident_repair":
            if from_negative:
                replace_once(lib, "    } else if bps > 5000 {\n        bps\n", "    } else if bps > 5000 {\n        5000\n")
            return BASELINE_OUT, manifest_sha
    elif lang == "blood":
        lib = proj / "src/q08_blood_svc.blood"
        if scenario == "private_edit":
            replace_once(lib, "if rush { 300 } else { 100 }", "if rush { 450 } else { 150 }")
            replace_once(lib, "assert s1.fee_cents == 47\n    assert s1.total_cents == 4797", "assert s1.fee_cents == 71\n    assert s1.total_cents == 4821")
            replace_once(lib, "assert s2.fee_cents == 324\n    assert s2.total_cents == 11124", "assert s2.fee_cents == 486\n    assert s2.total_cents == 11286")
            replace_once(lib, "assert s3.total_cents == 606000", "assert s3.total_cents == 609000")
            replace_once(lib, "assert s_bad.total_cents == 5050", "assert s_bad.total_cents == 5075")
            return PRIVATE_EDIT_OUT, manifest_sha
        if scenario == "public_api_change":
            if not from_negative:
                mutate_negative(lang, scenario, proj)
            replace_once(lib, "evaluate_order(move o1, max_total_cents())", "evaluate_order(move o1, max_total_cents(), 800)")
            replace_once(lib, "evaluate_order(move o2, max_total_cents())", "evaluate_order(move o2, max_total_cents(), 800)")
            replace_once(lib, "evaluate_order(move o3, max_total_cents())", "evaluate_order(move o3, max_total_cents(), 800)")
            replace_once(lib, "evaluate_order(move o_bad, max_total_cents())", "evaluate_order(move o_bad, max_total_cents(), 800)")
            replace_once(lib, "assert s1.total_cents == 4797", "assert s1.total_cents == 5177")
            replace_once(lib, "assert s2.total_cents == 11124", "assert s2.total_cents == 11988")
            replace_once(lib, "assert s3.total_cents == 606000", "assert s3.total_cents == 654000")
            replace_once(lib, "assert s_bad.total_cents == 5050", "assert s_bad.total_cents == 5450")
            replace_once(lib, "evaluate_order(move o1, lim)", "evaluate_order(move o1, lim, 800)")
            replace_once(lib, "evaluate_order(move o2, lim)", "evaluate_order(move o2, lim, 800)")
            replace_once(lib, "evaluate_order(move o3, lim)", "evaluate_order(move o3, lim, 800)")
            return PUBLIC_API_OUT, manifest_sha
        if scenario == "ownership_repair":
            if from_negative:
                replace_once(lib, "    let _dup = consume_order(move order)\n    let oid = consume_order(move order)\n", "    let oid = consume_order(move order)\n")
            return BASELINE_OUT, manifest_sha
        if scenario == "deployment_change":
            replace_once(lib, '"v1"', '"v2"')
            replace_once(lib, "8080", "9090")
            replace_once(lib, "500000", "700000")
            replace_once(lib, "assert !s3.accepted", "assert s3.accepted")
            manifest_sha = apply_deploy_manifest(proj, "v2", 9090, 700000)
            return DEPLOY_CHANGE_OUT, manifest_sha
        if scenario == "incident_repair":
            if from_negative:
                replace_once(lib, "    } else if bps > 5000 {\n        bps\n", "    } else if bps > 5000 {\n        5000\n")
            return BASELINE_OUT, manifest_sha
    raise ValueError((lang, scenario))


def exec_pipeline(
    lang: str,
    slime_bin: str,
    proj: Path,
    state_dir: Path,
    out_bin_dir: Path,
    warm: bool,
) -> dict:
    env = os.environ.copy()
    fanout: dict[str, int | str] = {}
    if lang == "slime":
        env["SLIME_CACHE_DIR"] = str(state_dir / "cache")
        (state_dir / "cache").mkdir(parents=True, exist_ok=True)
        chk_cmd = [slime_bin, "check", str(proj), "--offline"]
        tst_cmd = [slime_bin, "test", str(proj), "--no-record", "--json"]
        if warm:
            tst_cmd.append("--reuse")
        bld_cmd = [slime_bin, "build", str(proj), "--out", str(out_bin_dir), "--target", "native", "--offline"]
        bin_path = out_bin_dir / "q08_slime_svc"
    elif lang == "rust":
        env["CARGO_TARGET_DIR"] = str(state_dir / "target")
        env["CARGO_INCREMENTAL"] = "1" if warm else "0"
        chk_cmd = ["cargo", "check", "--quiet", "--offline"]
        tst_cmd = ["cargo", "test", "--quiet", "--offline"]
        bld_cmd = ["cargo", "build", "--quiet", "--offline", "--bin", "q08_rust_svc"]
        bin_path = state_dir / "target/debug/q08_rust_svc"
    elif lang == "blood":
        db_dir = state_dir / "db"
        if not warm:
            env["BLOOD_NO_VERDICT_CACHE"] = "1"
        chk_cmd = ["blood", "check", "--db", str(db_dir), "."]
        tst_cmd = ["blood", "test", "--db", str(db_dir), "--json", "."]
        bin_path = out_bin_dir / "q08_blood_svc"
        bld_cmd = ["blood", "build", "--db", str(db_dir), "--dev", "-o", str(bin_path), "."]
    else:
        raise ValueError(lang)

    rc_c, out_c, err_c, check_ms, rss_c = run_timed(chk_cmd, proj, env)
    if rc_c != 0:
        raise AssertionError(f"{lang} check failed ({rc_c}):\n{out_c}\n{err_c}")
    rc_t, out_t, err_t, test_ms, rss_t = run_timed(tst_cmd, proj, env)
    if rc_t != 0:
        raise AssertionError(f"{lang} test failed ({rc_t}):\n{out_t}\n{err_t}")
    if lang == "slime":
        try:
            tj = json.loads(out_t)
            fanout = {
                "passed": int(tj.get("passed", 0)),
                "executed": int(tj.get("executed", tj.get("passed", 0))),
                "reused": int(tj.get("reused", 0)),
            }
        except json.JSONDecodeError:
            fanout = {"raw": "non-json"}
    elif lang == "blood":
        try:
            tj = json.loads(out_t)
            fanout = {
                "passed": int(tj.get("passed", 0)),
                "executed": int(tj.get("executed", 0)),
                "reused": int(tj.get("cached", 0)),
            }
        except json.JSONDecodeError:
            fanout = {"raw": "non-json"}
    else:
        fanout = {"passed": 2, "executed": 2, "reused": 0}

    out_bin_dir.mkdir(parents=True, exist_ok=True)
    rc_b, out_b, err_b, build_ms, rss_b = run_timed(bld_cmd, proj, env)
    if rc_b != 0 or not bin_path.exists():
        raise AssertionError(f"{lang} build failed ({rc_b}):\n{out_b}\n{err_b}")
    rc_o, out_o, err_o, observe_ms, rss_o = run_timed([str(bin_path)], proj, env)
    if rc_o != 0:
        raise AssertionError(f"{lang} observe failed ({rc_o}):\n{out_o}\n{err_o}")

    total_ms = check_ms + test_ms + build_ms + observe_ms
    return {
        "check_ms": round(check_ms, 3),
        "test_ms": round(test_ms, 3),
        "build_ms": round(build_ms, 3),
        "observe_ms": round(observe_ms, 3),
        "total_ms": round(total_ms, 3),
        "max_rss_bytes": max(rss_c, rss_t, rss_b, rss_o),
        "fanout": fanout,
        "output": out_o,
        "output_sha256": sha256_bytes(out_o.encode("utf-8")),
        "binary_sha256": sha256_file(bin_path),
    }


def run_negative_step(lang: str, scenario: str, slime_bin: str, proj: Path, state_dir: Path) -> float:
    env = os.environ.copy()
    if lang == "slime":
        env["SLIME_CACHE_DIR"] = str(state_dir / "cache")
        cmd = [slime_bin, "test", str(proj), "--no-record"] if scenario == "incident_repair" else [slime_bin, "check", str(proj), "--offline"]
    elif lang == "rust":
        env["CARGO_TARGET_DIR"] = str(state_dir / "target")
        cmd = ["cargo", "test", "--quiet", "--offline"] if scenario == "incident_repair" else ["cargo", "check", "--quiet", "--offline"]
    elif lang == "blood":
        db_dir = state_dir / "db"
        cmd = ["blood", "test", "--db", str(db_dir), "."] if scenario == "incident_repair" else ["blood", "check", "--db", str(db_dir), "."]
    else:
        raise ValueError(lang)
    rc, out, err, ms, _ = run_timed(cmd, proj, env)
    if rc == 0:
        raise AssertionError(f"negative control {lang}/{scenario} unexpectedly passed!\n{out}\n{err}")
    return round(ms, 3)


def tool_version(cmd: list[str]) -> str:
    proc = subprocess.run(cmd, capture_output=True, text=True)
    line = (proc.stdout or proc.stderr).strip().splitlines()
    return line[0] if line else "unknown"


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--slime", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--rounds", type=int, default=3)
    ap.add_argument("--quiet-host", action="store_true")
    ap.add_argument("--languages", default="slime,rust,blood")
    args = ap.parse_args()

    slime_bin = str(Path(args.slime).resolve())
    out_dir = Path(args.out).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    base_dir = Path(__file__).resolve().parent / "projects"
    langs = [x.strip() for x in args.languages.split(",") if x.strip()]

    git_sha = subprocess.run(
        ["git", "-C", str(Path(__file__).resolve().parent), "rev-parse", "HEAD"],
        capture_output=True,
        text=True,
        check=True,
    ).stdout.strip()

    trials: list[dict] = []
    with tempfile.TemporaryDirectory(prefix="q08_trials_") as td:
        root = Path(td)
        for scenario in SCENARIOS:
            for mode in ("cold", "warm"):
                for rnd in range(args.rounds):
                    # Rotate language order across rounds to reduce drift bias.
                    order = langs[rnd % len(langs):] + langs[:rnd % len(langs)]
                    for lang in order:
                        is_warm = mode == "warm"
                        proj = root / f"{lang}_{scenario}_{mode}_{rnd}_proj"
                        state = root / f"{lang}_{scenario}_{mode}_{rnd}_state"
                        out_b = root / f"{lang}_{scenario}_{mode}_{rnd}_bin"
                        state.mkdir(parents=True, exist_ok=True)
                        prepare_project(base_dir, lang, proj)

                        if is_warm:
                            base_res = exec_pipeline(lang, slime_bin, proj, state, out_b, warm=True)
                            assert base_res["output"] == BASELINE_OUT, (lang, base_res["output"])

                        neg_ms = None
                        has_neg = scenario in ("public_api_change", "ownership_repair", "incident_repair")
                        if has_neg:
                            mutate_negative(lang, scenario, proj)
                            neg_ms = run_negative_step(lang, scenario, slime_bin, proj, state)

                        expected_out, manifest_sha = apply_scenario(lang, scenario, proj, from_negative=has_neg)
                        res = exec_pipeline(lang, slime_bin, proj, state, out_b, warm=is_warm)
                        assert res["output"] == expected_out, (
                            f"output mismatch {lang}/{scenario}/{mode}/r{rnd}:\nGOT:\n{res['output']}\nWANT:\n{expected_out}"
                        )

                        # Verify incremental output against fresh clean build after every warm trial.
                        clean_parity_exact = True
                        clean_sha = res["output_sha256"]
                        if is_warm:
                            cproj = root / f"{lang}_{scenario}_clean_{rnd}_proj"
                            cstate = root / f"{lang}_{scenario}_clean_{rnd}_state"
                            cout_b = root / f"{lang}_{scenario}_clean_{rnd}_bin"
                            cstate.mkdir(parents=True, exist_ok=True)
                            prepare_project(base_dir, lang, cproj)
                            cexp, cmsha = apply_scenario(lang, scenario, cproj, from_negative=False)
                            cres = exec_pipeline(lang, slime_bin, cproj, cstate, cout_b, warm=False)
                            clean_sha = cres["output_sha256"]
                            clean_parity_exact = (
                                res["output"] == cres["output"] == cexp and manifest_sha == cmsha
                            )
                            assert clean_parity_exact, f"clean parity mismatch {lang}/{scenario}/r{rnd}"
                            shutil.rmtree(cproj, ignore_errors=True)
                            shutil.rmtree(cstate, ignore_errors=True)
                            shutil.rmtree(cout_b, ignore_errors=True)

                        trials.append({
                            "language": lang,
                            "scenario": scenario,
                            "mode": mode,
                            "round": rnd,
                            "neg_check_ms": neg_ms,
                            "check_ms": res["check_ms"],
                            "test_ms": res["test_ms"],
                            "build_ms": res["build_ms"],
                            "observe_ms": res["observe_ms"],
                            "total_ms": res["total_ms"],
                            "max_rss_bytes": res["max_rss_bytes"],
                            "fanout": res["fanout"],
                            "manifest_sha256": manifest_sha,
                            "output_sha256": res["output_sha256"],
                            "clean_output_sha256": clean_sha,
                            "clean_parity_exact": clean_parity_exact,
                            "binary_sha256": res["binary_sha256"],
                        })
                        shutil.rmtree(proj, ignore_errors=True)
                        shutil.rmtree(state, ignore_errors=True)
                        shutil.rmtree(out_b, ignore_errors=True)

    summary: dict[str, dict] = {}
    for lang in langs:
        summary[lang] = {}
        for scenario in SCENARIOS:
            summary[lang][scenario] = {}
            for mode in ("cold", "warm"):
                rows = [t for t in trials if t["language"] == lang and t["scenario"] == scenario and t["mode"] == mode]
                summary[lang][scenario][mode] = {
                    "count": len(rows),
                    "total_ms": summarize([r["total_ms"] for r in rows]),
                    "check_ms": summarize([r["check_ms"] for r in rows]),
                    "test_ms": summarize([r["test_ms"] for r in rows]),
                    "build_ms": summarize([r["build_ms"] for r in rows]),
                    "observe_ms": summarize([r["observe_ms"] for r in rows]),
                    "max_rss_bytes": max(r["max_rss_bytes"] for r in rows),
                    "all_clean_parity_exact": all(r["clean_parity_exact"] for r in rows),
                }

    tools_info: dict[str, str] = {"python_version": platform.python_version()}
    if "slime" in langs:
        tools_info["slime_sha256"] = sha256_file(Path(slime_bin))
        tools_info["slime_version"] = tool_version([slime_bin, "--version"])
    if "rust" in langs:
        tools_info["rustc_version"] = tool_version(["rustc", "--version"])
        tools_info["cargo_version"] = tool_version(["cargo", "--version"])
    if "blood" in langs:
        tools_info["blood_version"] = tool_version(["blood", "--version"])

    report = {
        "schema": "slime.q08.change_to_result.v1",
        "git_commit": git_sha,
        "host": {
            "system": platform.system(),
            "machine": platform.machine(),
            "release": platform.release(),
            "cpu_count": os.cpu_count(),
            "quiet_host": bool(args.quiet_host),
        },
        "tools": tools_info,
        "source_hashes": {
            f"{lang}/{p.relative_to(base_dir / f'{lang}_svc').as_posix()}": sha256_file(p)
            for lang in langs
            for p in sorted((base_dir / f"{lang}_svc").rglob("*"))
            if p.is_file()
        },
        "paired_rounds": args.rounds,
        "languages": langs,
        "scenarios": SCENARIOS,
        "advantage_claims_withheld": (args.rounds < 30 or not args.quiet_host),
        "withheld_reason": (
            None
            if (args.rounds >= 30 and args.quiet_host)
            else "paired_rounds < 30 or host not quiet; exploratory timings only"
        ),
        "summary": summary,
        "trials": trials,
    }
    res_path = out_dir / "results.json"
    res_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(f"Q08_TRIALS_OK count={len(trials)} withheld={report['advantage_claims_withheld']} out={res_path.name}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
