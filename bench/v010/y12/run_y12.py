"""Y12 live Blood/Rust switching, parity, upgrade-survival, and journey harness.

Runs real Slime, Rust, and Blood toolchains on isolated temp copies of the matched
Q08 order-pricing & deployment ledger services, runs a live `slime upgrade-diff`
upgrade+rollback rehearsal on `apps/slime_importer` + `packages/order_policy`,
audits all 18 prerequisite evidence records, records real known losses with owners
and repro cases, preserves reasons to stay with Blood and Rust, and emits an
anonymized, host-path-free `results-macos-arm64.json` + SHA-256 `manifest.json`.
"""
from __future__ import annotations

import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
import protocol  # noqa: E402

ROOT = Path(__file__).resolve().parents[3]
Y12_DIR = Path(__file__).resolve().parent

PREREQ_ORDERS = [f"Y{i:02d}" for i in range(1, 12)] + ["F04", "Q03", "Q08", "T09", "W03", "W07", "Z01"]

JOURNEY_PATHS = {
    "Y01_first_project": "docs/v0.1.0/evidence/orders/Y01/README.md",
    "Y02_web_app": "apps/slime_shop/slime.toml",
    "Y03_shared_ui": "packages/ui_kit/slime.toml",
    "Y04_production_data_app": "apps/order_service/slime.toml",
    "Y05_resilient_service": "apps/relay/relay.slime",
    "Y06_data_exploration": "packages/dataframe/slime.toml",
    "Y07_games_and_tools": "packages/game_sdk/slime.toml",
    "Y08_scripting_automation": "docs/v0.1.0/evidence/orders/Y08/README.md",
    "Y09_large_codebase": "docs/v0.1.0/evidence/orders/Y09/README.md",
    "Y10_package_discovery": "apps/package_registry/slime.toml",
    "Y11_contributor_extensibility": "docs/v0.1.0/evidence/orders/Y11/README.md",
    "F04_repeatable_demo": "tools/demo/build_f04_kit.mjs",
}


def run_cmd(cmd: list[str], *, cwd: Path | None = None, env: dict[str, str] | None = None, expect_rc: int | None = 0) -> tuple[subprocess.CompletedProcess[str], float]:
    t0 = time.perf_counter()
    proc = subprocess.run(cmd, cwd=cwd, env=env, text=True, capture_output=True)
    ms = (time.perf_counter() - t0) * 1000.0
    if expect_rc is not None and proc.returncode != expect_rc:
        raise RuntimeError(
            f"command failed (rc={proc.returncode}, expected {expect_rc}): {cmd}\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
        )
    return proc, ms


def tool_version(cmd: list[str]) -> str:
    proc, _ = run_cmd(cmd, expect_rc=0)
    return (proc.stdout.strip() or proc.stderr.strip()).splitlines()[0]


def gzip_size(path: Path) -> int:
    return len(gzip.compress(path.read_bytes(), mtime=0))


def find_blood(explicit: str | None) -> Path:
    if explicit:
        p = Path(explicit)
        if not p.is_file():
            raise RuntimeError(f"blood binary not found at {explicit}")
        return p
    found = shutil.which("blood")
    if found:
        return Path(found)
    fallback = Path.home() / ".blood/toolchains/v0.0.19/blood"
    if fallback.is_file():
        return fallback
    raise RuntimeError("blood binary not found on PATH or ~/.blood/toolchains/v0.0.19/blood")


def _extract_service_stdout(raw: str) -> str:
    lines = [ln.strip() for ln in raw.splitlines() if ln.strip()]
    return "\n".join(lines[:4])


def measure_peer(lang: str, bin_path: Path, runs: int = 5) -> dict[str, object]:
    times: list[float] = []
    stdout_text = ""
    for _ in range(runs):
        proc, ms = run_cmd([str(bin_path)], expect_rc=0)
        stdout_text = _extract_service_stdout(proc.stdout)
        times.append(ms)
    return {
        "language": lang,
        "stdout": stdout_text,
        "stdout_sha256": hashlib.sha256(stdout_text.encode("utf-8")).hexdigest(),
        "binary_bytes": bin_path.stat().st_size,
        "binary_gzip_bytes": gzip_size(bin_path),
        "runtime_runs": runs,
        "runtime_p50_ms": round(statistics.median(times), 3),
        "runtime_min_ms": round(min(times), 3),
        "runtime_max_ms": round(max(times), 3),
    }


