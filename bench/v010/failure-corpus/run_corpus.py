#!/usr/bin/env python3
"""Validate and run the frozen Slime v0.1.0 failure corpus.

The public corpus is data only: manifest.json plus the files under cases/ and
inventory/.  The private holdout lives under holdout/ behind its own manifest and
seal.  It is never merged into public counts; pass --holdout to inspect it.

Subcommands:
  self-test  verify hashes, schema, counterparts, holdout separation, inventory
  run        compare a Slime binary with the frozen expected results
  record     record one baseline's observed results (check-only for invalid cases)
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent
REPO = ROOT.parents[2]
BACKENDS = ("vm", "jit", "native")


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def sha256_tree(path: Path) -> str:
    """Deterministic hash for a file or package directory."""
    h = hashlib.sha256()
    if path.is_file():
        h.update(path.name.encode("utf-8"))
        h.update(path.read_bytes())
    else:
        for child in sorted(p for p in path.rglob("*") if p.is_file()):
            h.update(str(child.relative_to(path)).encode("utf-8"))
            h.update(child.read_bytes())
    return h.hexdigest()


def sha256_path(path: Path) -> str:
    return sha256_tree(path) if path.is_dir() else sha256_file(path)


def load_json(path: Path) -> object:
    return json.loads(path.read_text(encoding="utf-8"))


def rel(path: Path) -> str:
    return path.resolve().relative_to(REPO.resolve()).as_posix()


def run_cmd(cmd: list[str], *, cwd: Path, timeout: int, env: dict[str, str] | None = None) -> dict:
    base_env = os.environ.copy()
    if env:
        base_env.update(env)
    t0 = time.monotonic()
    try:
        proc = subprocess.run(
            cmd, cwd=cwd, env=base_env, capture_output=True, text=True, timeout=timeout, check=False
        )
        return {
            "exit": proc.returncode,
            "stdout": proc.stdout,
            "stderr": proc.stderr,
            "timed_out": False,
            "elapsed_ms": round((time.monotonic() - t0) * 1000.0, 1),
        }
    except subprocess.TimeoutExpired as exc:
        out = exc.stdout if isinstance(exc.stdout, str) else ""
        err = exc.stderr if isinstance(exc.stderr, str) else ""
        return {
            "exit": None,
            "stdout": out,
            "stderr": err,
            "timed_out": True,
            "elapsed_ms": round((time.monotonic() - t0) * 1000.0, 1),
        }


def normalize_file(name: str | None, temp_root: Path) -> str | None:
    if not name:
        return name
    p = Path(name)
    try:
        return p.resolve().relative_to(temp_root.resolve()).as_posix()
    except ValueError:
        parts = p.parts
        if "std" in parts:
            return Path(*parts[parts.index("std"):]).as_posix()
        return p.name


def normalize_diag(diag: dict, temp_root: Path) -> dict:
    span = diag.get("primary_span") or {}
    out = {
        "severity": diag.get("severity"),
        "code": diag.get("code"),
        "message": diag.get("message"),
        "file": normalize_file(span.get("file"), temp_root),
        "start_line": span.get("start_line"),
        "start_col": span.get("start_col"),
        "end_line": span.get("end_line"),
        "end_col": span.get("end_col"),
        "start_byte": span.get("start_byte"),
        "end_byte": span.get("end_byte"),
    }
    labels = diag.get("labels") or []
    if labels:
        out["labels"] = [
            {
                "style": lab.get("style"),
                "message": lab.get("message"),
                "file": normalize_file((lab.get("span") or {}).get("file"), temp_root),
                "start_line": (lab.get("span") or {}).get("start_line"),
                "start_col": (lab.get("span") or {}).get("start_col"),
            }
            for lab in labels
        ]
    return out


def parse_diagnostics(proc: dict, temp_root: Path) -> list[dict]:
    text = (proc.get("stdout") or "").strip()
    if not text:
        return []
    try:
        parsed = json.loads(text)
    except json.JSONDecodeError:
        return []
    if isinstance(parsed, dict):
        # PackageCheck::render with --json emits an object with diagnostics.
        if "diagnostics" in parsed and isinstance(parsed["diagnostics"], list):
            parsed = parsed["diagnostics"]
        else:
            return []
    if not isinstance(parsed, list):
        return []
    return [normalize_diag(d, temp_root) for d in parsed if isinstance(d, dict)]


def copy_case(root: Path, case: dict, dest_root: Path) -> tuple[Path, Path]:
    """Copy a case into an isolated directory and return (temp root, target)."""
    rel_path = Path(case["path"])
    source = root / rel_path
    # The case path is under cases/; mirror its small local layout in dest_root.
    if case["kind"] == "package_check":
        pkg = rel_path
        target = dest_root / pkg.name
        shutil.copytree(root / pkg, target)
        return dest_root, target
    dest = dest_root / rel_path.name
    shutil.copy2(source, dest)
    return dest_root, dest


def tree_entries(root: Path) -> list[str]:
    return sorted(p.relative_to(root).as_posix() for p in root.rglob("*"))


def scrub(text: str, *prefixes: Path | str) -> str:
    for prefix in prefixes:
        p = str(prefix)
        if p and p != "/":
            text = text.replace(p, "<work>")
    return text


def check_case(slime: Path, case: dict, temp_root: Path, target: Path, timeout: int) -> dict:
    proc = run_cmd([str(slime), "check", target.name, "--json"], cwd=target.parent, timeout=timeout)
    diags = parse_diagnostics(proc, temp_root)
    diags.sort(key=lambda d: (str(d.get("file")), d.get("start_byte") or -1, str(d.get("code")), str(d.get("message"))))
    return {
        "exit": proc["exit"],
        "timed_out": proc["timed_out"],
        "diagnostics": diags,
        "stderr": scrub(proc["stderr"], temp_root, REPO) if not diags else "",
    }


def output_matches(case: dict, backend: str, observed: dict, expected_backend: dict) -> tuple[bool, str]:
    if observed["timed_out"]:
        return False, "timed out"
    if "allowed" in expected_backend:
        for alt in expected_backend["allowed"]:
            ok, why = output_matches(case, backend, observed, alt)
            if ok:
                return True, ""
        return False, "no allowed outcome matched"
    if "error_code" in expected_backend:
        if observed["exit"] != expected_backend.get("exit", 1):
            return False, f"exit {observed['exit']} != {expected_backend.get('exit', 1)}"
        if observed["stdout"] != expected_backend.get("stdout", ""):
            return False, "stdout differs"
        combined = observed["stderr"]
        if expected_backend["error_code"] not in combined:
            return False, f"missing {expected_backend['error_code']}"
        for term in expected_backend.get("message_contains", []):
            if term not in combined:
                return False, f"missing message term {term!r}"
        return True, ""
    if observed["exit"] != expected_backend.get("exit", 0):
        return False, f"exit {observed['exit']} != {expected_backend.get('exit', 0)}"
    contract = expected_backend.get("stdout_contract")
    if contract == "decimal_shortest":
        ok, why = decimal_contract(observed["stdout"], expected_backend)
        if not ok:
            return False, why
    elif observed["stdout"] != expected_backend.get("stdout", ""):
        return False, f"stdout {observed['stdout']!r} != expected"
    return True, ""


def decimal_contract(stdout: str, expected: dict) -> tuple[bool, str]:
    lines = stdout.splitlines()
    if len(lines) != 4:
        return False, f"expected 4 lines, got {len(lines)}"
    for idx, bits_hex in expected.get("f64_bits", []):
        try:
            value = float(lines[idx])
        except ValueError:
            return False, f"line {idx+1} is not a decimal float"
        bits = struct.unpack(">Q", struct.pack(">d", value))[0]
        if bits != int(bits_hex, 16):
            return False, f"line {idx+1} bits {bits:016x} != {bits_hex}"
    for idx, text in expected.get("exact_lines", []):
        if lines[idx] != text:
            return False, f"line {idx+1} {lines[idx]!r} != {text!r}"
    return True, ""


def run_backends(slime: Path, case: dict, temp_root: Path, target: Path, timeout: int) -> dict:
    exp = case["expected"].get("run") or {}
    results: dict[str, dict] = {}
    for backend in exp.get("backends", []):
        proc = run_cmd([str(slime), "run", target.name, "--backend", backend, "--no-record"], cwd=target.parent, timeout=timeout)
        results[backend] = {
            "exit": proc["exit"],
            "timed_out": proc["timed_out"],
            "stdout": proc["stdout"],
            "stderr": scrub(proc["stderr"], temp_root, REPO),
            "elapsed_ms": proc["elapsed_ms"],
        }
    return results


def run_clipboard(case: dict, timeout: int, source_root: Path) -> dict:
    rt = source_root / "runtime/slime-rt-desktop"
    with tempfile.TemporaryDirectory(prefix="slime_clip_fixture_") as td, tempfile.TemporaryDirectory(prefix="slime_clip_bin_") as bd:
        work = Path(td)
        src = ROOT / case["path"]
        shutil.copy2(src, work / src.name)
        before = tree_entries(work)
        exe = Path(bd) / "paste"
        cc = shutil.which("clang") or shutil.which("cc") or "cc"
        files = [str(rt / f) for f in ("slime_desktop_v1.c", "slime_cap_desktop.c", "slime_a11y_v1.c")]
        compile_cmd = [cc, "-std=c11", "-pthread", str(work / src.name), *files, "-lm", "-o", str(exe)]
        comp = run_cmd(compile_cmd, cwd=work, timeout=timeout)
        comp["stderr"] = scrub(comp["stderr"], work, Path(bd), source_root, REPO)
        if comp["exit"] != 0:
            return {"compile": comp, "run": None, "cwd_unchanged": tree_entries(work) == before, "entries": tree_entries(work)}
        clean_env = {k: v for k, v in os.environ.items() if not k.startswith("SLIME_")}
        clean_env["SLIME_DESKTOP_HEADLESS"] = "1"
        run = run_cmd([str(exe)], cwd=work, timeout=timeout, env=clean_env)
        run["stderr"] = scrub(run["stderr"], work, Path(bd), source_root, REPO)
        after = tree_entries(work)
        return {"compile": comp, "run": run, "cwd_unchanged": after == before, "entries": after}


def observe(slime: Path, case: dict, timeout: int, source_root: Path, root: Path) -> dict:
    if case["kind"] == "native_clipboard":
        return run_clipboard(case, timeout, source_root)
    with tempfile.TemporaryDirectory(prefix="slime_corpus_") as td:
        temp_root = Path(td)
        before = tree_entries(temp_root)
        work_root, target = copy_case(root, case, temp_root)
        copied = tree_entries(temp_root)
        check = check_case(slime, case, work_root, target, timeout)
        result = {"check": check}
        if case["expect"] in ("reject", "accept_check", "accept_run", "native_clipboard"):
            if case["kind"] == "check_only":
                # Invalid programs are only ever type-checked.
                assert case["expect"] == "reject"
                result["run"] = None
            elif case["expect"] in ("accept_run",):
                exp = case["expected"].get("run")
                result["run"] = run_backends(slime, case, work_root, target, timeout) if exp else None
            else:
                result["run"] = None
        after = tree_entries(temp_root)
        result["final_state"] = {
            "cwd_unchanged": after == copied and before == [],
            "entries": after,
        }
        return result


def expected_matches(case: dict, observed: dict) -> tuple[bool, list[str]]:
    diffs: list[str] = []
    if case["kind"] == "native_clipboard":
        exp = case["expected"]
        comp = observed.get("compile") or {}
        if comp.get("exit") != 0:
            diffs.append(f"compile failed: {comp.get('stderr', '')[:200]}")
            return False, diffs
        run = observed.get("run") or {}
        if run.get("timed_out"):
            diffs.append("clipboard timed out")
        if run.get("stdout") != exp["run"]["stdout"]:
            diffs.append(f"stdout {run.get('stdout')!r} != expected")
        if run.get("exit") != exp["run"]["exit"]:
            diffs.append(f"exit {run.get('exit')} != {exp['run']['exit']}")
        if not observed.get("cwd_unchanged"):
            diffs.append("working directory changed")
        return not diffs, diffs
    exp_check = case["expected"]["check"]
    obs_check = observed["check"]
    if obs_check["timed_out"]:
        diffs.append("check timed out")
    if obs_check["exit"] != exp_check["exit"]:
        diffs.append(f"check exit {obs_check['exit']} != {exp_check['exit']}")
    want = exp_check.get("diagnostics", [])
    got = list(obs_check.get("diagnostics", []))
    allowed_extra = set(exp_check.get("allowed_extra_codes", []))
    remaining: list[tuple[int, dict]] = list(enumerate(got))
    fieldset = ("severity", "code", "file", "start_line", "start_col", "end_line", "end_col", "start_byte", "end_byte")

    def matches(w: dict, g: dict) -> bool:
        if any(g.get(field) != w.get(field) for field in fieldset):
            return False
        if "message" in w and g.get("message") != w["message"]:
            return False
        return all(term in (g.get("message") or "") for term in w.get("message_contains", []))

    for i, w in enumerate(want):
        hit = next((pos for pos, (_, g) in enumerate(remaining) if matches(w, g)), None)
        if hit is None:
            diffs.append(f"missing expected diagnostic[{i}] {w.get('code')} at {w.get('file')}:{w.get('start_line')}:{w.get('start_col')}")
        else:
            remaining.pop(hit)
    for _, g in remaining:
        if g.get("code") not in allowed_extra:
            diffs.append(
                f"unexpected diagnostic {g.get('code')} at {g.get('file')}:{g.get('start_line')}:{g.get('start_col')}"
            )
    fs = case["expected"].get("final_state", {})
    if fs.get("cwd_unchanged") and not observed.get("final_state", {}).get("cwd_unchanged"):
        diffs.append("working directory changed")
    exp_run = case["expected"].get("run")
    if exp_run:
        obs_run = observed.get("run") or {}
        backends = exp_run.get("backends", [])
        stdout_by_backend = {}
        default_backend = {
            k: v
            for k, v in exp_run.items()
            if k not in ("backends", "per_backend", "require_identical", "canonical_stdout")
        }
        for backend in backends:
            eb = exp_run.get("per_backend", {}).get(backend) or default_backend
            observed_backend = obs_run.get(backend)
            if not observed_backend:
                diffs.append(f"run {backend} missing")
                continue
            ok, why = output_matches(case, backend, observed_backend, eb)
            if not ok:
                diffs.append(f"run {backend}: {why}")
            stdout_by_backend[backend] = observed_backend.get("stdout")
        if exp_run.get("require_identical") and len(set(stdout_by_backend.values())) > 1:
            diffs.append("backend outputs differ")
    return not diffs, diffs


def collect_public_cases(include_holdout: bool) -> list[tuple[dict, Path]]:
    manifest = load_json(ROOT / "manifest.json")
    cases = [(c, ROOT) for c in manifest["cases"]]
    if include_holdout:
        holdout = load_json(ROOT / "holdout/manifest.json")
        cases += [(c, ROOT / "holdout") for c in holdout["cases"]]
    return cases


def cmd_self_test(_args: argparse.Namespace) -> int:
    errors: list[str] = []

    def fail(msg: str) -> None:
        errors.append(msg)

    manifest_path = ROOT / "manifest.json"
    manifest = load_json(manifest_path)
    cases = manifest["cases"]
    ids = [c["id"] for c in cases]
    if len(ids) != len(set(ids)):
        fail("duplicate case ids")
    by_id = {c["id"]: c for c in cases}
    baselines = manifest.get("baselines", {})
    for bid, b in baselines.items():
        if not isinstance(b.get("commit"), str) or len(b["commit"]) not in (40, 64):
            fail(f"baseline {bid} missing full commit")
    for case in cases:
        base = ROOT
        p = base / case["path"]
        if not p.exists():
            fail(f"{case['id']}: missing file {case['path']}")
            continue
        if sha256_path(p) != case["sha256"]:
            fail(f"{case['id']}: sha256 mismatch")
        src = case.get("source", {})
        if src.get("path"):
            sp = REPO / src["path"]
            if not sp.exists():
                fail(f"{case['id']}: missing source {src['path']}")
            elif sha256_path(sp) != case["sha256"]:
                fail(f"{case['id']}: imported bytes differ from source")
        exp = case["expected"]
        for key in ("check", "run", "final_state"):
            if key not in exp:
                fail(f"{case['id']}: missing expected.{key}")
        check = exp.get("check", {})
        if case["expect"] == "reject":
            if case["kind"] != "check_only":
                fail(f"{case['id']}: rejected case must be check_only")
            if exp.get("run") is not None:
                fail(f"{case['id']}: rejected case must never declare run")
            if exp.get("final_state", {}).get("executed") is not False:
                fail(f"{case['id']}: rejected case must pin executed=false")
            if check.get("exit") != 1 or not check.get("diagnostics"):
                fail(f"{case['id']}: rejected case needs exit 1 and diagnostic")
            if not case.get("counterparts"):
                fail(f"{case['id']}: rejected pattern needs a valid counterpart")
            for cid in case.get("counterparts", []):
                if cid not in by_id:
                    fail(f"{case['id']}: unknown counterpart {cid}")
                elif by_id[cid]["expect"] not in ("accept_check", "accept_run"):
                    fail(f"{case['id']}: counterpart {cid} does not expect acceptance")
        elif case["expect"] == "accept_check":
            if check.get("exit") != 0 or check.get("diagnostics") != []:
                fail(f"{case['id']}: accepted check must expect exit 0 and no diagnostics")
            if exp.get("run") is not None:
                fail(f"{case['id']}: accept_check must not declare run")
        elif case["expect"] == "accept_run":
            run = exp.get("run") or {}
            if case["kind"] == "native_clipboard":
                if not run.get("stdout") or "exit" not in run:
                    fail(f"{case['id']}: native clipboard needs expected stdout and exit")
            else:
                if check.get("exit") != 0 or check.get("diagnostics") != []:
                    fail(f"{case['id']}: accepted run must check cleanly")
                if not run.get("backends"):
                    fail(f"{case['id']}: accept_run needs backends")
            if case["sha256"] in {by_id[i]["sha256"] for i in case.get("counterparts", []) if i in by_id}:
                fail(f"{case['id']}: counterpart duplicates rejected bytes")
        else:
            fail(f"{case['id']}: unknown expect {case['expect']}")
        for diag in check.get("diagnostics", []):
            for field in ("severity", "code", "file", "start_line", "start_col", "end_line", "end_col", "start_byte", "end_byte"):
                if field not in diag:
                    fail(f"{case['id']}: diagnostic missing {field}")
        obs_base = case.get("baselines", {})
        if not obs_base:
            fail(f"{case['id']}: no baseline observations")
        for bid, rec in obs_base.items():
            if bid not in baselines:
                fail(f"{case['id']}: baseline {bid} not in registry")
            if rec.get("verdict") not in ("pass", "fail", "documented_limitation"):
                fail(f"{case['id']}: baseline {bid} has bad verdict")
    # Holdout separation and seal.
    holdout_dir = ROOT / "holdout"
    hman = load_json(holdout_dir / "manifest.json")
    hcases = hman["cases"]
    hids = [c["id"] for c in hcases]
    if len(hids) != len(set(hids)):
        fail("duplicate holdout ids")
    if set(hids) & set(ids):
        fail("holdout id overlaps public id")
    public_hashes = {c["sha256"] for c in cases}
    for c in hcases:
        hp = holdout_dir / c["path"]
        if not hp.exists():
            fail(f"holdout {c['id']}: missing file")
        elif sha256_path(hp) != c["sha256"]:
            fail(f"holdout {c['id']}: sha256 mismatch")
        if c["sha256"] in public_hashes:
            fail(f"holdout {c['id']}: duplicates a public fixture")
        if c["expect"] == "reject":
            if c["kind"] != "check_only" or c["expected"].get("run") is not None:
                fail(f"holdout {c['id']}: rejected case must be check_only without run")
            if not c.get("counterparts"):
                fail(f"holdout {c['id']}: rejected pattern needs valid counterpart")
            for cid in c["counterparts"]:
                if cid not in set(hids):
                    fail(f"holdout {c['id']}: unknown counterpart {cid}")
        elif c["expect"] not in ("accept_check", "accept_run"):
            fail(f"holdout {c['id']}: bad expect")
    if not hman.get("custodian"):
        fail("holdout missing custodian")
    seal = holdout_dir / "SHA256SUMS"
    if not seal.exists():
        fail("holdout seal missing")
    else:
        for line in seal.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            digest, name = line.split(None, 1)
            target = holdout_dir / name.strip()
            if not target.exists():
                fail(f"holdout seal refers to missing {name}")
            elif sha256_file(target) != digest:
                fail(f"holdout seal mismatch for {name}")
    # Frozen file checksums (public data; excludes READMEs).
    sums = ROOT / "SHA256SUMS"
    if sums.exists():
        for line in sums.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            digest, name = line.split(None, 1)
            target = ROOT / name.strip()
            if not target.exists():
                fail(f"SHA256SUMS missing {name}")
            elif sha256_file(target) != digest:
                fail(f"SHA256SUMS mismatch for {name}")
    else:
        fail("public SHA256SUMS missing")
    # Inventories: ownership corpus honestly missing; everyday sets separate.
    inv = manifest["inventory"]
    linux = load_json(ROOT / inv["linux_ownership"]["path"])
    if linux.get("reported", {}).get("total") != 1167:
        fail("linux inventory total must be 1167")
    if linux.get("reported", {}).get("rejected") != 1124 or linux.get("reported", {}).get("missed") != 43:
        fail("linux inventory counts must match audit 1124/43")
    if linux.get("original_cases_present") != 0:
        fail("linux inventory must not pretend originals are present")
    missing_total = sum(row["count"] for row in linux.get("missing", []))
    if missing_total != 1167:
        fail(f"linux missing list counts sum to {missing_total}, not 1167")
    if not linux.get("duplicate_analysis"):
        fail("linux inventory missing duplicate analysis")
    everyday = load_json(ROOT / inv["everyday_sets"]["path"])
    expected_sets = {"original_16", "reconstructed_original_16", "new_24"}
    if set(everyday.get("sets", {})) != expected_sets:
        fail("everyday sets must stay separate: original_16, reconstructed_original_16 and new_24")
    if everyday["sets"]["original_16"].get("present") != 0 or everyday["sets"]["original_16"].get("entries"):
        fail("original_16 must stay listed as missing with no substitute entries")
    manifest_everyday = load_json(REPO / "bench/v009/everyday/manifest.json")
    by_source = {"original_16_reconstructed": "reconstructed_original_16", "new_24": "new_24"}
    for item in manifest_everyday:
        sid = by_source[item["source"]]
        rows = {r["id"]: r for r in everyday["sets"][sid]["entries"]}
        row = rows.get(item["id"])
        if not row:
            fail(f"everyday inventory missing {item['id']}")
            continue
        if row["expected_stdout"] != item["expected_stdout"]:
            fail(f"everyday inventory expected_stdout mismatch for {item['id']}")
        p = REPO / "bench/v009/everyday" / item["path"]
        if sha256_tree(p) != row["sha256"]:
            fail(f"everyday frozen hash mismatch for {item['id']}")
    missing_everyday = everyday.get("missing_original_tasks", {})
    if missing_everyday.get("present") != 0 or missing_everyday.get("expected", 0) <= 0:
        fail("everyday inventory must list missing original tasks by source")
    duplicates = load_json(ROOT / inv["duplicates"]["path"])
    if not duplicates.get("deduplicated_cases"):
        fail("duplicates inventory missing deduplicated cases")
    base_inv = load_json(ROOT / inv["baselines"]["path"])
    for bid, b in baselines.items():
        if base_inv.get(bid, {}).get("commit") != b.get("commit"):
            fail(f"baseline registry mismatch for {bid}")
    if errors:
        print(f"FAIL self-test: {len(errors)} problem(s)")
        for e in errors:
            print(" -", e)
        return 1
    total_public = len(cases)
    holdout_count = len(hcases)
    print(
        f"OK self-test: {total_public} public cases, {len([c for c in cases if c['expect']=='reject'])} rejected patterns, "
        f"{holdout_count} sealed holdout cases, 1167 missing Linux originals listed, 40 everyday entries in 3 separate sets"
    )
    return 0


def cmd_run(args: argparse.Namespace) -> int:
    slime = Path(args.slime).resolve()
    if not slime.exists():
        print(f"slime binary not found: {args.slime}", file=sys.stderr)
        return 2
    source_root = Path(args.source_root).resolve()
    pairs = collect_public_cases(args.holdout)
    if args.only:
        pairs = [(c, r) for c, r in pairs if args.only in c["id"]]
    if not pairs:
        print("no matching cases", file=sys.stderr)
        return 2
    report = {
        "slime_sha256": sha256_file(slime),
        "slime_version": run_cmd([str(slime), "--version"], cwd=ROOT, timeout=10)["stdout"].strip(),
        "checked_cases": [],
    }
    failures = 0
    for case, root in pairs:
        obs = observe(slime, case, case.get("timeout", args.timeout), source_root, root)
        ok, diffs = expected_matches(case, obs)
        failures += 0 if ok else 1
        status = "PASS" if ok else "FAIL"
        print(f"[{status:4}] {case['id']}")
        if not ok:
            for d in diffs:
                print("       -", d)
        report["checked_cases"].append(
            {
                "id": case["id"],
                "set": case["set"],
                "expect": case["expect"],
                "ok": ok,
                "diffs": diffs,
                "observed": obs,
            }
        )
    summary = {
        "total": len(report["checked_cases"]),
        "passed": len(report["checked_cases"]) - failures,
        "failed": failures,
    }
    report["summary"] = summary
    print(f"SUMMARY {summary['passed']}/{summary['total']} passed, {summary['failed']} failed")
    if args.out:
        out = Path(args.out)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(json.dumps(report, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return 0 if failures == 0 else 1


def cmd_record(args: argparse.Namespace) -> int:
    slime = Path(args.slime).resolve()
    source_root = Path(args.source_root).resolve()
    pairs = []
    for path in [ROOT / "manifest.json"]:
        pairs += [(c, path.parent) for c in load_json(path)["cases"]]
    if args.holdout:
        pairs += [(c, ROOT / "holdout") for c in load_json(ROOT / "holdout/manifest.json")["cases"]]
    if args.only:
        pairs = [(c, r) for c, r in pairs if args.only in c["id"]]
    out = {
        "baseline": args.name,
        "commit": args.commit,
        "slime_sha256": sha256_file(slime),
        "slime_version": run_cmd([str(slime), "--version"], cwd=ROOT, timeout=10)["stdout"].strip(),
        "cases": {},
    }
    verdicts = {"pass": 0, "fail": 0, "documented_limitation": 0}
    for case, root in pairs:
        obs = observe(slime, case, case.get("timeout", args.timeout), source_root, root)
        ok, diffs = expected_matches(case, obs)
        verdicts["pass" if ok else "fail"] += 1
        out["cases"][case["id"]] = {
            "verdict": "pass" if ok else "fail",
            "diffs": diffs,
            "observed": obs,
        }
        print(f"{'PASS' if ok else 'FAIL'} {case['id']}")
    out["summary"] = verdicts
    text = json.dumps(out, indent=2, sort_keys=True) + "\n"
    if args.out:
        p = Path(args.out)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")
    else:
        sys.stdout.write(text)
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="cmd", required=True)
    st = sub.add_parser("self-test")
    st.set_defaults(func=cmd_self_test)
    r = sub.add_parser("run")
    r.add_argument("--slime", required=True)
    r.add_argument("--source-root", default=str(REPO))
    r.add_argument("--only", default="")
    r.add_argument("--holdout", action="store_true", help="include the separate private holdout")
    r.add_argument("--timeout", type=int, default=15)
    r.add_argument("--out", default="")
    r.set_defaults(func=cmd_run)
    rec = sub.add_parser("record")
    rec.add_argument("--slime", required=True)
    rec.add_argument("--source-root", default=str(REPO))
    rec.add_argument("--name", required=True)
    rec.add_argument("--commit", required=True)
    rec.add_argument("--only", default="")
    rec.add_argument("--holdout", action="store_true")
    rec.add_argument("--timeout", type=int, default=15)
    rec.add_argument("--out", default="")
    rec.set_defaults(func=cmd_record)
    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
