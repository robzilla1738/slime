"""Continuous hunt cycle orchestrator.

Runs the parser/format fuzzer, crash sweep, sanitizer builds, independent
interpreter comparison and H07 generator checks against one pinned CLI and
writes a combined cycle report. `watch` repeats only when the newest
integration commit moves, so the swarm can leave it running.
"""

from __future__ import annotations

import argparse
import json
import sys
import time
from pathlib import Path

from common import git, read_json, run, sha256_file, write_json


def newest_integration(repo: Path) -> str:
    fetched = git(repo, "fetch", "-q", "origin", "v0.1.0/integration", timeout=120)
    if fetched.exit_code:
        raise RuntimeError(f"cannot fetch integration: {fetched.stderr.strip()}")
    return git(repo, "rev-parse", "FETCH_HEAD").stdout.strip()


def run_logged(name: str, argv: list[str], out: Path, timeout: float) -> dict:
    started = time.perf_counter()
    result = run(argv, timeout=timeout)
    elapsed = round(time.perf_counter() - started, 3)
    log = out / f"{name}.log"
    log.write_text(result.stdout + result.stderr, encoding="utf-8")
    return {
        "name": name,
        "argv": argv,
        "exit_code": result.exit_code,
        "timed_out": result.timed_out,
        "elapsed_s": elapsed,
        "log": log.name,
        "log_sha256": sha256_file(log),
        "ok": result.exit_code == 0 and not result.timed_out,
    }


def cycle_once(args, repo: Path, out: Path) -> dict:
    tools = repo / "tools" / "hunt"
    slime = str(Path(args.slime).resolve())
    out.mkdir(parents=True, exist_ok=True)
    steps = []

    steps.append(run_logged(
        "parser_format_fuzz",
        [sys.executable, "-B", str(tools / "parser_format_fuzz.py"), "--slime", slime,
         "--repo", str(repo), "--out", str(out / "parser_format"), "--count", str(args.parser_count),
         "--seed", str(args.seed), "--workers", str(args.workers), "--corpus-sweep"],
        out, 1800))
    steps.append(run_logged(
        "crash_sweep",
        [sys.executable, "-B", str(tools / "crash_sweep.py"), "--slime", slime,
         "--repo", str(repo), "--out", str(out / "crash_sweep"), "--workers", str(args.workers)],
        out, 1800))
    if not args.skip_sanitize:
        steps.append(run_logged(
            "sanitizer_run",
            [sys.executable, "-B", str(tools / "sanitizer_run.py"), "--repo", str(repo),
             "--out", str(out / "sanitizers"), "--rust-jobs", str(args.rust_jobs)],
            out, 1800))
    if not args.skip_interpreter:
        steps.append(run_logged(
            "interpreter_compare",
            [sys.executable, "-B", str(tools / "interpreter_compare.py"),
             "--semantics-repo", str(Path(args.semantics_repo).resolve()), "--slime", slime,
             "--out", str(out / "interpreter"), "--count", str(args.interpreter_count),
             "--reject-count", str(args.reject_count), "--backend-cases", str(args.backend_cases),
             "--reject-samples", str(args.reject_samples), "--workers", str(args.workers)],
            out, 3600))
    if not args.skip_generator:
        fuzz = str(Path(args.fuzz).resolve())
        gen_out = out / "generator"
        gen_out.mkdir(exist_ok=True)
        generator_steps = [
            ("positive", [fuzz, "check", "--slime", slime, "--dir", str(gen_out / "positive"),
                          "--seed", str(args.seed), "--count", "4",
                          "--engines", "vm,jit,native,wasm,gpu-oracle", "--timeout", "60"]),
            ("ownership", [fuzz, "check", "--slime", slime, "--dir", str(gen_out / "ownership"),
                           "--seed", "42", "--count", "11", "--mode", "ownership", "--engines", "vm"]),
            ("reject", [fuzz, "check", "--slime", slime, "--dir", str(gen_out / "reject"),
                        "--seed", "1", "--count", "18", "--mode", "reject", "--engines", "vm"]),
            ("trap", [fuzz, "check", "--slime", slime, "--dir", str(gen_out / "trap"),
                      "--seed", "1", "--count", "2", "--mode", "trap", "--engines", "vm,jit,native"]),
        ]
        table = Path(args.semantics_repo).resolve() / "conformance" / "table.toml"
        if table.is_file():
            generator_steps.append(
                ("features", [fuzz, "features", "--slime", slime, "--dir", str(gen_out / "features"),
                              "--table", str(table), "--seed", "20261228"]))
        for name, argv_step in generator_steps:
            steps.append(run_logged(f"generator_{name}", argv_step, out, 900))

    known_verify = run_logged(
        "known_verify", [sys.executable, "-B", str(tools / "known.py"), "verify"], out, 60)
    steps.append(known_verify)

    reports = {}
    for rel in ("parser_format/report.json", "crash_sweep/report.json", "sanitizers/report.json",
                "interpreter/report.json"):
        path = out / rel
        if path.is_file():
            reports[rel] = sha256_file(path)
    combined = {
        "command": "hunt_cycle",
        "head": git(repo, "rev-parse", "HEAD").stdout.strip(),
        "slime_sha256": sha256_file(slime),
        "seed": args.seed,
        "steps": steps,
        "report_hashes": reports,
        "ok": all(step["ok"] for step in steps),
    }
    write_json(out / "cycle.json", combined)
    return combined


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    for name in ("cycle", "watch"):
        p = sub.add_parser(name)
        p.add_argument("--repo", required=True)
        p.add_argument("--slime", required=True)
        p.add_argument("--fuzz", required=True)
        p.add_argument("--semantics-repo", required=True)
        p.add_argument("--out", required=True)
        p.add_argument("--seed", type=int, default=20261229)
        p.add_argument("--parser-count", type=int, default=1500)
        p.add_argument("--workers", type=int, default=8)
        p.add_argument("--rust-jobs", type=int, default=2)
        p.add_argument("--interpreter-count", type=int, default=120_000)
        p.add_argument("--reject-count", type=int, default=10_000)
        p.add_argument("--backend-cases", type=int, default=1000)
        p.add_argument("--reject-samples", type=int, default=1000)
        p.add_argument("--skip-sanitize", action="store_true")
        p.add_argument("--skip-interpreter", action="store_true")
        p.add_argument("--skip-generator", action="store_true")
        if name == "watch":
            p.add_argument("--interval", type=float, default=300.0)
            p.add_argument("--max-cycles", type=int, default=0)
    args = parser.parse_args(argv)
    repo = Path(args.repo).resolve()
    out = Path(args.out).resolve()
    if args.command == "cycle":
        result = cycle_once(args, repo, out)
        print(json.dumps({"ok": result["ok"], "steps": len(result["steps"]),
                          "failed": [s["name"] for s in result["steps"] if not s["ok"]]}))
        return 0 if result["ok"] else 2
    seen = None
    cycles = 0
    while args.max_cycles == 0 or cycles < args.max_cycles:
        newest = newest_integration(repo)
        if newest != seen:
            if git(repo, "merge-base", "--is-ancestor", newest, "HEAD").exit_code == 0:
                seen = newest
                cycles += 1
                cycle_out = out / f"cycle-{newest[:12]}"
                result = cycle_once(args, repo, cycle_out)
                print(json.dumps({"head": newest, "ok": result["ok"], "out": str(cycle_out)}))
            else:
                print(f"newest integration {newest[:12]} is not merged into HEAD; run git merge first",
                      file=sys.stderr)
                return 3
        time.sleep(args.interval)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
