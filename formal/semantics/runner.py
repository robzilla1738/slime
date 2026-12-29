"""Differential harness for Core Slime: interpreter, Slime backends and controls.

Commands:
  hand       run tests/hand and tests/reject through Core and Slime + backends
  generated  run the generated corpus through interpreter/oracle, backends,
             trap samples and rejected-program samples
  controls   run the failing and passing controls
"""

from __future__ import annotations

import argparse
import hashlib
import json
import multiprocessing as mp
import os
import shutil
import subprocess
import sys
import time
from collections import Counter

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

from core_ast import CoreSyntaxError, parse_file, parse
from core_check import check_program
from core_interp import interpret
from generate import generate, generate_accept, generate_reject
from slime_translate import translate, translate_batch

CORE_TO_SLIME_TRAP = {
    "Overflow": "IntegerOverflow",
    "DivByZero": "DivideByZero",
    "Bounds": "OutOfBounds",
    "AssertFailed": "AssertFailed",
    "TaskPanic": "Panic",
}
ALL_SLIME_TRAP_LABELS = [
    "IntegerOverflow",
    "DivideByZero",
    "OutOfBounds",
    "AssertFailed",
    "Panic",
]


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def sanitize_text(text: str, replacements: list[tuple[str, str]]) -> str:
    for old, new in replacements:
        if old:
            text = text.replace(old, new)
    return text


def run_cmd(args: list[str], timeout: float = 180.0, cwd: str | None = None):
    t0 = time.perf_counter()
    try:
        cp = subprocess.run(
            args,
            capture_output=True,
            text=True,
            timeout=timeout,
            cwd=cwd,
        )
        return cp, time.perf_counter() - t0, False
    except subprocess.TimeoutExpired as exc:
        return (
            subprocess.CompletedProcess(args, 124, exc.stdout or "", (exc.stderr or "") + "\nTIMEOUT"),
            time.perf_counter() - t0,
            True,
        )


# ---------------------------------------------------------------------------
# Core outcome comparison


def outcome_of_interp(out: dict) -> dict:
    if out["status"] == "ok":
        return {"status": "ok", "value": out["value"]}
    if out["status"] == "trap":
        return {"status": "trap", "trap": out["trap"]}
    return {"status": out["status"], "diagnostics": out.get("diagnostics", [])}


def compare_core_expected(expected: dict, actual: dict) -> bool:
    if expected["status"] == "ok":
        return actual.get("status") == "ok" and actual.get("value") == expected["value"]
    if expected["status"] == "trap":
        return actual.get("status") == "trap" and actual.get("trap") == expected["trap"]
    return False


# ---------------------------------------------------------------------------
# Hand-written set


def run_hand_slime(
    slime: str,
    progs: list[tuple[str, object, dict]],
    out_dir: str,
    backends: list[str],
) -> tuple[list[dict], list[dict]]:
    rows: list[dict] = []
    failures: list[dict] = []
    for name, prog, expected in progs:
        path = os.path.join(out_dir, name + ".slime")
        src = translate(prog)
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(src)
        cp, _, _ = run_cmd([slime, "check", path, "--json"], timeout=60)
        check_codes = []
        try:
            diags = json.loads(cp.stdout or "[]")
            if isinstance(diags, list):
                check_codes = [d.get("code") for d in diags if d.get("severity") == "error"]
            elif isinstance(diags, dict) and diags.get("ok"):
                check_codes = []
        except Exception:
            check_codes = ["parse-error"]
        row = {"case": name, "backend": "check", "rc": cp.returncode, "codes": check_codes}
        if cp.returncode != 0:
            row["error"] = sanitize_text(cp.stdout[:400], [(out_dir, "<OUT>"), (os.path.dirname(slime), "<SLIME>")])
            failures.append(row)
        rows.append(row)
        if cp.returncode != 0:
            continue
        for backend in backends:
            if backend == "wasm":
                build_dir = os.path.join(out_dir, "wasm_" + name)
                shutil.rmtree(build_dir, ignore_errors=True)
                bcp, dt, _ = run_cmd(
                    [slime, "build", path, "--target", "web", "--lib", "--release", "--out", build_dir],
                    timeout=180,
                )
                if bcp.returncode != 0:
                    r = {
                        "case": name,
                        "backend": "wasm",
                        "status": "build_failed",
                        "elapsed_s": round(dt, 3),
                        "error": sanitize_text(bcp.stderr[:400], [(out_dir, "<OUT>"), (os.path.dirname(slime), "<SLIME>")]),
                    }
                    rows.append(r)
                    failures.append(r)
                    continue
                wasm = os.path.join(build_dir, name + ".wasm")
                script = os.path.join(HERE, "wasm_probe.mjs")
                ncp, dt2, _ = run_cmd(["node", script, wasm], timeout=60)
                actual = {"status": "error"}
                try:
                    actual = json.loads(ncp.stdout)
                except Exception:
                    pass
                ok = False
                if expected["status"] == "ok":
                    ok = actual.get("result") == expected["value"]
                    actual_desc = {"result": actual.get("result")}
                else:
                    ok = "trap" in actual
                    actual_desc = {"trap": "wasm-trap" if "trap" in actual else None}
                r = {
                    "case": name,
                    "backend": "wasm",
                    "expected": expected,
                    "actual": actual_desc,
                    "elapsed_s": round(dt + dt2, 3),
                }
                if not ok:
                    r["error"] = sanitize_text(str(actual), [(out_dir, "<OUT>")])
                    failures.append(r)
                rows.append(r)
                continue
            cp, dt, timed_out = run_cmd(
                [slime, "run", path, "--no-record", "--backend", backend, "--fn", "probe", "--json"],
                timeout=180,
            )
            if expected["status"] == "ok":
                actual_value = None
                status = "error"
                if cp.returncode == 0:
                    try:
                        payload = json.loads(cp.stdout)
                        actual_value = payload.get("result")
                        status = "ok" if "result" in payload else "error"
                    except Exception:
                        status = "error"
                ok = status == "ok" and actual_value == expected["value"]
                r = {
                    "case": name,
                    "backend": backend,
                    "expected": expected,
                    "actual": {"result": actual_value},
                    "elapsed_s": round(dt, 3),
                }
                if not ok:
                    r["error"] = sanitize_text(cp.stderr[:400], [(out_dir, "<OUT>"), (os.path.dirname(slime), "<SLIME>")])
                    failures.append(r)
                rows.append(r)
            else:
                expected_label = CORE_TO_SLIME_TRAP[expected["trap"]]
                ok = cp.returncode != 0 and expected_label in cp.stderr
                r = {
                    "case": name,
                    "backend": backend,
                    "expected": expected,
                    "actual": {"trap_label": expected_label if ok else None},
                    "rc": cp.returncode,
                    "elapsed_s": round(dt, 3),
                }
                if not ok:
                    r["error"] = sanitize_text(cp.stderr[:400], [(out_dir, "<OUT>"), (os.path.dirname(slime), "<SLIME>")])
                    failures.append(r)
                rows.append(r)
    return rows, failures