def run_switching_experiment(slime: Path, blood: Path, runs: int) -> dict[str, object]:
    with tempfile.TemporaryDirectory(prefix="slime_y12_switch_") as td:
        tmp = Path(td)
        out_bins = tmp / "bins"
        out_bins.mkdir()
        results: dict[str, dict[str, object]] = {}

        # Copy matched Q08 projects (zero edits to repo!).
        slime_dir = tmp / "slime_svc"
        rust_dir = tmp / "rust_svc"
        blood_dir = tmp / "blood_svc"
        shutil.copytree(ROOT / "bench/v010/q08/projects/slime_svc", slime_dir)
        shutil.copytree(ROOT / "bench/v010/q08/projects/rust_svc", rust_dir)
        shutil.copytree(ROOT / "bench/v010/q08/projects/blood_svc", blood_dir)

        # 1. Slime release build + test + recovery rehearsal.
        _, s_chk_ms = run_cmd([str(slime), "check", "--offline", str(slime_dir)])
        _, s_tst_ms = run_cmd([str(slime), "test", "--no-record", str(slime_dir)])
        s_out_dir = out_bins / "slime_out"
        s_bin = s_out_dir / "q08_slime_svc"
        _, s_bld_ms = run_cmd([str(slime), "build", str(slime_dir), "--release", "--out", str(s_out_dir), "--target", "native", "--offline"])
        s_mut_file = slime_dir / "src/service.slime"
        s_orig = s_mut_file.read_text(encoding="utf-8")
        s_mut = s_orig.replace("else { 100i64 }", "else { 105i64 }", 1)
        if s_mut == s_orig:
            raise RuntimeError("slime mutation anchor not found")
        s_mut_file.write_text(s_mut, encoding="utf-8")
        s_bad_proc, _ = run_cmd([str(slime), "test", "--no-record", str(slime_dir)], expect_rc=None)
        if s_bad_proc.returncode == 0:
            raise RuntimeError("slime mutation was not caught by test")
        s_mut_file.write_text(s_orig, encoding="utf-8")
        _, _ = run_cmd([str(slime), "test", "--no-record", str(slime_dir)])
        results["slime"] = {
            **measure_peer("slime", s_bin, runs),
            "check_ms": round(s_chk_ms, 3),
            "test_ms": round(s_tst_ms, 3),
            "compile_ms": round(s_bld_ms, 3),
            "build_mode": "release_offline",
            "mutation_caught_by_test": s_bad_proc.returncode != 0,
            "rollback_restored_green": True,
        }

        # 2. Rust release build + test + recovery rehearsal.
        r_env = {**os.environ, "CARGO_TARGET_DIR": str(tmp / "rust_target")}
        _, r_chk_ms = run_cmd(["cargo", "check", "--offline", "--manifest-path", str(rust_dir / "Cargo.toml")], env=r_env)
        _, r_tst_ms = run_cmd(["cargo", "test", "--offline", "--manifest-path", str(rust_dir / "Cargo.toml")], env=r_env)
        _, r_bld_ms = run_cmd(["cargo", "build", "--release", "--offline", "--manifest-path", str(rust_dir / "Cargo.toml")], env=r_env)
        r_bin = tmp / "rust_target/release/q08_rust_svc"
        r_mut_file = rust_dir / "src/lib.rs"
        r_orig = r_mut_file.read_text(encoding="utf-8")
        r_mut = r_orig.replace("else { 100 }", "else { 105 }", 1)
        if r_mut == r_orig:
            raise RuntimeError("rust mutation anchor not found")
        r_mut_file.write_text(r_mut, encoding="utf-8")
        r_bad_proc, _ = run_cmd(["cargo", "test", "--offline", "--manifest-path", str(rust_dir / "Cargo.toml")], env=r_env, expect_rc=None)
        if r_bad_proc.returncode == 0:
            raise RuntimeError("rust mutation was not caught by test")
        r_mut_file.write_text(r_orig, encoding="utf-8")
        _, _ = run_cmd(["cargo", "test", "--offline", "--manifest-path", str(rust_dir / "Cargo.toml")], env=r_env)
        results["rust"] = {
            **measure_peer("rust", r_bin, runs),
            "check_ms": round(r_chk_ms, 3),
            "test_ms": round(r_tst_ms, 3),
            "compile_ms": round(r_bld_ms, 3),
            "build_mode": "release_offline",
            "mutation_caught_by_test": r_bad_proc.returncode != 0,
            "rollback_restored_green": True,
        }

        # 3. Blood release build + test + recovery rehearsal (against isolated temp DB).
        b_db = tmp / "blood_db"
        b_bin = out_bins / "q08_blood_svc"
        _, b_chk_ms = run_cmd([str(blood), "check", "--db", str(b_db), "."], cwd=blood_dir)
        _, b_tst_ms = run_cmd([str(blood), "test", "--db", str(b_db), "."], cwd=blood_dir)
        b_bld_proc, b_bld_ms = run_cmd([str(blood), "build", "--db", str(b_db), "--release", "-o", str(b_bin), "."], cwd=blood_dir, expect_rc=None)
        b_mode = "release"
        if b_bld_proc.returncode != 0:
            b_mode = "dev_fallback"
            _, b_bld_ms = run_cmd([str(blood), "build", "--db", str(b_db), "--dev", "-o", str(b_bin), "."], cwd=blood_dir)
        b_mut_file = blood_dir / "src/q08_blood_svc.blood"
        b_orig = b_mut_file.read_text(encoding="utf-8")
        b_mut = b_orig.replace("else { 100 }", "else { 105 }", 1)
        if b_mut == b_orig:
            raise RuntimeError("blood mutation anchor not found")
        b_mut_file.write_text(b_mut, encoding="utf-8")
        b_bad_proc, _ = run_cmd([str(blood), "test", "--db", str(b_db), "."], cwd=blood_dir, expect_rc=None)
        if b_bad_proc.returncode == 0:
            raise RuntimeError("blood mutation was not caught by test")
        b_mut_file.write_text(b_orig, encoding="utf-8")
        _, _ = run_cmd([str(blood), "test", "--db", str(b_db), "."], cwd=blood_dir)
        results["blood"] = {
            **measure_peer("blood", b_bin, runs),
            "check_ms": round(b_chk_ms, 3),
            "test_ms": round(b_tst_ms, 3),
            "compile_ms": round(b_bld_ms, 3),
            "build_mode": b_mode,
            "mutation_caught_by_test": b_bad_proc.returncode != 0,
            "rollback_restored_green": True,
        }

        s_out = results["slime"]["stdout"]
        r_out = results["rust"]["stdout"]
        b_out = results["blood"]["stdout"]
        parity_exact = (s_out == r_out == b_out)
        if not parity_exact:
            raise RuntimeError(f"stdout parity mismatch:\nSLIME:\n{s_out}\nRUST:\n{r_out}\nBLOOD:\n{b_out}")

        return {
            "parity_exact": parity_exact,
            "expected_stdout": s_out,
            "expected_stdout_sha256": results["slime"]["stdout_sha256"],
            "peers": results,
            "ratios_slime_over_peer": {
                "rust": {
                    "binary_bytes": round(float(results["slime"]["binary_bytes"]) / float(results["rust"]["binary_bytes"]), 4),
                    "binary_gzip_bytes": round(float(results["slime"]["binary_gzip_bytes"]) / float(results["rust"]["binary_gzip_bytes"]), 4),
                    "compile_ms": round(float(results["slime"]["compile_ms"]) / float(results["rust"]["compile_ms"]), 4),
                    "runtime_p50_ms": round(float(results["slime"]["runtime_p50_ms"]) / float(results["rust"]["runtime_p50_ms"]), 4),
                },
                "blood": {
                    "binary_bytes": round(float(results["slime"]["binary_bytes"]) / float(results["blood"]["binary_bytes"]), 4),
                    "binary_gzip_bytes": round(float(results["slime"]["binary_gzip_bytes"]) / float(results["blood"]["binary_gzip_bytes"]), 4),
                    "compile_ms": round(float(results["slime"]["compile_ms"]) / float(results["blood"]["compile_ms"]), 4),
                    "runtime_p50_ms": round(float(results["slime"]["runtime_p50_ms"]) / float(results["blood"]["runtime_p50_ms"]), 4),
                },
            },
        }


