#!/usr/bin/env python3
"""Run Cargo workspace test binaries in parallel with deterministic sharding.

Preserves verbatim libtest stdout/stderr per binary (buffered atomically) so
`tools/ci_result.mjs` counts every passed/failed/ignored test identically to
`cargo test --workspace --no-fail-fast`.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

# Measured ARM64 seconds used purely for LPT scheduling order and shard balance
# (never skips or filters any binary; unlisted binaries default to weight 1).
WEIGHT_HINTS = {
    "editor_identity": 532,
    "slime_wasm": 525,
    "s06_powercut_million": 309,
    "ticket04_differential_fuzz": 246,
    "slime_vm": 102,
    "r13_repo_attack": 85,
    "c05_closure_rev_adversarial": 74,
    "x07_audio_hosts_e2e": 64,
    "r05_matrix": 64,
    "x07_review_audio_adversarial": 58,
    "t04_batch_replay": 51,
    "w06_recording_privacy": 50,
    "ticket21_http": 43,
    "t09_comptime_parity": 43,
    "ticket22_real_json": 40,
    "lists_maps_closures": 40,
    "t12_parity_part2": 37,
    "b04_dev_engine": 35,
    "t06_collections_parity": 35,
    "l10_streaming_codecs": 31,
}


def parse_shard(spec: str) -> tuple[int, int]:
    parts = spec.split("/", 1)
    if len(parts) != 2:
        raise argparse.ArgumentTypeError(f"invalid --shard {spec!r}, expected I/N")
    idx, total = int(parts[0]), int(parts[1])
    if total < 1 or idx < 1 or idx > total:
        raise argparse.ArgumentTypeError(f"invalid --shard {spec!r}, need 1 <= I <= N")
    return idx, total


def discover_binaries(cargo_args: list[str]) -> list[dict]:
    # Use precisely the same executable for discovery and nested Cargo calls.
    # Keep the rustup proxy name intact even if the child restricts PATH.
    selected = os.environ.get("CARGO") or "cargo"
    located = shutil.which(selected)
    if not located:
        raise SystemExit(f"error: Cargo executable not found: {selected}")
    cargo = os.path.abspath(located)
    cmd = [cargo, "test", "--no-run", "--message-format=json", *cargo_args]
    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=None, text=True)
    bins: dict[str, dict] = {}
    assert proc.stdout is not None
    for line in proc.stdout:
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        if msg.get("reason") != "compiler-artifact":
            continue
        exe = msg.get("executable")
        if not exe or not (msg.get("profile") or {}).get("test"):
            continue
        target = msg.get("target") or {}
        name = target.get("name") or Path(exe).stem
        manifest = msg.get("manifest_path") or ""
        bins[exe] = {
            "cargo": cargo,
            "executable": exe,
            "name": name,
            "kind": ",".join(target.get("kind") or []),
            "src_path": target.get("src_path") or name,
            "manifest_path": manifest,
            "cwd": str(Path(manifest).parent) if manifest else os.getcwd(),
            "weight": WEIGHT_HINTS.get(name, 1),
        }
    rc = proc.wait()
    if rc != 0:
        sys.exit(rc)
    return sorted(bins.values(), key=lambda b: (b["name"], b["kind"], b["src_path"], b["executable"]))


def assign_shards(bins: list[dict], shard_idx: int, shard_total: int) -> list[dict]:
    # LPT assignment across shards balances heavy binaries and schedules them first.
    ordered = sorted(bins, key=lambda b: (-b["weight"], b["name"], b["kind"], b["src_path"]))
    buckets: list[list[dict]] = [[] for _ in range(shard_total)]
    loads = [0] * shard_total
    for item in ordered:
        best = min(range(shard_total), key=lambda i: (loads[i], len(buckets[i]), i))
        buckets[best].append(item)
        loads[best] += item["weight"]
    return buckets[shard_idx - 1]


def run_binary(item: dict, extra_args: list[str]) -> tuple[dict, int, float, str, str]:
    env = os.environ.copy()
    if item.get("cargo"):
        env["CARGO"] = item["cargo"]
    if item.get("manifest_path"):
        env["CARGO_MANIFEST_DIR"] = item["cwd"]
    start = time.monotonic()
    try:
        proc = subprocess.run(
            [item["executable"], *extra_args],
            cwd=item["cwd"],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            errors="replace",
        )
        rc = proc.returncode
        out, err = proc.stdout, proc.stderr
    except OSError as exc:
        rc = 127
        out, err = "", f"failed to execute {item['executable']}: {exc}\n"
    return item, rc, time.monotonic() - start, out, err


# These suites enforce deadlines for CLI startup, compilation, solvers and audio callbacks,
# or a simulation throughput floor. A full shard can otherwise contend for the
# same cores with up to jobs * test_threads concurrent tests.
TIMED_SUITES = {
    "b04_dev_engine",
    "b04_test_cache",
    "c05_closure_regressions",
    "c05_closure_rev_adversarial",
    "c05_verification_suite",
    "r09_task_admission",
    "r09_task_graphs",
    "s07_deadline_race",
    "s07_select",
    "s07_task_composition",
    "ticket13_context_builtins",
    "ticket21_http",
    "w05_world_sim",
    "x07_audio_hosts_e2e",
    "y08_scripting_e2e",
}


def run_shard(selected: list[dict], jobs: int, extra_args: list[str]):
    parallel = []
    for item in selected:
        if item["name"] in TIMED_SUITES:
            yield run_binary(item, ["--test-threads=1"])
        else:
            parallel.append(item)
    with ThreadPoolExecutor(max_workers=max(1, jobs)) as pool:
        futures = [pool.submit(run_binary, item, extra_args) for item in parallel]
        for future in as_completed(futures):
            yield future.result()


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    ap.add_argument("--shard", type=parse_shard, default=(1, 1))
    ap.add_argument("--jobs", type=int, default=max(1, os.cpu_count() or 2))
    ap.add_argument("--test-threads", type=int, default=2)
    ap.add_argument("--manifest-json", help="Read pre-discovered binary list JSON (for tests)")
    args, cargo_args = ap.parse_known_args(argv)
    if cargo_args and cargo_args[0] == "--":
        cargo_args = cargo_args[1:]

    shard_idx, shard_total = args.shard
    if args.manifest_json:
        bins = json.loads(Path(args.manifest_json).read_text(encoding="utf-8"))
        for b in bins:
            b.setdefault("weight", WEIGHT_HINTS.get(b["name"], 1))
            b.setdefault("kind", "test")
            b.setdefault("src_path", b["name"])
            b.setdefault("cwd", os.getcwd())
    else:
        bins = discover_binaries(cargo_args or ["--locked", "--workspace"])

    selected = assign_shards(bins, shard_idx, shard_total)
    if not bins:
        print("error: no test binaries discovered", file=sys.stderr)
        return 1
    if not selected:
        print(f"shard {shard_idx}/{shard_total}: 0 of {len(bins)} binaries")
        return 0

    extra_args = [f"--test-threads={args.test_threads}"] if args.test_threads > 0 else []
    print(
        f"Running shard {shard_idx}/{shard_total}: {len(selected)}/{len(bins)} binaries "
        f"with jobs={args.jobs} test-threads={args.test_threads}",
        flush=True,
    )

    failures: list[tuple[str, int, float]] = []
    started_all = time.monotonic()
    for item, rc, secs, out, err in run_shard(selected, args.jobs, extra_args):
        print(f"     Running {item['src_path']} ({item['executable']}) [{secs:.1f}s]")
        if out:
            sys.stdout.write(out)
            if not out.endswith("\n"):
                sys.stdout.write("\n")
        if err:
            sys.stderr.write(err)
            if not err.endswith("\n"):
                sys.stderr.write("\n")
        if rc != 0:
            failures.append((f"{item['name']} ({item['src_path']})", rc, secs))
            print(f"error: test failed ({rc}), {item['name']} ({item['src_path']})")
        sys.stdout.flush()
        sys.stderr.flush()

    elapsed = time.monotonic() - started_all
    print(
        f"Shard {shard_idx}/{shard_total} finished in {elapsed:.1f}s: "
        f"{len(selected) - len(failures)}/{len(selected)} binaries ok, {len(failures)} failed",
        flush=True,
    )
    if failures:
        for label, rc, secs in failures:
            print(f"  FAILED ({rc}, {secs:.1f}s): {label}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