def cmd_hand(args):
    manifest = json.load(open(os.path.join(HERE, "tests", "manifest.json"), encoding="utf-8"))
    out_dir = os.path.abspath(args.out)
    os.makedirs(out_dir, exist_ok=True)
    backends = [b for b in args.backends.split(",") if b]
    hand_progs = []
    reject_progs = []
    rows = []
    failures = []
    core_rows = []
    for name in sorted(manifest["hand"]):
        path = os.path.join(HERE, "tests", "hand", name + ".core")
        try:
            prog = parse_file(path)
        except CoreSyntaxError as exc:
            failures.append({"case": name, "stage": "parse", "error": str(exc)})
            continue
        diags = [d for d in check_program(prog) if d.code.startswith("C")]
        out = interpret(prog, skip_check=True)
        actual = outcome_of_interp(out)
        expected = manifest["hand"][name]
        ok = not diags and compare_core_expected(expected, actual)
        r = {
            "case": name,
            "stage": "core",
            "expected": expected,
            "actual": actual,
            "diagnostics": [d.as_dict() for d in diags],
            "ok": ok,
            "tags": expected.get("tags", []),
        }
        core_rows.append(r)
        rows.append(r)
        if not ok:
            failures.append(r)
        if not diags:
            hand_progs.append((name, prog, expected))
    # Reject fixtures
    reject_rows = []
    for name in sorted(manifest["reject"]):
        entry = manifest["reject"][name]
        path = os.path.join(HERE, "tests", "reject", name + ".core")
        try:
            prog = parse_file(path)
        except CoreSyntaxError as exc:
            failures.append({"case": "reject/" + name, "stage": "parse", "error": str(exc)})
            continue
        diags = [d for d in check_program(prog) if d.code.startswith("C")]
        codes = sorted(set(d.code for d in diags))
        core_ok = (
            bool(diags)
            and any(c in entry["core_codes"] for c in codes)
            and all(c in entry["core_codes"] for c in codes)
        )
        r = {"case": "reject/" + name, "stage": "core", "codes": codes, "expected": entry["core_codes"], "ok": core_ok}
        rows.append(r)
        reject_rows.append(r)
        if not core_ok:
            failures.append(r)
        # Translate and check Slime even though the Core checker rejected it.
        try:
            src = translate(prog)
        except Exception as exc:
            failures.append({"case": "reject/" + name, "stage": "translate", "error": repr(exc)})
            continue
        spath = os.path.join(out_dir, "reject_" + name + ".slime")
        with open(spath, "w", encoding="utf-8") as fh:
            fh.write(src)
        cp, dt, _ = run_cmd([args.slime, "check", spath, "--json"], timeout=60)
        scodes = []
        try:
            diags_s = json.loads(cp.stdout or "[]")
            scodes = sorted(set(d.get("code") for d in diags_s if d.get("severity") == "error"))
        except Exception:
            pass
        slime_ok = (
            cp.returncode != 0
            and bool(scodes)
            and any(c in entry["slime_codes"] for c in scodes)
            and all(c in entry["slime_codes"] for c in scodes)
        )
        sr = {
            "case": "reject/" + name,
            "stage": "slime_check",
            "codes": scodes,
            "expected": entry["slime_codes"],
            "ok": slime_ok,
            "elapsed_s": round(dt, 3),
        }
        rows.append(sr)
        reject_rows.append(sr)
        if not slime_ok:
            sr["stderr"] = sanitize_text(cp.stderr[:300], [(out_dir, "<OUT>"), (os.path.dirname(args.slime), "<SLIME>")])
            failures.append(sr)
    # Run accepted/trap hand programs through Slime and every backend.
    if args.slime:
        srows, sfail = run_hand_slime(args.slime, hand_progs, out_dir, backends)
        rows.extend(srows)
        failures.extend(sfail)
    summary = {
        "command": "hand",
        "binary_sha256": sha256_file(args.slime) if args.slime else None,
        "backends": backends,
        "rows": rows,
        "passed": len(rows) - len(failures),
        "failed": len(failures),
        "failures": failures,
        "ok": not failures,
    }
    if args.json_out:
        with open(args.json_out, "w", encoding="utf-8") as fh:
            json.dump(summary, fh, indent=2)
    print(json.dumps({
        "command": "hand",
        "core_cases": len(core_rows),
        "reject_cases": len(reject_rows),
        "rows": len(rows),
        "failures": len(failures),
        "ok": not failures,
        "binary_sha256": summary["binary_sha256"],
    }))
    if failures:
        for f in failures[:10]:
            print("FAIL", json.dumps(f)[:800], file=sys.stderr)
    return 0 if not failures else 1