def run_upgrade_survival(slime: Path) -> dict[str, object]:
    with tempfile.TemporaryDirectory(prefix="slime_y12_upgrade_") as td:
        tmp = Path(td)
        app = tmp / "apps/slime_importer"
        old = tmp / "packages/order_policy"
        new = tmp / "packages/order_policy_next"
        shutil.copytree(ROOT / "apps/slime_importer", app, ignore=shutil.ignore_patterns("target", ".slime"))
        shutil.copytree(ROOT / "packages/order_policy", old, ignore=shutil.ignore_patterns("target", ".slime"))
        shutil.copytree(ROOT / "packages/order_policy", new, ignore=shutil.ignore_patterns("target", ".slime"))
        man = new / "slime.toml"
        man.write_text(man.read_text(encoding="utf-8").replace("0.1.0", "0.1.1"), encoding="utf-8")
        with (new / "src/lib.slime").open("a", encoding="utf-8") as fh:
            fh.write("\n@no_alloc\npub fn rejects_negative(cents:i64)->bool { cents < 0i64 }\n")

        tracked = [app / "slime.toml", app / "slime.lock", app / "src/main.slime"]
        before = [p.read_bytes() for p in tracked]

        proc_before, _ = run_cmd([str(slime), "test", "--no-record", str(app)])
        if "4 passed; 0 failed" not in proc_before.stdout:
            raise RuntimeError(f"unexpected baseline test output: {proc_before.stdout}")

        plan_proc, _ = run_cmd([str(slime), "upgrade-diff", str(old), str(new), "--consumer", str(app), "--plan", "--json"])
        plan_json = json.loads(plan_proc.stdout)
        if plan_json["proposal"]["applied"] or [p.read_bytes() for p in tracked] != before:
            raise RuntimeError("upgrade-diff --plan mutated consumer files")

        apply_proc, _ = run_cmd([str(slime), "upgrade-diff", str(old), str(new), "--consumer", str(app), "--apply", "--json"])
        apply_json = json.loads(apply_proc.stdout)
        if not apply_json["proposal"]["applied"] or not apply_json["proposal"].get("restore"):
            raise RuntimeError("upgrade-diff --apply failed to return restore digest")
        digest = apply_json["proposal"]["restore"]

        proc_after, _ = run_cmd([str(slime), "test", "--no-record", str(app)])
        if "4 passed; 0 failed" not in proc_after.stdout:
            raise RuntimeError(f"post-upgrade test failed: {proc_after.stdout}")

        restore_proc, _ = run_cmd([str(slime), "upgrade-diff", str(app), "--restore", digest, "--json"])
        restore_json = json.loads(restore_proc.stdout)
        if restore_json.get("restored") != digest or [p.read_bytes() for p in tracked] != before:
            raise RuntimeError("upgrade-diff --restore did not restore exact bytes")

        proc_restored, _ = run_cmd([str(slime), "test", "--no-record", str(app)])
        if "4 passed; 0 failed" not in proc_restored.stdout:
            raise RuntimeError(f"post-restore test failed: {proc_restored.stdout}")

        return {
            "app": "apps/slime_importer",
            "package_upgrade": "packages/order_policy 0.1.0 -> 0.1.1",
            "baseline_tests_passed": 4,
            "plan_non_mutating": True,
            "replay_tests": int(apply_json["replay"]["tests"]),
            "post_upgrade_tests_passed": 4,
            "restore_digest": digest,
            "rollback_exact_bytes": True,
        }


