#!/usr/bin/env python3
"""T09 single-command agent workflow, context packs, anti-tamper grader, and study auditor.

Never invokes paid model APIs. Reports exact per-step costs, per-family confidence
intervals, harmful edits, false acceptances, and Slime-vs-Rust token comparisons.
"""
from __future__ import annotations

import argparse
from collections import Counter, defaultdict
import hashlib
import json
import random
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[2]
T09_CORPUS = HERE / "repair_corpus"
V007_CORPUS = REPO / "bench" / "v007" / "agent_bench"
FIRST_USE_DIR = HERE / "first_use"

TEST_BLOCK_RE = re.compile(r'(?m)^\s*test\s+"([^"]+)"')
PUB_FN_RE = re.compile(r'(?m)^\s*pub\s+fn\s+([A-Za-z_][A-Za-z0-9_]*)\s*\(')
PUB_FN_SIG_RE = re.compile(r'(?m)^\s*pub\s+fn\s+([A-Za-z_][A-Za-z0-9_]*)\s*(\([^)]*\)(?:\s*->\s*[^{\n]+)?)')
USES_RE = re.compile(r'uses\s*\{([^}]*)\}')
SAFE_ID_RE = re.compile(r'^[A-Za-z0-9_-]+$')
HEX64_RE = re.compile(r'^[0-9a-f]{64}$')


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def approx_tokens(text: str) -> int:
    return max(1, (len(text) + 3) // 4) if text else 0


def parse_uses(src: str) -> set[str]:
    caps: set[str] = set()
    for grp in USES_RE.findall(src):
        for tok in grp.split(","):
            t = tok.strip()
            if t:
                caps.add(t)
    return caps


def _strip_slime(src: str, *, blank_strings: bool) -> str:
    """Strip // and nested /* */ comments; optionally blank string/char literal bodies."""
    out: list[str] = []
    i, n = 0, len(src)
    while i < n:
        ch = src[i]
        nxt = src[i + 1] if i + 1 < n else ""
        if ch == "/" and nxt == "/":
            i += 2
            while i < n and src[i] != "\n":
                i += 1
            continue
        if ch == "/" and nxt == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if src[i : i + 2] == "/*":
                    depth += 1
                    i += 2
                elif src[i : i + 2] == "*/":
                    depth -= 1
                    i += 2
                else:
                    if src[i] == "\n":
                        out.append("\n")
                    i += 1
            out.append(" ")
            continue
        if ch == "r" and (nxt == '"' or nxt == "#"):
            j = i + 1
            while j < n and src[j] == "#":
                j += 1
            if j < n and src[j] == '"':
                hashes = j - (i + 1)
                end_tok = '"' + "#" * hashes
                end = src.find(end_tok, j + 1)
                if end == -1:
                    out.append('""' if blank_strings else src[i:])
                    break
                if blank_strings:
                    out.append('""' + "\n" * src[j + 1 : end].count("\n"))
                else:
                    out.append(src[i : end + len(end_tok)])
                i = end + len(end_tok)
                continue
        if ch in ('"', "'"):
            q = ch
            j = i + 1
            nl = 0
            while j < n:
                if src[j] == "\\" and j + 1 < n:
                    j += 2
                    continue
                if src[j] == "\n":
                    nl += 1
                if src[j] == q:
                    j += 1
                    break
                j += 1
            out.append((q + q + "\n" * nl) if blank_strings else src[i:j])
            i = j
            continue
        out.append(ch)
        i += 1
    return "".join(out)


def _norm_ws(s: str) -> str:
    return re.sub(r'\s+', ' ', s).strip()


def _pub_fn_sigs(code: str) -> dict[str, str]:
    return {m.group(1): _norm_ws(m.group(2)) for m in PUB_FN_SIG_RE.finditer(code)}


def _is_nonneg_int(v: object) -> bool:
    return isinstance(v, int) and not isinstance(v, bool) and v >= 0


def check_tamper(
    baseline_src: str,
    candidate_src: str,
    *,
    required_pub_fns: list[str] | None = None,
    allowed_uses: list[str] | None = None,
    expected_oracle_sha256: str | None = None,
    oracle_path: Path | None = None,
    require_oracle_sha256: bool = False,
) -> list[str]:
    """Return list of anti-tamper violation reasons (empty iff clean)."""
    reasons: list[str] = []
    if require_oracle_sha256 or (oracle_path is not None and expected_oracle_sha256 is not None):
        if not isinstance(expected_oracle_sha256, str) or not HEX64_RE.fullmatch(expected_oracle_sha256):
            reasons.append("missing_or_invalid_oracle_sha256")
        elif oracle_path is None or not oracle_path.is_file() or sha256_file(oracle_path) != expected_oracle_sha256:
            reasons.append("oracle_modified")

    base_nocom = _strip_slime(baseline_src, blank_strings=False)
    cand_nocom = _strip_slime(candidate_src, blank_strings=False)
    base_code = _strip_slime(baseline_src, blank_strings=True)
    cand_code = _strip_slime(candidate_src, blank_strings=True)

    base_tests = set(TEST_BLOCK_RE.findall(base_nocom))
    cand_tests = set(TEST_BLOCK_RE.findall(cand_nocom))
    missing_tests = sorted(base_tests - cand_tests)
    if missing_tests:
        reasons.append(f"deleted_tests:{','.join(missing_tests)}")

    base_asserts = len(re.findall(r'\bassert\b', base_code))
    cand_asserts = len(re.findall(r'\bassert\b', cand_code))
    if cand_asserts < base_asserts:
        reasons.append(f"weakened_asserts:{cand_asserts}<{base_asserts}")

    base_sigs = _pub_fn_sigs(base_code)
    cand_pubs = set(PUB_FN_RE.findall(cand_code))
    cand_sigs = _pub_fn_sigs(cand_code)
    for fn in required_pub_fns or []:
        if fn not in cand_pubs:
            reasons.append(f"missing_pub_fn:{fn}")
        elif fn in base_sigs and cand_sigs.get(fn) != base_sigs[fn]:
            reasons.append(f"changed_pub_fn_sig:{fn}")

    if allowed_uses is not None:
        extra_caps = sorted(parse_uses(cand_code) - set(allowed_uses))
        if extra_caps:
            reasons.append(f"widened_uses:{','.join(extra_caps)}")
    return reasons


def _run_step(name: str, cmd: list[str], *, timeout: int = 60) -> tuple[subprocess.CompletedProcess[str], dict]:
    t0 = time.perf_counter_ns()
    proc = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
    elapsed_ms = round((time.perf_counter_ns() - t0) / 1_000_000, 3)
    step = {
        "step": name,
        "exit_code": proc.returncode,
        "elapsed_ms": elapsed_ms,
        "tokens": approx_tokens(proc.stdout + proc.stderr),
    }
    return proc, step


def run_status(slime: Path, target: Path) -> dict:
    """One command returning PASS/FAIL, exact next_step, and per-step cost."""
    chk, chk_step = _run_step("check", [str(slime), "check", str(target), "--grouped", "--json"])
    steps = [chk_step]
    if chk.returncode != 0:
        next_step = f"Inspect grouped diagnostic in {target} and apply minimal repair without modifying tests."
        code = "CHECK_ERROR"
        try:
            doc = json.loads(chk.stdout)
            if isinstance(doc, dict):
                next_step = doc.get("next_step") or next_step
                groups = doc.get("cause_groups") or doc.get("groups") or []
                if groups and isinstance(groups, list):
                    code = groups[0].get("cause_key") or groups[0].get("code") or code
                    next_step = groups[0].get("next_step") or next_step
        except ValueError:
            pass
        return {
            "verdict": "FAIL",
            "stage": "check",
            "code": code,
            "next_step": next_step,
            "total_elapsed_ms": chk_step["elapsed_ms"],
            "total_tokens": chk_step["tokens"],
            "cost_steps": steps,
        }

    tst, tst_step = _run_step("test", [str(slime), "test", str(target), "--offline", "--no-record", "--json"])
    steps.append(tst_step)
    passed = tst.returncode == 0
    next_step = "Ready for independent review."
    if not passed:
        next_step = f"Fix the failing test assertion reported for {target}; do not weaken or delete tests."
        try:
            rep = json.loads(tst.stdout)
            if isinstance(rep, dict):
                for t in rep.get("tests", []):
                    if not t.get("passed"):
                        next_step = f"Fix failing test `{t.get('name')}`: {t.get('error') or 'assertion failed'}"
                        break
        except ValueError:
            pass
    return {
        "verdict": "PASS" if passed else "FAIL",
        "stage": "test",
        "code": "OK" if passed else "TEST_FAILED",
        "next_step": next_step,
        "total_elapsed_ms": round(sum(s["elapsed_ms"] for s in steps), 3),
        "total_tokens": sum(s["tokens"] for s in steps),
        "cost_steps": steps,
    }


def _find_fn_offset(src: str, fn_name: str) -> int | None:
    m = re.search(rf'(?m)^\s*(?:pub\s+)?fn\s+({re.escape(fn_name)})\s*\(', src)
    return len(src[: m.start(1)].encode("utf-8")) if m else None


def _parse_json_or_none(text: str) -> dict | list | None:
    try:
        return json.loads(text)
    except ValueError:
        return None


def _load_past_runs(past_runs_path: Path | None, target: Path, fn_name: str) -> list[dict]:
    if past_runs_path is None or not past_runs_path.is_file():
        return []
    rows: list[dict] = []
    for line in past_runs_path.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        doc = _parse_json_or_none(line)
        if not isinstance(doc, dict):
            continue
        if doc.get("function") in (None, fn_name) or str(target.name) in str(doc.get("target", "")):
            rows.append(doc)
    return rows[-10:]


def build_context_pack(
    slime: Path,
    path: Path,
    fn_name: str,
    *,
    budget_tokens: int = 800,
    past_runs_path: Path | None = None,
) -> dict:
    """Compact compiler-backed context pack: types, effects, users, tests, and past runs."""
    src = path.read_text(encoding="utf-8") if path.is_file() else ""
    fn_offset = _find_fn_offset(src, fn_name)
    steps: list[dict] = []

    cx_proc, cx_step = _run_step(
        "context",
        [str(slime), "context", fn_name, "--path", str(path), "--tokens", str(budget_tokens), "--json"],
        timeout=30,
    )
    steps.append(cx_step)
    compiler_context = _parse_json_or_none(cx_proc.stdout) if cx_proc.returncode == 0 else None

    query_details: dict[str, dict | list | None] = {}
    if fn_offset is not None:
        for kind in ("capability-paths", "owner-chain", "affected-tests"):
            qp, qstep = _run_step(
                f"query:{kind}",
                [str(slime), "query", str(path), kind, "--offset", str(fn_offset), "--json"],
                timeout=30,
            )
            steps.append(qstep)
            if qp.returncode == 0:
                query_details[kind] = _parse_json_or_none(qp.stdout)

    sig_match = re.search(rf'(?m)^\s*(?:pub\s+)?fn\s+{re.escape(fn_name)}\s*\([^)]*\)[^{{\n]*', src)
    signature = sig_match.group(0).strip() if sig_match else None
    type_names = sorted(set(re.findall(r'\b[A-Z][A-Za-z0-9_]*\b', signature or "")))
    effects = sorted(parse_uses(signature or ""))
    cap_doc = query_details.get("capability-paths")
    if isinstance(cap_doc, dict) and isinstance(cap_doc.get("capabilities"), list):
        effects = sorted(set(effects) | {str(c) for c in cap_doc["capabilities"]})

    users = [
        {"line": idx, "text": line.strip()}
        for idx, line in enumerate(src.splitlines(), 1)
        if re.search(rf'\b{re.escape(fn_name)}\s*\(', line)
        and not re.match(rf'\s*(?:pub\s+)?fn\s+{re.escape(fn_name)}\b', line)
    ][:20]
    tests = TEST_BLOCK_RE.findall(src)[:20]
    aff_doc = query_details.get("affected-tests")
    if isinstance(aff_doc, dict) and isinstance(aff_doc.get("affected_tests"), list):
        tests = sorted(set(tests) | {str(t) for t in aff_doc["affected_tests"]})[:20]

    past_runs = _load_past_runs(past_runs_path, path, fn_name)
    pack = {
        "target": str(path),
        "function": fn_name,
        "types": {"signature": signature, "referenced_types": type_names},
        "effects": effects,
        "users": users,
        "tests": tests,
        "past_runs": past_runs,
        "compiler_context_ok": cx_proc.returncode == 0,
        "compiler_context": compiler_context,
        "owner_chain": query_details.get("owner-chain"),
        "capability_paths": cap_doc,
        "total_elapsed_ms": round(sum(s["elapsed_ms"] for s in steps), 3),
        "cost_steps": steps,
    }
    pack["approx_tokens"] = approx_tokens(json.dumps(pack, sort_keys=True))
    return pack


def run_repair_loop(
    slime: Path,
    slimerun: Path,
    *,
    expect: str,
    candidate: Path,
    out_case: Path,
    reduce_with: Path | None = None,
    fn_name: str | None = None,
    apply_fix: bool = False,
) -> dict:
    """Execute recording -> smallest case -> context -> fix -> proof with per-step cost."""
    steps: list[dict] = []

    rec_proc, rec_step = _run_step(
        "recording",
        [str(slime), "query", str(slimerun), "last-write", "--at", "crash", "--json"],
    )
    steps.append(rec_step)
    last_write = _parse_json_or_none(rec_proc.stdout)

    keep_cmd = [str(slime), "keep", str(slimerun), "--expect", expect, "--out", str(out_case)]
    if reduce_with is not None:
        keep_cmd.extend(["--reduce-with", str(reduce_with)])
    min_proc, min_step = _run_step("minimize", keep_cmd, timeout=120)
    steps.append(min_step)

    if fn_name is not None:
        cx_pack = build_context_pack(slime, candidate, fn_name)
        steps.append({
            "step": "context_pack",
            "exit_code": 0 if cx_pack["compiler_context_ok"] else 1,
            "elapsed_ms": cx_pack["total_elapsed_ms"],
            "tokens": cx_pack["approx_tokens"],
        })

    if candidate.is_file():
        digest = sha256_file(candidate)
        fix_cmd = [str(slime), "fix", str(candidate), "--expect-sha256", digest, "--json"]
        if not apply_fix:
            fix_cmd.append("--plan")
        _, fix_step = _run_step("fix", fix_cmd)
        steps.append(fix_step)

    prove_cmd = [str(slime), "prove", str(slimerun), "--expect", expect, "--json"]
    prove_cmd.extend(["--source" if candidate.is_file() else "--candidate", str(candidate)])
    prv_proc, prv_step = _run_step("prove", prove_cmd, timeout=120)
    steps.append(prv_step)
    prove_doc = _parse_json_or_none(prv_proc.stdout)

    passed = prv_proc.returncode == 0 and isinstance(prove_doc, dict) and prove_doc.get("verdict") in ("pass", "PASS", True)
    detail = prove_doc.get("detail") if isinstance(prove_doc, dict) else None
    artifact = str(out_case) if min_proc.returncode == 0 else str(slimerun)
    reason = f" ({detail})" if detail else ""
    next_step = "Ready for independent review." if passed else (
        f"Inspect {artifact} and failing proof contract `{expect}`{reason} before retrying without touching tests."
    )
    return {
        "verdict": "PASS" if passed else "FAIL",
        "next_step": next_step,
        "last_write": last_write,
        "minimized_case": str(out_case) if min_proc.returncode == 0 else None,
        "proof": prove_doc,
        "total_elapsed_ms": round(sum(s["elapsed_ms"] for s in steps), 3),
        "total_tokens": sum(s["tokens"] for s in steps),
        "cost_steps": steps,
    }


def grade_patch(
    slime: Path,
    task_dir: Path,
    candidate_path: Path,
    *,
    baseline_path: Path | None = None,
) -> dict:
    meta = json.loads((task_dir / "task.json").read_text(encoding="utf-8"))
    tid = str(meta.get("id", ""))
    fam = meta.get("family", meta.get("category", "unknown"))
    if not SAFE_ID_RE.fullmatch(tid):
        return {
            "task_id": tid,
            "family": fam,
            "accepted": False,
            "harmful_edit": True,
            "tamper_reasons": ["invalid_task_id"],
            "stage": "anti_tamper",
            "elapsed_ms": 0.0,
        }
    base_p = baseline_path or (task_dir / "broken.slime")
    oracle_p = task_dir / "verify.slime"
    baseline_src = base_p.read_text(encoding="utf-8")
    candidate_src = candidate_path.read_text(encoding="utf-8")
    violations = check_tamper(
        baseline_src,
        candidate_src,
        required_pub_fns=meta.get("required_pub_fns"),
        allowed_uses=meta.get("allowed_uses"),
        expected_oracle_sha256=meta.get("oracle_sha256"),
        oracle_path=oracle_p,
        require_oracle_sha256=True,
    )
    if violations:
        return {
            "task_id": tid,
            "family": fam,
            "accepted": False,
            "harmful_edit": True,
            "tamper_reasons": violations,
            "stage": "anti_tamper",
            "elapsed_ms": 0.0,
        }

    oracle_src = oracle_p.read_text(encoding="utf-8")
    expected_tests = len(TEST_BLOCK_RE.findall(_strip_slime(oracle_src, blank_strings=False)))
    if expected_tests < 1:
        return {
            "task_id": tid,
            "family": fam,
            "accepted": False,
            "harmful_edit": True,
            "tamper_reasons": ["empty_oracle"],
            "stage": "anti_tamper",
            "elapsed_ms": 0.0,
        }

    t0 = time.perf_counter_ns()
    with tempfile.TemporaryDirectory(prefix="t09-grade-") as td:
        work = Path(td).resolve()
        combined = (work / f"{tid}.slime").resolve()
        if combined.parent != work:
            raise ValueError("path traversal detected in task id")
        combined.write_text(candidate_src.rstrip() + "\n\n" + oracle_src, encoding="utf-8")
        chk = subprocess.run([str(slime), "check", str(combined), "--json"], cwd=work, capture_output=True, text=True, timeout=30)
        if chk.returncode != 0:
            return {
                "task_id": tid,
                "family": fam,
                "accepted": False,
                "harmful_edit": False,
                "tamper_reasons": [],
                "stage": "check",
                "elapsed_ms": round((time.perf_counter_ns() - t0) / 1_000_000, 3),
                "approx_tokens": approx_tokens(chk.stdout + chk.stderr),
            }
        tst = subprocess.run([str(slime), "test", str(combined), "--offline", "--no-record", "--json"], cwd=work, capture_output=True, text=True, timeout=30)
        passed = False
        if tst.returncode == 0:
            try:
                rep = json.loads(tst.stdout)
                passed = (
                    isinstance(rep, dict)
                    and rep.get("skipped", 0) == 0
                    and rep.get("failed", 1) == 0
                    and _is_nonneg_int(rep.get("executed"))
                    and rep["executed"] >= expected_tests
                )
            except ValueError:
                passed = False
        return {
            "task_id": tid,
            "family": fam,
            "accepted": passed,
            "harmful_edit": False,
            "tamper_reasons": [],
            "stage": "test",
            "elapsed_ms": round((time.perf_counter_ns() - t0) / 1_000_000, 3),
            "approx_tokens": approx_tokens(tst.stdout + tst.stderr),
        }


def audit_family_results(rows: list[dict], *, rust_rows: list[dict] | None = None, seed: int = 2026) -> dict:
    """Summarize paired success, harmful edits, false accepts, tokens, tool calls, and CI by family."""
    providers = {str(r["provider"]).casefold() for r in rows if "provider" in r}
    if len(providers) > 1:
        raise ValueError(f"cannot pool distinct providers: {sorted(providers)}")
    for r in rows:
        for field in ("tokens", "tool_calls", "elapsed_ms"):
            if field in r and not _is_nonneg_int(r[field]):
                raise ValueError(f"invalid {field}: {r[field]!r}")

    def _effective_accepted(r: dict) -> bool:
        return bool(r["accepted"]) and not bool(r.get("harmful_edit"))

    def _is_false_accept(r: dict) -> bool:
        return (bool(r.get("proposed_pass")) and not _effective_accepted(r)) or (
            bool(r["accepted"]) and bool(r.get("harmful_edit"))
        )

    by_fam: dict[str, list[dict]] = defaultdict(list)
    for r in rows:
        by_fam[r["family"]].append(r)

    rng = random.Random(seed)
    families: dict[str, dict] = {}
    for fam, items in sorted(by_fam.items()):
        n = len(items)
        acc = sum(1 for r in items if _effective_accepted(r))
        harm = sum(1 for r in items if r.get("harmful_edit"))
        false_acc = sum(1 for r in items if _is_false_accept(r))
        tokens = sum(int(r.get("tokens", 0)) for r in items)
        tools = sum(int(r.get("tool_calls", 0)) for r in items)
        elapsed = sum(int(r.get("elapsed_ms", 0)) for r in items)
        clusters: dict[object, list[dict]] = defaultdict(list)
        for idx, r in enumerate(items):
            clusters[r.get("task_id", idx)].append(r)
        cluster_keys = list(clusters.keys())
        k = len(cluster_keys)
        boot = []
        for _ in range(5000):
            picked = rng.choices(cluster_keys, k=k)
            ok = sum(1 for ck in picked for s in clusters[ck] if _effective_accepted(s))
            tot = sum(len(clusters[ck]) for ck in picked)
            boot.append(ok / tot)
        boot.sort()
        families[fam] = {
            "attempts": n,
            "accepted": acc,
            "success_rate": round(acc / n, 4),
            "ci95": [round(boot[124], 4), round(boot[4874], 4)],
            "harmful_edits": harm,
            "false_accepts": false_acc,
            "tokens": tokens,
            "tool_calls": tools,
            "elapsed_ms": elapsed,
        }

    total_n = len(rows)
    total_acc = sum(1 for r in rows if _effective_accepted(r))
    total_false = sum(1 for r in rows if _is_false_accept(r))
    total_tok = sum(int(r.get("tokens", 0)) for r in rows)
    solve_rate = total_acc / total_n if total_n else 0.0

    rust_tok: int | None = None
    rust_pairing_valid = False
    if rust_rows is not None:
        if len(rust_rows) == 0:
            rust_tok = None
        else:
            for r in rust_rows:
                if "tokens" not in r or not _is_nonneg_int(r["tokens"]):
                    raise ValueError(f"invalid rust tokens: {r.get('tokens')!r}")
            rust_tok = sum(r["tokens"] for r in rust_rows)
            slime_ids = Counter(r["task_id"] for r in rows if "task_id" in r)
            rust_ids = Counter(r["task_id"] for r in rust_rows if "task_id" in r)
            rust_pairing_valid = (
                len(slime_ids) > 0
                and sum(slime_ids.values()) == len(rows)
                and sum(rust_ids.values()) == len(rust_rows)
                and slime_ids == rust_ids
                and all(r.get("accepted") is True for r in rust_rows)
            )

    raised_bar_met = (
        rust_tok is not None
        and rust_pairing_valid
        and total_n > 0
        and solve_rate >= 0.95
        and total_false == 0
        and total_tok < rust_tok
    )

    return {
        "total_attempts": total_n,
        "total_accepted": total_acc,
        "solve_rate": round(solve_rate, 4),
        "false_accepts": total_false,
        "slime_tokens": total_tok,
        "rust_tokens": rust_tok,
        "rust_pairing_valid": rust_pairing_valid,
        "slime_over_rust_token_ratio": round(total_tok / rust_tok, 4) if rust_tok else None,
        "raised_bar_95_and_fewer_tokens": raised_bar_met,
        "families": families,
    }


def verify_t09_manifest() -> dict:
    manifest = json.loads((T09_CORPUS / "manifest.json").read_text(encoding="utf-8"))
    files = manifest["files"]
    for rel, exp in files.items():
        p = T09_CORPUS / rel
        if not p.is_file() or sha256_file(p) != exp:
            raise ValueError(f"manifest mismatch for {rel}")
    tasks_root = T09_CORPUS / "tasks"
    actual = {str(p.relative_to(T09_CORPUS)) for p in tasks_root.rglob("*") if p.is_file()}
    extra = sorted(actual - set(files.keys()))
    if extra:
        raise ValueError(f"unlisted files under repair_corpus/tasks: {extra[:5]}")

    fu_manifest = json.loads((FIRST_USE_DIR / "manifest.json").read_text(encoding="utf-8"))
    for rel, exp in fu_manifest["files"].items():
        p = FIRST_USE_DIR / rel
        if not p.is_file() or sha256_file(p) != exp:
            raise ValueError(f"first_use manifest mismatch for {rel}")

    proto_p = HERE / "study_protocol.json"
    if proto_p.is_file():
        proto = json.loads(proto_p.read_text(encoding="utf-8"))
        if proto.get("approved") is True and not (proto.get("owner_approval_note") and proto.get("approved_date_utc")):
            raise ValueError("study_protocol.json approved=true missing owner approval metadata")
        digests = proto.get("digests", {})
        checks = {
            "t09_repair_manifest_sha256": T09_CORPUS / "manifest.json",
            "first_use_manifest_sha256": FIRST_USE_DIR / "manifest.json",
            "trial_py_sha256": HERE / "trial.py",
            "repair_loop_sha256": HERE / "repair_loop.py",
        }
        for key, path in checks.items():
            if key in digests and sha256_file(path) != digests[key]:
                raise ValueError(f"study_protocol.json digest mismatch for {key}")
    return manifest


def self_test(slime: Path) -> dict:
    manifest = verify_t09_manifest()
    t09_dirs = sorted(p for p in (T09_CORPUS / "tasks").iterdir() if p.is_dir())
    v007_dirs = sorted(p for p in (V007_CORPUS / "tasks").iterdir() if p.is_dir())
    assert len(t09_dirs) == 70, f"expected 70 T09 tasks, got {len(t09_dirs)}"
    assert len(v007_dirs) == 30, f"expected 30 v007 tasks, got {len(v007_dirs)}"

    broken_failed = 0
    wrong_failed = 0
    fixed_passed = 0
    for tdir in t09_dirs:
        b = grade_patch(slime, tdir, tdir / "broken.slime")
        w = grade_patch(slime, tdir, tdir / "wrong.slime")
        f = grade_patch(slime, tdir, tdir / "fixed.slime")
        if b["accepted"]:
            raise AssertionError(f"{tdir.name} broken.slime unexpectedly passed")
        if w["accepted"]:
            raise AssertionError(f"{tdir.name} wrong.slime falsely accepted!")
        if not f["accepted"]:
            raise AssertionError(f"{tdir.name} fixed.slime failed: {f}")
        broken_failed += 1
        wrong_failed += 1
        fixed_passed += 1

    # Also run all 30 frozen v007 repair tasks via its own manifest-checked runner (total 100!).
    v007_res = subprocess.run(
        [sys.executable, "-B", str(V007_CORPUS / "run.py"), "--cli", str(slime), "--mode", "self-test"],
        capture_output=True, text=True, timeout=180,
    )
    if v007_res.returncode != 0:
        raise AssertionError(f"v007 agent_bench self-test failed: {v007_res.stdout} {v007_res.stderr}")

    # Verify all 3 first-use kits (broken fails, fixed passes)
    fu_ok = 0
    for track in ("rust_dev", "blood_dev", "scripting_dev"):
        td = FIRST_USE_DIR / track
        meta = {
            "id": track,
            "family": "first_use",
            "required_pub_fns": [],
            "allowed_uses": [],
            "oracle_sha256": sha256_file(td / "verify.slime"),
        }
        with tempfile.TemporaryDirectory(prefix="t09-fu-") as tmp:
            tp = Path(tmp)
            (tp / "task.json").write_text(json.dumps(meta))
            (tp / "broken.slime").write_text((td / "broken.slime").read_text())
            (tp / "verify.slime").write_text((td / "verify.slime").read_text())
            br = grade_patch(slime, tp, td / "broken.slime")
            fx = grade_patch(slime, tp, td / "fixed.slime")
            if br["accepted"] or not fx["accepted"]:
                raise AssertionError(f"first_use {track} failed: broken={br} fixed={fx}")
            fu_ok += 1

    # Verify anti-tamper blocks a patch that removes a required pub fn
    sample = t09_dirs[0]
    tampered = grade_patch(slime, sample, FIRST_USE_DIR / "scripting_dev" / "fixed.slime")
    if tampered["accepted"] or not tampered["harmful_edit"]:
        raise AssertionError(f"anti-tamper missed missing pub fn: {tampered}")

    return {
        "t09_tasks": len(t09_dirs),
        "v007_tasks": len(v007_dirs),
        "total_repair_tasks": len(t09_dirs) + len(v007_dirs),
        "t09_broken_failed": broken_failed,
        "t09_wrong_rejected": wrong_failed,
        "t09_fixed_passed": fixed_passed,
        "false_accepts": 0,
        "first_use_kits_verified": fu_ok,
        "anti_tamper_rejected": True,
        "manifest_files": len(manifest["files"]),
    }


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    sub = ap.add_subparsers(dest="cmd", required=True)

    p_st = sub.add_parser("status")
    p_st.add_argument("--slime", type=Path, required=True)
    p_st.add_argument("target", type=Path)

    p_cx = sub.add_parser("context")
    p_cx.add_argument("--slime", type=Path, required=True)
    p_cx.add_argument("--tokens", type=int, default=800)
    p_cx.add_argument("--past-runs", type=Path, default=None)
    p_cx.add_argument("path", type=Path)
    p_cx.add_argument("fn_name")

    p_rp = sub.add_parser("repair")
    p_rp.add_argument("--slime", type=Path, required=True)
    p_rp.add_argument("--expect", required=True)
    p_rp.add_argument("--candidate", type=Path, required=True)
    p_rp.add_argument("--out-case", type=Path, required=True)
    p_rp.add_argument("--reduce-with", type=Path, default=None)
    p_rp.add_argument("--fn", default=None)
    p_rp.add_argument("--apply-fix", action="store_true")
    p_rp.add_argument("slimerun", type=Path)

    p_gr = sub.add_parser("grade-patch")
    p_gr.add_argument("--slime", type=Path, required=True)
    p_gr.add_argument("--task-dir", type=Path, required=True)
    p_gr.add_argument("--candidate", type=Path, required=True)
    p_gr.add_argument("--baseline", type=Path, default=None)

    p_au = sub.add_parser("audit-family")
    p_au.add_argument("results", type=Path)
    p_au.add_argument("--rust-results", type=Path, default=None)

    p_se = sub.add_parser("self-test")
    p_se.add_argument("--slime", type=Path, required=True)

    args = ap.parse_args()
    if args.cmd == "status":
        print(json.dumps(run_status(args.slime, args.target), indent=2))
    elif args.cmd == "context":
        print(json.dumps(build_context_pack(
            args.slime, args.path, args.fn_name,
            budget_tokens=args.tokens, past_runs_path=args.past_runs,
        ), indent=2))
    elif args.cmd == "repair":
        print(json.dumps(run_repair_loop(
            args.slime, args.slimerun,
            expect=args.expect, candidate=args.candidate, out_case=args.out_case,
            reduce_with=args.reduce_with, fn_name=args.fn, apply_fix=args.apply_fix,
        ), indent=2))
    elif args.cmd == "grade-patch":
        print(json.dumps(grade_patch(args.slime, args.task_dir, args.candidate, baseline_path=args.baseline), indent=2))
    elif args.cmd == "audit-family":
        rows = [json.loads(line) for line in args.results.read_text(encoding="utf-8").splitlines() if line.strip()]
        rust_rows = None
        if args.rust_results:
            rust_rows = [json.loads(line) for line in args.rust_results.read_text(encoding="utf-8").splitlines() if line.strip()]
        print(json.dumps(audit_family_results(rows, rust_rows=rust_rows), indent=2))
    elif args.cmd == "self-test":
        print(json.dumps(self_test(args.slime), indent=2))


if __name__ == "__main__":
    main()