# ---------------------------------------------------------------------------
# Generated interpreter/oracle suite


def _mix64(x: int) -> int:
    x &= (1 << 64) - 1
    x ^= x >> 30
    x = (x * 0xBF58476D1CE4E5B9) & ((1 << 64) - 1)
    x ^= x >> 27
    x = (x * 0x94D049BB133111EB) & ((1 << 64) - 1)
    x ^= x >> 31
    return x


def _interp_chunk(args):
    start, count = args
    from generate import generate
    from core_check import check_program
    from core_interp import interpret

    fam_counts = Counter()
    tag_counts = Counter()
    status_counts = Counter()
    trap_counts = Counter()
    acc1 = 0
    acc2 = 0
    mismatches = []
    ok = 0
    for seed in range(start, start + count):
        g = generate(seed)
        ds = [d for d in check_program(g.program) if d.code.startswith("C")]
        if ds:
            if len(mismatches) < 5:
                mismatches.append({"seed": seed, "kind": "unexpected_core_reject", "codes": [d.code for d in ds]})
            continue
        out = interpret(g.program, skip_check=True)
        actual = outcome_of_interp(out)
        exp = g.expected
        if not compare_core_expected(exp, actual):
            if len(mismatches) < 5:
                mismatches.append({"seed": seed, "kind": "oracle_mismatch", "expected": exp, "actual": actual})
            continue
        ok += 1
        fam_counts[g.family] += 1
        for t in g.tags:
            tag_counts[t] += 1
        status_counts[actual["status"]] += 1
        token = str(actual.get("value")) if actual["status"] == "ok" else actual.get("trap", "")
        if actual["status"] == "trap":
            trap_counts[token] += 1
        if actual["status"] == "ok":
            token_code = int(token)
        else:
            token_code = int.from_bytes(hashlib.sha256(token.encode()).digest()[:8], "little") & 0xFFFFFFFF
        h = _mix64(seed * 0x9E3779B97F4A7C15 + token_code)
        acc1 = (acc1 + h) & ((1 << 64) - 1)
        acc2 = (acc2 + (_mix64(seed + 0xD1B54A32D192ED03) ^ h)) & ((1 << 64) - 1)
    return {
        "start": start,
        "count": count,
        "ok": ok,
        "mismatches": mismatches,
        "families": dict(fam_counts),
        "tags": dict(tag_counts),
        "statuses": dict(status_counts),
        "traps": dict(trap_counts),
        "acc1": acc1,
        "acc2": acc2,
    }