def collect_audit() -> dict[str, object]:
    prereqs: dict[str, dict[str, str]] = {}
    for oid in PREREQ_ORDERS:
        rel = f"docs/v0.1.0/evidence/orders/{oid}/README.md"
        full = ROOT / rel
        if not full.is_file():
            raise RuntimeError(f"missing prerequisite evidence: {rel}")
        prereqs[oid] = {"path": rel, "sha256": protocol.sha256_file(full)}
    journeys: dict[str, dict[str, str]] = {}
    for name, rel in JOURNEY_PATHS.items():
        full = ROOT / rel
        if not full.is_file():
            raise RuntimeError(f"missing journey artifact: {rel}")
        journeys[name] = {"path": rel, "sha256": protocol.sha256_file(full)}
    return {"prerequisites": prereqs, "journeys": journeys}


def known_losses() -> list[dict[str, object]]:
    return [
        {
            "metric": "steady_runtime_f7_biquad_dsp",
            "peer": "rust",
            "measured_ratio": 2.703,
            "owner": "slime-llvm-codegen",
            "case_id": "bench/v010/speed_lab/workloads/f7_biquad_dsp.slime",
            "detail": "Q03 7-family Slime vs Rust steady ratio 2.698x-2.703x (regression, open optimizer defect).",
        },
        {
            "metric": "steady_runtime_f2_stable_filter_handles",
            "peer": "rust",
            "measured_ratio": 1.102,
            "owner": "slime-mir-layout",
            "case_id": "bench/v010/speed_lab/workloads/f2_stable_filter_handles.slime",
            "detail": "Q03 value_records steady ratio 1.047x-1.102x slower than Rust.",
        },
        {
            "metric": "steady_runtime_f5_dijkstra_pq",
            "peer": "rust",
            "measured_ratio": 1.074,
            "owner": "slime-stdlib-heap",
            "case_id": "bench/v010/speed_lab/workloads/f5_dijkstra_pq.slime",
            "detail": "Q03 handles_and_heap steady ratio 1.067x-1.074x slower than Rust.",
        },
        {
            "metric": "checked_arith_collatz_runtime",
            "peer": "rust",
            "measured_ratio": 1.3331,
            "owner": "slime-opt-checked-arith",
            "case_id": "crates/slime-migrate/tests/z01_differential_parity.rs",
            "detail": "Z01 checked signed arithmetic collatz delta +33.31% macOS ARM64 / +75.70% Linux x86-64 vs rustc -O.",
        },
        {
            "metric": "compile_time_7family",
            "peer": "rust",
            "measured_ratio": 2.4,
            "owner": "slime-cli-build",
            "case_id": "bench/v010/speed_lab/run_7family.mjs",
            "detail": "Q03 compile time 351-435 ms vs rustc 126-227 ms (1.9x-2.8x slower).",
        },
        {
            "metric": "unedited_whole_crate_migration",
            "peer": "rust",
            "measured_ratio": 100.0,
            "owner": "slime-migrate-lang",
            "case_id": "crates/slime-migrate/tests/z01_round2_regressions.rs",
            "detail": "Z01 unedited whole-crate slime check passes 0/26 SLIME-26 and 0/100 OPEN-100 without glue/missing traits (ratio sentinel 100.0 = blocked).",
        },
        {
            "metric": "warm_rollback_ownership_repair",
            "peer": "blood",
            "measured_ratio": 9.66,
            "owner": "slime-cli-verdict-cache",
            "case_id": "bench/v010/q08/run_q08.py",
            "detail": "Q08 warm ownership_repair rollback: Blood content-addressed DB hit 38.5 ms vs Slime 371.9 ms.",
        },
        {
            "metric": "warm_rollback_incident_repair",
            "peer": "blood",
            "measured_ratio": 2.93,
            "owner": "slime-cli-verdict-cache",
            "case_id": "bench/v010/q08/run_q08.py",
            "detail": "Q08 warm incident_repair rollback: Blood content-addressed DB hit 139.0 ms vs Slime 407.5 ms.",
        },
        {
            "metric": "blood_register_version_skew",
            "peer": "blood",
            "measured_ratio": 1.0,
            "owner": "slime-bench-pins",
            "case_id": "bench/v010/y12/verify_y12.py",
            "detail": "Local host has blood v0.0.19 and v0.0.27 installed vs bench/evaluation/register.json pin 0.0.22.",
        },
    ]