def run_interp_suite(count: int, workers: int, seed_start: int = 0):
    workers = max(1, workers)
    chunk_size = max(1000, min(25000, (count + workers * 4 - 1) // (workers * 4)))
    jobs = []
    s = seed_start
    end = seed_start + count
    while s < end:
        n = min(chunk_size, end - s)
        jobs.append((s, n))
        s += n
    t0 = time.perf_counter()
    merged = {
        "families": Counter(),
        "tags": Counter(),
        "statuses": Counter(),
        "traps": Counter(),
        "acc1": 0,
        "acc2": 0,
        "mismatches": [],
        "ok": 0,
    }
    if workers == 1:
        results = map(_interp_chunk, jobs)
        pool = None
    else:
        pool = mp.Pool(workers)
        results = pool.imap_unordered(_interp_chunk, jobs)
    try:
        for i, r in enumerate(results, 1):
            merged["ok"] += r["ok"]
            merged["families"].update(r["families"])
            merged["tags"].update(r["tags"])
            merged["statuses"].update(r["statuses"])
            merged["traps"].update(r["traps"])
            merged["acc1"] = (merged["acc1"] + r["acc1"]) & ((1 << 64) - 1)
            merged["acc2"] = (merged["acc2"] + r["acc2"]) & ((1 << 64) - 1)
            merged["mismatches"].extend(r["mismatches"])
            if len(merged["mismatches"]) > 20:
                merged["mismatches"] = merged["mismatches"][:20]
            if os.environ.get("H03_PROGRESS") and (i % 20 == 0 or i == len(jobs)):
                print(f"interp chunks {i}/{len(jobs)} ok={merged['ok']}", file=sys.stderr)
    finally:
        if pool is not None:
            pool.close()
            pool.join()
    elapsed = time.perf_counter() - t0
    return {
        "count": count,
        "seed_start": seed_start,
        "workers": workers,
        "checked_ok": merged["ok"],
        "families": dict(merged["families"]),
        "tags": dict(merged["tags"]),
        "statuses": dict(merged["statuses"]),
        "traps": dict(merged["traps"]),
        "digest": f"{merged['acc1']:016x}{merged['acc2']:016x}",
        "mismatches": merged["mismatches"],
        "elapsed_s": round(elapsed, 3),
        "ok": not merged["mismatches"] and merged["ok"] == count,
    }


def _reject_chunk(args):
    start, count = args
    from generate import generate_reject
    from core_check import check_program

    ok = 0
    mismatches = []
    codes = Counter()
    variants = Counter()
    for seed in range(start, start + count):
        g = generate_reject(seed)
        ds = [d for d in check_program(g.program) if d.code.startswith("C")]
        got = sorted(set(d.code for d in ds))
        allowed = g.expected["core_codes"]
        if ds and any(c in allowed for c in got) and all(c in allowed for c in got):
            ok += 1
            for c in got:
                codes[c] += 1
            variants[g.tags[-1]] += 1
        elif len(mismatches) < 10:
            mismatches.append({"seed": seed, "expected": allowed, "actual": got, "tags": g.tags})
    return {"start": start, "count": count, "ok": ok, "codes": dict(codes), "variants": dict(variants), "mismatches": mismatches}


def _unique_chunk(args):
    start, count = args
    from generate import canonical_source, generate

    digests = []
    for seed in range(start, start + count):
        g = generate(seed)
        src = canonical_source(g).encode("utf-8")
        digests.append((hashlib.blake2b(src, digest_size=16).digest(), g.expected["status"]))
    return digests


def run_uniqueness(count: int, workers: int, seed_start: int = 0):
    workers = max(1, workers)
    chunk_size = max(500, min(10000, (count + workers * 4 - 1) // (workers * 4)))
    jobs = []
    s = seed_start
    end = seed_start + count
    while s < end:
        n = min(chunk_size, end - s)
        jobs.append((s, n))
        s += n
    t0 = time.perf_counter()
    if workers == 1:
        results = map(_unique_chunk, jobs)
        pool = None
    else:
        pool = mp.Pool(workers)
        results = pool.imap_unordered(_unique_chunk, jobs)
    values, traps = set(), set()
    value_count = trap_count = 0
    total = 0
    try:
        for chunk in results:
            for digest, status in chunk:
                total += 1
                if status == "ok":
                    value_count += 1
                    values.add(digest)
                elif status == "trap":
                    trap_count += 1
                    traps.add(digest)
                else:
                    raise ValueError(f"unexpected generated status {status!r}")
    finally:
        if pool is not None:
            pool.close()
            pool.join()
    overlap = len(values & traps)
    unique = len(values) + len(traps) - overlap
    return {
        "command": "uniqueness",
        "identity": "program-without-trace-seed-wrapper",
        "count": count,
        "seed_start": seed_start,
        "workers": workers,
        "rendered": total,
        "unique": unique,
        "duplicates": total - unique,
        "value_programs": value_count,
        "unique_values": len(values),
        "value_duplicates": value_count - len(values),
        "trap_programs": trap_count,
        "unique_traps": len(traps),
        "trap_duplicates": trap_count - len(traps),
        "cross_status_collisions": overlap,
        "elapsed_s": round(time.perf_counter() - t0, 3),
        "ok": total == count and len(values) >= 1_000_000 and overlap == 0,
    }


def run_reject_core_suite(count: int, workers: int):
    jobs = []
    s = 0
    chunk = max(500, min(5000, (count + workers - 1) // workers))
    while s < count:
        n = min(chunk, count - s)
        jobs.append((s, n))
        s += n
    t0 = time.perf_counter()
    merged = {"ok": 0, "codes": Counter(), "variants": Counter(), "mismatches": []}
    if workers == 1:
        results = map(_reject_chunk, jobs)
        pool = None
    else:
        pool = mp.Pool(workers)
        results = pool.imap_unordered(_reject_chunk, jobs)
    try:
        for r in results:
            merged["ok"] += r["ok"]
            merged["codes"].update(r["codes"])
            merged["variants"].update(r["variants"])
            merged["mismatches"].extend(r["mismatches"])
    finally:
        if pool is not None:
            pool.close()
            pool.join()
    return {
        "count": count,
        "checked_ok": merged["ok"],
        "codes": dict(merged["codes"]),
        "variants": dict(merged["variants"]),
        "mismatches": merged["mismatches"],
        "elapsed_s": round(time.perf_counter() - t0, 3),
        "ok": not merged["mismatches"] and merged["ok"] == count,
    }


# ---------------------------------------------------------------------------
# Backend runs for generated programs


def select_value_programs(count: int, seed_start: int, max_scan: int | None = None):
    selected = []
    seed = seed_start
    scanned = 0
    limit = max_scan or (count * 20 + 10000)
    while len(selected) < count and scanned < limit:
        g = generate(seed)
        seed += 1
        scanned += 1
        if g.expected.get("status") != "ok":
            continue
        # Cross-check the interpreter before using the oracle value in a backend comparison.
        out = interpret(g.program, skip_check=True)
        if not compare_core_expected(g.expected, outcome_of_interp(out)):
            raise RuntimeError(f"interpreter disagreement on backend case seed {g.seed}")
        selected.append(g)
    if len(selected) < count:
        raise RuntimeError(f"only found {len(selected)} value programs out of {count}")
    return selected


def run_generated_backends(
    slime: str,
    out_dir: str,
    cases: int,
    batch_size: int,
    backends: list[str],
    seed_start: int,
):
    rows = []
    failures = []
    totals = {b: {"batches": 0, "cases": 0, "elapsed_s": 0.0} for b in backends}
    if cases <= 0:
        return rows, failures, totals
    selected = select_value_programs(cases, seed_start)
    for b_idx in range(0, len(selected), batch_size):
        batch = selected[b_idx : b_idx + batch_size]
        expected = 0
        src = translate_batch([g.program for g in batch], [g.expected["value"] for g in batch])
        name = f"batch_{b_idx // batch_size:05d}"
        path = os.path.join(out_dir, name + ".slime")
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(src)
        for backend in backends:
            if backend == "wasm":
                bdir = os.path.join(out_dir, "wasm_" + name)
                shutil.rmtree(bdir, ignore_errors=True)
                cp, dt_build, _ = run_cmd(
                    [slime, "build", path, "--target", "web", "--lib", "--release", "--out", bdir],
                    timeout=600,
                )
                if cp.returncode != 0:
                    r = {
                        "batch": name,
                        "backend": "wasm",
                        "cases": len(batch),
                        "expected": expected,
                        "status": "build_failed",
                        "error": sanitize_text(cp.stderr[:400], [(out_dir, "<OUT>"), (os.path.dirname(slime), "<SLIME>")]),
                    }
                    rows.append(r)
                    failures.append(r)
                    totals["wasm"]["batches"] += 1
                    continue
                wasm = os.path.join(bdir, name + ".wasm")
                ncp, dt_run, _ = run_cmd(["node", os.path.join(HERE, "wasm_probe.mjs"), wasm], timeout=180)
                actual = None
                try:
                    payload = json.loads(ncp.stdout)
                    actual = payload.get("result")
                except Exception:
                    actual = None
                ok = type(actual) is int and actual == expected
                r = {
                    "batch": name,
                    "backend": "wasm",
                    "cases": len(batch),
                    "expected": expected,
                    "actual": actual,
                    "elapsed_s": round(dt_build + dt_run, 3),
                    "codes": len(src),
                }
                if not ok:
                    r["error"] = sanitize_text(ncp.stderr[:400], [(out_dir, "<OUT>")])
                    failures.append(r)
                rows.append(r)
                totals["wasm"]["batches"] += 1
                totals["wasm"]["cases"] += len(batch)
                totals["wasm"]["elapsed_s"] += dt_build + dt_run
                continue
            cp, dt, _ = run_cmd(
                [slime, "run", path, "--no-record", "--backend", backend, "--fn", "probe", "--json"],
                timeout=600,
            )
            actual = None
            if cp.returncode == 0:
                try:
                    actual = json.loads(cp.stdout).get("result")
                except Exception:
                    actual = None
            ok = type(actual) is int and actual == expected
            r = {
                "batch": name,
                "backend": backend,
                "cases": len(batch),
                "expected": expected,
                "actual": actual,
                "elapsed_s": round(dt, 3),
                "source_bytes": len(src),
            }
            if not ok:
                r["error"] = sanitize_text(cp.stderr[:400], [(out_dir, "<OUT>"), (os.path.dirname(slime), "<SLIME>")])
                failures.append(r)
            rows.append(r)
            totals[backend]["batches"] += 1
            totals[backend]["cases"] += len(batch)
            totals[backend]["elapsed_s"] += dt
    for b in totals:
        totals[b]["elapsed_s"] = round(totals[b]["elapsed_s"], 3)
    return rows, failures, totals


def _bulk_backend_worker(args):
    slime, backend, seed_start, seed_end, batch_size, out_dir, tag = args
    from generate import generate

    progs = []
    vals = []
    batches = 0
    cases = 0
    failures = []
    scanned = 0

    def flush():
        nonlocal batches, cases, progs, vals
        if not progs:
            return
        expected = 0
        name = f"bulk_{tag}_{batches:05d}"
        path = os.path.join(out_dir, name + ".slime")
        try:
            with open(path, "w", encoding="utf-8") as fh:
                fh.write(translate_batch(progs, vals))
            if backend == "wasm":
                bdir = os.path.join(out_dir, name + "_w")
                shutil.rmtree(bdir, ignore_errors=True)
                cp, _, _ = run_cmd(
                    [slime, "build", path, "--target", "web", "--lib", "--release", "--out", bdir],
                    timeout=600,
                )
                actual = None
                if cp.returncode == 0:
                    wasm = os.path.join(bdir, name + ".wasm")
                    ncp, _, _ = run_cmd(["node", os.path.join(HERE, "wasm_probe.mjs"), wasm], timeout=180)
                    try:
                        actual = json.loads(ncp.stdout).get("result")
                    except Exception:
                        actual = None
                else:
                    failures.append({"batch": name, "error": cp.stderr[:200]})
                shutil.rmtree(bdir, ignore_errors=True)
            else:
                cp, _, _ = run_cmd(
                    [slime, "run", path, "--no-record", "--backend", backend, "--fn", "probe", "--json"],
                    timeout=600,
                )
                actual = None
                if cp.returncode == 0:
                    try:
                        actual = json.loads(cp.stdout).get("result")
                    except Exception:
                        actual = None
                else:
                    failures.append({"batch": name, "error": cp.stderr[:200]})
            if (type(actual) is not int or actual != expected) and not any(f.get("batch") == name for f in failures):
                failures.append({"batch": name, "expected": expected, "actual": actual})
            batches += 1
            cases += len(progs)
        finally:
            try:
                os.remove(path)
            except OSError:
                pass
            progs = []
            vals = []

    for seed in range(seed_start, seed_end):
        g = generate(seed)
        scanned += 1
        if g.expected.get("status") != "ok":
            continue
        progs.append(g.program)
        vals.append(g.expected["value"])
        if len(progs) >= batch_size:
            flush()
    flush()
    return {
        "tag": tag,
        "seed_start": seed_start,
        "seed_end": seed_end,
        "scanned": scanned,
        "cases": cases,
        "batches": batches,
        "failures": failures[:10],
    }


def cmd_bulk_backend(args):
    out_dir = os.path.abspath(args.out)
    os.makedirs(out_dir, exist_ok=True)
    total_seeds = args.seed_end - args.seed_start
    workers = max(1, min(args.workers, total_seeds))
    ranges = []
    for i in range(workers):
        s = args.seed_start + (total_seeds * i) // workers
        e = args.seed_start + (total_seeds * (i + 1)) // workers
        if s < e:
            ranges.append((args.slime, args.backend, s, e, args.batch_size, out_dir, i))
    t0 = time.perf_counter()
    if workers == 1:
        results = [_bulk_backend_worker(ranges[0])]
    else:
        with mp.Pool(workers) as pool:
            results = pool.map(_bulk_backend_worker, ranges)
    failures = []
    cases = 0
    batches = 0
    scanned = 0
    for r in results:
        cases += r["cases"]
        batches += r["batches"]
        scanned += r["scanned"]
        failures.extend(r["failures"])
    report = {
        "command": "bulk-backend",
        "comparison": "exact-i32",
        "backend": args.backend,
        "seed_start": args.seed_start,
        "seed_end": args.seed_end,
        "scanned_programs": scanned,
        "value_programs": cases,
        "batches": batches,
        "batch_size": args.batch_size,
        "workers": workers,
        "elapsed_s": round(time.perf_counter() - t0, 3),
        "failures": failures[:20],
        "binary_sha256": sha256_file(args.slime),
        "ok": not failures and cases > 0,
    }
    if args.json_out:
        with open(args.json_out, "w", encoding="utf-8") as fh:
            json.dump(report, fh, indent=2)
    print(json.dumps({k: v for k, v in report.items() if k != "failures"}))
    if failures:
        for f in failures[:5]:
            print("FAIL", json.dumps(f)[:500], file=sys.stderr)
    return 0 if report["ok"] else 1


def select_trap_programs(per_kind: int):
    by_kind: dict[str, list] = {
        "Overflow": [],
        "DivByZero": [],
        "Bounds": [],
        "AssertFailed": [],
        "TaskPanic": [],
    }
    seed = 500_000
    scanned = 0
    while any(len(v) < per_kind for v in by_kind.values()) and scanned < 200_000:
        g = generate_accept(seed, "trap")
        seed += 1
        scanned += 1
        if g.expected.get("status") == "trap":
            k = g.expected["trap"]
            if k in by_kind and len(by_kind[k]) < per_kind:
                by_kind[k].append(g)
    return [g for k in by_kind for g in by_kind[k]]


def run_generated_traps(
    slime: str,
    out_dir: str,
    per_kind: int,
    backends: list[str],
):
    rows = []
    failures = []
    if per_kind <= 0:
        return rows, failures
    selected = select_trap_programs(per_kind)
    for g in selected:
        out = interpret(g.program, skip_check=True)
        if not compare_core_expected(g.expected, outcome_of_interp(out)):
            failures.append({"seed": g.seed, "stage": "interp", "expected": g.expected, "actual": out})
            continue
        name = f"trap_{g.expected['trap']}_{g.seed}"
        path = os.path.join(out_dir, name + ".slime")
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(translate(g.program))
        for backend in backends:
            if backend == "wasm":
                bdir = os.path.join(out_dir, "wasm_" + name)
                shutil.rmtree(bdir, ignore_errors=True)
                cp, dt, _ = run_cmd(
                    [slime, "build", path, "--target", "web", "--lib", "--release", "--out", bdir],
                    timeout=180,
                )
                if cp.returncode != 0:
                    r = {"case": name, "backend": "wasm", "status": "build_failed"}
                    failures.append(r)
                    rows.append(r)
                    continue
                wasm = os.path.join(bdir, name + ".wasm")
                ncp, dt2, _ = run_cmd(["node", os.path.join(HERE, "wasm_probe.mjs"), wasm], timeout=60)
                actual = {}
                try:
                    actual = json.loads(ncp.stdout)
                except Exception:
                    pass
                ok = "trap" in actual
                r = {
                    "case": name,
                    "seed": g.seed,
                    "expected_trap": g.expected["trap"],
                    "backend": "wasm",
                    "actual": {"trap": "wasm-trap" if ok else None},
                    "ok": ok,
                    "elapsed_s": round(dt + dt2, 3),
                }
                if not ok:
                    failures.append(r)
                rows.append(r)
                continue
            cp, dt, _ = run_cmd(
                [slime, "run", path, "--no-record", "--backend", backend, "--fn", "probe", "--json"],
                timeout=180,
            )
            label = CORE_TO_SLIME_TRAP[g.expected["trap"]]
            ok = cp.returncode != 0 and label in cp.stderr
            r = {
                "case": name,
                "seed": g.seed,
                "expected_trap": g.expected["trap"],
                "backend": backend,
                "actual": {"trap_label": label if ok else None},
                "ok": ok,
                "elapsed_s": round(dt, 3),
            }
            if not ok:
                r["error"] = sanitize_text(cp.stderr[:300], [(out_dir, "<OUT>"), (os.path.dirname(slime), "<SLIME>")])
                failures.append(r)
            rows.append(r)
    return rows, failures


def run_reject_slime_samples(slime: str, out_dir: str, count: int):
    rows = []
    failures = []
    for seed in range(count):
        g = generate_reject(seed)
        allowed = g.expected["slime_codes"]
        name = f"reject_gen_{seed:05d}"
        try:
            src = translate(g.program)
        except Exception as exc:
            failures.append({"seed": seed, "stage": "translate", "error": repr(exc)})
            continue
        path = os.path.join(out_dir, name + ".slime")
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(src)
        cp, dt, _ = run_cmd([slime, "check", path, "--json"], timeout=60)
        codes = []
        try:
            diags = json.loads(cp.stdout or "[]")
            codes = sorted(set(d.get("code") for d in diags if d.get("severity") == "error"))
        except Exception:
            pass
        ok = (
            cp.returncode != 0
            and bool(codes)
            and any(c in allowed for c in codes)
            and all(c in allowed for c in codes)
        )
        r = {
            "seed": seed,
            "variant": g.tags[-1],
            "expected": allowed,
            "codes": codes,
            "ok": ok,
            "elapsed_s": round(dt, 3),
        }
        if not ok:
            r["error"] = sanitize_text(cp.stderr[:300], [(out_dir, "<OUT>"), (os.path.dirname(slime), "<SLIME>")])
            failures.append(r)
        rows.append(r)
    return rows, failures


# ---------------------------------------------------------------------------
# Commands


def cmd_generated(args):
    out_dir = os.path.abspath(args.out)
    os.makedirs(out_dir, exist_ok=True)
    backends = [b for b in args.backends.split(",") if b]
    result: dict = {
        "command": "generated",
        "binary_sha256": sha256_file(args.slime) if args.slime else None,
        "backends": backends,
    }
    failures = []
    if args.count > 0:
        if args.mode == "accept":
            interp_res = run_interp_suite(args.count, args.workers, args.seed_start)
            result["interpreter"] = interp_res
            if not interp_res["ok"]:
                failures.extend(interp_res["mismatches"][:10])
        else:
            rej = run_reject_core_suite(args.count, args.workers)
            result["reject_core"] = rej
            if not rej["ok"]:
                failures.extend(rej["mismatches"][:10])
    if args.backend_cases > 0 and args.slime:
        brows, bfail, btot = run_generated_backends(
            args.slime,
            out_dir,
            args.backend_cases,
            args.batch_size,
            [b for b in backends if b in ("vm", "jit", "native", "wasm")],
            args.backend_seed_start,
        )
        result["backend_batches"] = {"rows": brows, "totals": btot}
        failures.extend(bfail)
    if args.trap_per_kind > 0 and args.slime:
        trows, tfail = run_generated_traps(args.slime, out_dir, args.trap_per_kind, backends)
        result["trap_samples"] = {"rows": trows, "cases": len(trows)}
        failures.extend(tfail)
    if args.reject_slime_samples > 0 and args.slime:
        rrows, rfail = run_reject_slime_samples(args.slime, out_dir, args.reject_slime_samples)
        result["reject_slime_samples"] = {
            "rows": rrows,
            "checked": len(rrows),
            "passed": sum(1 for r in rrows if r["ok"]),
        }
        failures.extend(rfail)
    result["ok"] = not failures
    result["failure_count"] = len(failures)
    if failures:
        result["failures"] = failures[:30]
    if args.json_out:
        with open(args.json_out, "w", encoding="utf-8") as fh:
            json.dump(result, fh, indent=2)
    brief = {
        "command": "generated",
        "ok": result["ok"],
        "failure_count": len(failures),
        "interpreter": result.get("interpreter", {}).get("checked_ok"),
        "interpreter_elapsed_s": result.get("interpreter", {}).get("elapsed_s"),
        "interpreter_digest": result.get("interpreter", {}).get("digest"),
        "reject_core": result.get("reject_core", {}).get("checked_ok"),
        "backend_cases": {k: v["cases"] for k, v in result.get("backend_batches", {}).get("totals", {}).items()},
        "trap_rows": result.get("trap_samples", {}).get("cases", 0),
        "reject_slime_passed": result.get("reject_slime_samples", {}).get("passed", 0),
        "binary_sha256": result["binary_sha256"],
    }
    print(json.dumps(brief))
    if failures:
        for f in failures[:10]:
            print("FAIL", json.dumps(f)[:800], file=sys.stderr)
    return 0 if result["ok"] else 1


def cmd_controls(args):
    """Failing and passing controls that prove the harness is not vacuous."""
    checks = []
    # 1. Failing control: the comparator rejects a deliberately wrong answer.
    wrong = compare_core_expected({"status": "ok", "value": 1}, {"status": "ok", "value": 2})
    wrong_trap = compare_core_expected({"status": "trap", "trap": "Overflow"}, {"status": "ok", "value": 1})
    checks.append({"name": "wrong_value_is_rejected", "ok": wrong is False})
    checks.append({"name": "missing_trap_is_rejected", "ok": wrong_trap is False})
    # 2. Passing control: a hand-written program with a literal expected answer.
    prog = parse_file(os.path.join(HERE, "tests", "hand", "arith.core"))
    out = outcome_of_interp(interpret(prog, skip_check=True))
    checks.append({"name": "literal_answer_passes", "ok": compare_core_expected({"status": "ok", "value": 30}, out)})
    # 3. Dynamic ownership/runtime controls: skip the static checker and prove
    #    that the interpreter traps on free/loan misuse instead of reading.
    for name, body, trap in [
        (
            "dynamic_use_after_move",
            '(program (fn probe () -> Int (let mut v (buf) (do (push! v 1) (let w (move v) (add (len w) (len v)))))))',
            "UseAfterMove",
        ),
        (
            "dynamic_stale_view",
            '(program (fn probe () -> Int (let mut v (buf) (do (push! v 1) (let s (view v) (do (push! v 2) (len s)))))))',
            "StaleView",
        ),
        (
            "dynamic_move_across_view",
            '(program (fn probe () -> Int (let mut v (buf) (do (push! v 1) (let s (view v) (let w (move v) (len s)))))))',
            "StaleView",
        ),
        (
            "dynamic_write_through_shared_view",
            '(program (fn probe () -> Int (let mut v (buf) (do (push! v 1) (let s (view v) (do (set! s 0 2) (len s)))))))',
            "Exclusivity",
        ),
    ]:
        p = parse(body)
        skipped = outcome_of_interp(interpret(p, skip_check=True))
        rejected = interpret(p, skip_check=False)
        checks.append({
            "name": name,
            "ok": skipped.get("status") == "trap" and skipped.get("trap") == trap and rejected.get("status") == "rejected",
            "skipped": skipped,
            "checked": rejected.get("status"),
        })
    # 4. Core checker catches every rejected hand fixture while the interpreter
    #    without checking traps on the dynamic twins above.
    # 5. Independent oracle control: arithmetic oracle detects overflow.
    from oracle import OracleTrap, pure_eval
    from core_ast import BinOp, IntLit
    oracle_trap = None
    try:
        pure_eval(BinOp("add", IntLit(2147483647), IntLit(1)), {})
    except OracleTrap as exc:
        oracle_trap = exc.kind
    checks.append({"name": "oracle_overflow_control", "ok": oracle_trap == "Overflow"})
    failures = [c for c in checks if not c["ok"]]
    summary = {
        "command": "controls",
        "checks": checks,
        "passed": len(checks) - len(failures),
        "failed": len(failures),
        "ok": not failures,
    }
    if args.json_out:
        with open(args.json_out, "w", encoding="utf-8") as fh:
            json.dump(summary, fh, indent=2)
    print(json.dumps({"command": "controls", "passed": summary["passed"], "failed": summary["failed"], "ok": summary["ok"]}))
    for c in checks:
        if not c["ok"]:
            print("FAIL", json.dumps(c), file=sys.stderr)
    return 0 if not failures else 1


def cmd_uniqueness(args):
    res = run_uniqueness(args.count, args.workers, args.seed_start)
    if args.json_out:
        with open(args.json_out, "w", encoding="utf-8") as fh:
            json.dump(res, fh, indent=2)
    print(json.dumps(res))
    return 0 if res["ok"] else 1


def main(argv=None):
    parser = argparse.ArgumentParser(description="Core Slime differential harness")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p = sub.add_parser("uniqueness")
    p.add_argument("--count", type=int, default=20000)
    p.add_argument("--workers", type=int, default=1)
    p.add_argument("--seed-start", type=int, default=0)
    p.add_argument("--json-out")
    p.set_defaults(func=cmd_uniqueness)

    p = sub.add_parser("hand")
    p.add_argument("--slime", default="")
    p.add_argument("--out", required=True)
    p.add_argument("--backends", default="vm,jit,native,wasm")
    p.add_argument("--json-out")
    p.set_defaults(func=cmd_hand)

    p = sub.add_parser("generated")
    p.add_argument("--slime", default="")
    p.add_argument("--out", required=True)
    p.add_argument("--mode", choices=["accept", "reject"], default="accept")
    p.add_argument("--count", type=int, default=0)
    p.add_argument("--workers", type=int, default=1)
    p.add_argument("--seed-start", type=int, default=0)
    p.add_argument("--backend-cases", type=int, default=0)
    p.add_argument("--backend-seed-start", type=int, default=0)
    p.add_argument("--batch-size", type=int, default=1000)
    p.add_argument("--backends", default="vm,jit,native,wasm")
    p.add_argument("--trap-per-kind", type=int, default=0)
    p.add_argument("--reject-slime-samples", type=int, default=0)
    p.add_argument("--json-out")
    p.set_defaults(func=cmd_generated)

    p = sub.add_parser("bulk-backend")
    p.add_argument("--slime", required=True)
    p.add_argument("--backend", choices=["vm", "jit", "native", "wasm"], required=True)
    p.add_argument("--seed-start", type=int, default=0)
    p.add_argument("--seed-end", type=int, required=True)
    p.add_argument("--batch-size", type=int, default=1000)
    p.add_argument("--workers", type=int, default=1)
    p.add_argument("--out", required=True)
    p.add_argument("--json-out")
    p.set_defaults(func=cmd_bulk_backend)

    p = sub.add_parser("controls")
    p.add_argument("--json-out")
    p.set_defaults(func=cmd_controls)

    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