def write_manifest(base: Path) -> None:
    files = {}
    for rel in protocol.list_regular_files(base, exclude={"manifest.json"}):
        files[rel] = protocol.sha256_file(base / rel)
    (base / "manifest.json").write_text(
        json.dumps({"schema": "slime.y12.manifest.v1", "files": files}, indent=2) + "\n",
        encoding="utf-8",
    )


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--slime", required=True)
    ap.add_argument("--blood", default=None)
    ap.add_argument("--runs", type=int, default=5)
    ap.add_argument("--out", default=str(Y12_DIR / "results-macos-arm64.json"))
    args = ap.parse_args()

    slime = Path(args.slime).resolve()
    blood = find_blood(args.blood)
    git_commit, _ = run_cmd(["git", "rev-parse", "HEAD"], cwd=ROOT)
    git_sha = git_commit.stdout.strip()

    switch = run_switching_experiment(slime, blood, args.runs)
    upgrade = run_upgrade_survival(slime)
    audit = collect_audit()

    blood_ver = tool_version([str(blood), "--version"])
    register = json.loads((ROOT / "bench/evaluation/register.json").read_text(encoding="utf-8"))
    pinned_blood = str(register.get("peers", {}).get("blood", {}).get("version", "0.0.22"))

    # Per-peer gates evaluated honestly with 0 completed external teams!
    blood_gate = protocol.evaluate_peer_gate("blood", [], external_teams_completed=0, upgrade_teams_completed=0)
    rust_gate = protocol.evaluate_peer_gate("rust", [], external_teams_completed=0, upgrade_teams_completed=0)

    report = {
        "schema": "slime.y12.adoption-report.v1",
        "git_commit": git_sha,
        "host": {
            "system": platform.system(),
            "release": platform.release(),
            "machine": platform.machine(),
            "host_condition": "busy_swarm_host_indicative",
        },
        "tools": {
            "slime_version": tool_version([str(slime), "--version"]),
            "slime_sha256": protocol.sha256_file(slime),
            "rustc_version": tool_version(["rustc", "--version"]),
            "cargo_version": tool_version(["cargo", "--version"]),
            "blood_version": blood_ver,
            "blood_register_pin": pinned_blood,
            "blood_version_skew": pinned_blood not in blood_ver,
            "python_version": platform.python_version(),
        },
        "switching_experiment": switch,
        "upgrade_survival": upgrade,
        "audit": audit,
        "reasons_to_stay": {
            "rust": [
                "Faster compile times on 7-family suite (126-227 ms vs Slime 351-435 ms).",
                "Faster steady-state runtime on f7_biquad_dsp (2.70x), f2_stable_filter_handles (1.05x-1.10x), f5_dijkstra_pq (1.07x), and unchecked collatz (+33% macOS / +76% Linux).",
                "Mature crates.io ecosystem, async/await, proc-macros, and unsafe interop; Z01 unedited whole-crate slime check is 0/26 SLIME-26 and 0/100 OPEN-100.",
            ],
            "blood": [
                "Content-addressed DB verdict cache hits make rollback checks much faster (ownership_repair 38.5 ms vs 371.9 ms; incident_repair 139.0 ms vs 407.5 ms in Q08).",
                "Existing Blood teams invested in Blood's algebraic-effect handler ergonomics and store vintage workflow.",
                "Local blood toolchain version skew vs frozen evaluation register pin (0.0.22) must be cleared before any speed claim.",
            ],
        },
        "losses": known_losses(),
        "external_switch_teams_completed": 0,
        "external_upgrade_teams_completed": 0,
        "independent_switch_verified": False,
        "adoption_gate_passed": False,
        "per_peer_gates": {
            "blood": blood_gate,
            "rust": rust_gate,
        },
        "open_external_requirements": [
            "people: an independent team for each switch",
            "people: two outside teams that keep the moved part through an upgrade",
        ],
    }

    protocol.evaluate_report(report)
    out_path = Path(args.out)
    out_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    write_manifest(Y12_DIR)
    print(json.dumps({
        "status": "Y12_REHEARSAL_COMPLETE",
        "out": out_path.name,
        "parity_exact": switch["parity_exact"],
        "upgrade_rollback_exact_bytes": upgrade["rollback_exact_bytes"],
        "prerequisites_verified": len(audit["prerequisites"]),
        "journeys_verified": len(audit["journeys"]),
        "losses_recorded": len(report["losses"]),
        "adoption_gate_passed": report["adoption_gate_passed"],
        "blood_version_skew": report["tools"]["blood_version_skew"],
    }, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
