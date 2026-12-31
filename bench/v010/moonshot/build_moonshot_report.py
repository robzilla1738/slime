#!/usr/bin/env python3
"""Deterministic builder for Z06 Moonshot column report, dossier, and manifest.

Reads live docs/v0.1.0/plan.json, origin/v0.1.0/ledger:ledger.json, and real
repo evidence paths so every commit SHA, agent identity, prediction, and
measurement is traceable and never invented.
"""

from __future__ import annotations

import hashlib
import json
import platform
import subprocess
from pathlib import Path
from typing import Any

from protocol import SCHEMA_VERSION, validate_report

REPO_ROOT = Path(__file__).resolve().parents[3]
OUT_DIR = Path(__file__).resolve().parent

# Curated, evidence-grounded best results and limits per scorecard row.
# Never claim "met" without independent full-bar proof + zero external blockers.
ROW_ASSESSMENTS: dict[str, tuple[str, str, str, list[str]]] = {
    "A01": ("partial", "174/177 orders accepted (94 accepted, 80 provisional with open checks); zero skipped tests on core PRs; automated minimized-regression intake not yet active for all defects.", "Fleet-wide unresolved external/hardware/people checks remain across 80 provisional orders.", ["Complete remaining Q09/Q10 gates and owner sign-off on open external checks."]),
    "A02": ("partial", "Ownership suites green on core repairs; 100k edit-model and zero-exception library-writer moonshot proof not yet run end-to-end.", "Moonshot library-writer proof without checker exceptions/runtime loan tables lacks dedicated 3-round verification.", ["Run 3 dedicated moonshot trials on streaming parser, arena, and graph editor."]),
    "A03": ("partial", "Q02 conformance matrix verified on macOS ARM64; 1M rotating distinct-case cross-host shrinking campaign unrun.", "Requires sustained multi-host fuzzing/shrinking compute beyond single-host release checks.", ["Approve multi-host 1M rotating conformance campaign or defer to v0.2.0."]),
    "A04": ("partial", "Everyday use suites and repair controls verified; 40/40 independent unseen owner-approved tasks remain open.", "Requires independent unseen task set sealed outside author context.", ["Provision owner-approved unseen everyday task set."]),
    "A05": ("partial", "Multi-worker task progress verified on single host; simultaneous CPU+device bounded-queue latency moonshot unrun.", "Simultaneous CPU+GPU load under fixed service deadline requires reference hardware.", ["Run simultaneous CPU+device deadline benchmark on reference hosts."]),
    "A06": ("partial", "High fan-out validated on single host; <=2 KiB RSS/task, 1M suspended tasks, and 100k live sockets on provisioned hosts unrun.", "100k live sockets and 1M tasks exceed single shared macOS host fd/provisioning scope.", ["Provision dedicated host for 1M-task / 100k-socket trial or accept current floor."]),
    "A07": ("partial", "W5 durable SQLite service parity implemented; >=1.5x matched Rust goodput with recording enabled unreached.", "Requires quiet-host 30-block paired runs on macOS ARM64 and Linux x86-64.", ["Run quiet-host paired W5 trials with recording enabled across 1 and 4 cores."]),
    "A08": ("partial", "Shop/storage functional and size proofs landed; <=200 KiB stripped gzip executable and <=8 MiB RSS moonshot unreached.", "End-to-end TLS and small-fixture gzip/RSS stretch cuts require dedicated size sprints.", ["Authorize dedicated binary-size/RSS sprint or defer <=200 KiB target."]),
    "A09": ("partial", "Recording/replay functional checks green; >=97% throughput retention and <=250 ms verdict p95 moonshot not yet certified.", "Requires quiet-host load testing alongside live production-case converter.", ["Measure >=97% retention under quiet-host load and certify verdict p95."]),
    "A10": ("partial", "Resident Dispatch verified on Apple M5 Max Metal 4; p99 <=8.33 ms and >=25% calibrated joules reduction unverified.", "powermetrics energy requires root; discrete reference GPUs absent.", ["Provide reference GPUs and privileged energy telemetry."]),
    "A11": ("partial", "G08 placement model landed; upper 95% auto/best-fixed ratio <=1.03 on quiet held-out bursts uncertified.", "Needs quiet-host 30-block paired calibration across multiple GPU families.", ["Approve quiet-host multi-GPU calibration sweep."]),
    "A12": ("partial", "F03 live 1,048,579-point run verified on M5 Max Metal 4 (rgb_exact=1, intermediate_rb=0, final_rb=64); matched native kernels vs @gpu emission remain open.", "Reference graphics chips and <=8.33 ms p99 across all devices remain unrun.", ["Provide reference graphics chips and complete @gpu codegen emission."]),
    "A13": ("partial", "X06 Orbit (19,174 B gz, p95=3.40 ms <=4 ms) & mini.html (2,134 B gz) and Fluid soak passed Chrome; Notes <=16.67 ms across 3 browsers unrun.", "Firefox/Safari full interactive WebGPU + IME/accessibility hardware runs open.", ["Run interactive 3-browser + hardware IME/a11y verification."]),
    "A14": ("partial", "Real-time audio engine verified offline/headless; <25% callback period p99.99 across native plugin/standalone/browser hosts open.", "Physical audio interface and DAW plugin host timing unrun.", ["Provide physical audio interface and real-time host matrix."]),
    "A15": ("partial", "Compact Wasm fixtures verified (e.g., X09 gpu.wasm 782 B raw / 446 B gz, orbit.wasm 739 B raw / 431 B gz); >=50% total deployment win on 2 apps open.", "Matched full-deployment peer comparisons for policy/game/HTTP/persistent targets incomplete.", ["Run matched deployment-byte comparison against peers."]),
    "A16": ("partial", "Install & size checks landed; both kits <10 MB and CPU-only service <=16 MiB RSS full dependency-tree moonshot open.", "Requires clean-room Linux + macOS kit builds and full dependency-tree RSS accounting.", ["Complete clean-room dual-host kit size audit."]),
    "A17": ("partial", "Compiler feedback benchmarks landed; 5/5/30/100/30 ms F100 budgets on 1M lines with measured fanout unreached.", "1M-line incremental daemon benchmark requires dedicated quiet-host runs and optimizations.", ["Fund dedicated incremental-compiler scaling sprints toward 1M-line budgets."]),
    "A18": ("partial", "Edit-through-result improved; <=500 ms W7 / <=50 ms Studio / <=30 s CI and <=0.50 peer ratio on both hosts open.", "Requires Linux+macOS runner readiness data and quiet-host peer timing.", ["Complete dual-host W7/Studio/CI timing campaign."]),
    "A19": ("partial", "Y12 verified 3-way parity on macOS ARM64 (slime 33,744 B vs rust 454,272 B vs blood 169,002 B); slime/rust compile_ms 1.2456x slower; blood 0.0.19 != 0.0.22 pin.", "Upper ratio <=1.00 across all 7 families on both hosts not met; Linux x86-64 paired run open.", ["Complete dual-host 30-block 7-family trials and align Blood 0.0.22 pin."]),
    "A20": ("blocked_external", "T09 study protocol & 70-task repair corpus prepared (approved=false, $0 spent); 60x2x5x2 paid provider trial unrun.", "Requires paid API budget approval and independent unseen oracle run.", ["Approve paid agent-trial budget or waive moonshot."]),
    "A21": ("partial", "Multi-platform CI and macOS ARM64 runs landed; two independent external teams keeping migrated components through upgrades unrun.", "Needs external maintainers and full physical device matrix (Windows/Linux ARM64/iOS/Android/MCU).", ["Recruit independent external maintainers and provision physical device fleet."]),
    "A22": ("blocked_external", "Fault-recovery unit/soak tests landed (e.g., M04 4 SIGKILL recoveries, 60/60 zero-repeat effects); combined 7,200 s load+upgrade+device-loss+restart endurance unrun.", "2-hour combined endurance run with physical device loss requires dedicated host window.", ["Schedule dedicated 7,200 s combined endurance run."]),
    "A23": ("blocked_external", "First-use templates and offline rebuild checks prepared; 20-participant human study unrun.", "Requires 20 first-time human developers across 4 backgrounds.", ["Approve and staff 20-participant first-use study."]),
    "A24": ("partial", "Nine journeys have reference evidence (Y12 checks 12 journey paths); second-team local-registry publications & reuse cases open.", "Requires independent second team authoring reusable compatibility packages.", ["Assign independent second team for registry publications."]),
    "A25": ("not_met", "Y12 reports adoption_gate_passed=false (blood_passed=false, rust_passed=false, 9 owned losses); >=20% wins on runtime + workflow across 3 products unreached.", "Single busy macOS host, blood 0.0.19 skew, and zero external switch teams completed.", ["Keep open until quiet dual-host 3-product studies and external teams complete."]),
    "A26": ("blocked_external", "Tooling for upgrade-diff/rollback verified live in Y12 (fd57ffc5... exact rollback); independent-team incident/upgrade/rollback across all apps unrun.", "Requires independent team executing full maintenance playbook.", ["Schedule independent-team maintenance audit."]),
    "A27": ("partial", "Incremental edit-to-answer checks landed; <10 ms at 1M lines p99 external wall-clock unverified.", "Needs 1M-line corpus benchmark on quiet 4-core hardware.", ["Run quiet 1M-line edit-to-answer p99 benchmark."]),
    "A28": ("partial", "Cold check optimizations landed; 1 s cold check for 1M lines on 4 cores unverified.", "Needs dedicated 1M-line 4-core cold-check benchmark.", ["Run 1M-line 4-core cold-check benchmark."]),
    "A29": ("partial", "Live edit-to-running landed on smaller fixtures; <50 ms at 1M lines with 100k clean-diff edits unverified.", "Needs sustained 100k-edit 1M-line live-patch verification.", ["Fund 1M-line live-patch verification campaign."]),
    "A30": ("partial", "Always-on recording infrastructure landed; >=99% speed retention on all recordable-effect benchmarks unverified.", "Requires quiet-host overhead measurement across full effect suite.", ["Run quiet-host >=99% recording-overhead benchmark."]),
    "A31": ("blocked_external", "Task runtime landed; 10M waiting tasks at <=512 B each and <100 ns switch unrun.", "Requires >5 GiB dedicated RAM host and cycle-accurate quiet switch benchmark.", ["Provision host for 10M-task / <=512 B stretch trial or defer."]),
    "A32": ("blocked_external", "Exact mode verified on VM/JIT/native/Wasm and Apple M5 Max Metal; six distinct GPU makers at <1.1x fast mode unrun.", "Five non-Apple GPU vendor families unavailable in current hardware fleet.", ["Provision GPUs from six vendors (NVIDIA/AMD/Intel/Apple/Qualcomm/ARM)."]),
    "A33": ("partial", "Kernel benchmark harnesses landed; 1.25x geometric-mean lead over Rust across 60 overflow-checked kernels unreached.", "Requires quiet-host 60-kernel paired measurements and codegen optimization iterations.", ["Run 60-kernel Rust-vs-Slime suite on both hosts and authorize opt sprints."]),
    "A34": ("partial", "Ownership proof/model checks landed; proved checker shipping directly with 10M accepted + 10M planted errors unrun.", "Mechanized extractor + 20M-program campaign exceeds single-order scope.", ["Approve mechanized checker-extraction roadmap."]),
    "A35": ("blocked_external", "Exam suite prepared; 200/200 fresh-agent docs-only score unrun.", "Requires uncontaminated fresh-agent paid evaluation runs.", ["Approve fresh-agent exam evaluation budget."]),
    "A36": ("blocked_external", "Multicore replay determinism tested on smaller scale; 100,000 runs on 64 cores at >=98% speed unrun.", "64-core server hardware not present in current fleet.", ["Provision 64-core host for 100k-run replay proof."]),
    "A37": ("partial", "Forked-world parity tests landed; 100,000 GPU copies >=100x faster than serial CPU unrun.", "Requires mid-range discrete GPU reference run.", ["Provision mid-range reference GPU for 100k-copy benchmark."]),
    "A38": ("partial", "Smallest program checks landed; <=12 KiB native Linux and <=150 B web moonshot unreached.", "Requires dedicated code-size/linker golfing sprints on Linux x86-64 and Wasm.", ["Approve linker/Wasm micro-size optimization rounds."]),
    "A39": ("partial", "Package ecosystem expanded (58 stdlib/workspace packages); 1,000 packages with consumer tests unrun.", "Requires sustained community/team package authoring.", ["Track 300/1,000 package growth in post-v0.1.0 ecosystem milestone."]),
    "A40": ("partial", "Collection complexity tests landed; sorting 5M numbers faster than Rust (stable & unstable) unverified.", "Needs quiet-host 5M-element sort benchmark vs rustc std sort.", ["Run quiet-host 5M-element sort comparison on both hosts."]),
    "A41": ("partial", "Z04 + PR #544 proved 3-stage self-hosting fixed point (stage2==stage3==stage4) and C-seed DDC; retiring the Rust compiler remains open.", "Full Rust compiler retirement requires clean-bootstrapping parity across all platforms/tools.", ["Decide Rust-compiler retirement timeline after v0.1.0 stabilization."]),
    "A42": ("partial", "Z05 live strangler-fig migration verified on bench/v007/rust_order; Z01 Wave 5 merged; 20 open repositories unrun.", "20 external open-source repo migrations exceed single-team v0.1.0 window.", ["Select and fund 20-repo migration cohort or keep 1-service bar."]),
    "A43": ("partial", "Fault-finding/bisect harnesses landed; planted-fault discovery within 10 changes across fleet unrun.", "Requires controlled planted-fault drill across real CI history.", ["Run controlled planted-fault latency drill."]),
    "A44": ("blocked_external", "Replay/debug tools landed; 50 planted production faults diagnosed by docs-only agents in <10 s each unrun.", "Requires paid docs-only agent drill over 50 isolated recordings.", ["Approve 50-fault agent diagnosis drill."]),
    "A45": ("partial", "Adversarial blind-test review caught real bugs across swarm PRs (e.g., F03, M04, Y06, Y12, Z01 W5, PR #544); 200-change planted-fault recall benchmark unrun.", "Controlled 200-PR seeded-fault reviewer benchmark not yet executed.", ["Run controlled 200-change seeded-fault review experiment."]),
}


def git_show(ref_path: str) -> str:
    return subprocess.check_output(["git", "show", ref_path], cwd=REPO_ROOT, text=True)


def git_rev(ref: str) -> str:
    return subprocess.check_output(["git", "rev-parse", ref], cwd=REPO_ROOT, text=True).strip()


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def build_report() -> tuple[dict[str, Any], str]:
    plan = json.loads((REPO_ROOT / "docs/v0.1.0/plan.json").read_text(encoding="utf-8"))
    ledger = json.loads(git_show("origin/v0.1.0/ledger:ledger.json"))
    base_commit = git_rev("origin/v0.1.0/integration")
    ledger_commit = git_rev("origin/v0.1.0/ledger")
    rustc_ver = subprocess.check_output(["rustc", "--version"], text=True).strip()
    py_ver = f"Python {platform.python_version()}"
    host_label = f"{platform.system()} {platform.release()} {platform.machine()} (single-host macOS ARM64)"

    accepted = ledger.get("accepted", {})
    provisional = ledger.get("provisional", {})
    all_resolved: dict[str, dict[str, Any]] = {}
    for oid, entry in accepted.items():
        all_resolved[oid] = {"bucket": "accepted", **entry}
    for oid, entry in provisional.items():
        all_resolved[oid] = {"bucket": "provisional", **entry}

    order_by_id = {o["id"]: o for o in plan["orders"]}
    gate_orders: dict[str, list[str]] = {g["id"]: [] for g in plan["gates"]}
    for o in plan["orders"]:
        for gid in o.get("review_gates", []):
            if gid in gate_orders:
                gate_orders[gid].append(o["id"])

    rows: list[dict[str, Any]] = []
    for g in plan["gates"]:
        gid = g["id"]
        status, best_result, explained_limit, owner_blockers = ROW_ASSESSMENTS[gid]
        linked = gate_orders[gid]
        acc_cnt = sum(1 for oid in linked if oid in accepted)
        prov_cnt = sum(1 for oid in linked if oid in provisional)

        # Mine up to 5 real distinct-author entries from resolved ledger orders (never invented!).
        attempts: list[dict[str, str]] = []
        seen_authors: set[str] = set()
        ev_paths: list[str] = []
        measured_commit = base_commit
        # Prefer higher-stage / later orders for representative evidence & commit.
        ordered_linked = sorted(
            [oid for oid in linked if oid in all_resolved],
            key=lambda oid: (order_by_id[oid].get("stage", 0), all_resolved[oid].get("at", ""), oid),
            reverse=True,
        )
        for oid in ordered_linked:
            ent = all_resolved[oid]
            ep = ent.get("evidence", "")
            commit = ent.get("commit", "")
            author = ent.get("author", "")
            if ep and (REPO_ROOT / ep).is_file() and not (REPO_ROOT / ep).is_symlink():
                if ep not in ev_paths and len(ev_paths) < 5:
                    ev_paths.append(ep)
                if measured_commit == base_commit and len(commit) == 40:
                    measured_commit = commit
            if (
                author
                and author not in seen_authors
                and len(commit) == 40
                and ep
                and (REPO_ROOT / ep).is_file()
                and not (REPO_ROOT / ep).is_symlink()
                and len(attempts) < 5
            ):
                seen_authors.add(author)
                pred = order_by_id[oid].get("title", oid)
                bucket = ent["bucket"]
                missed_flag = bool(ent.get("missed", False))
                attempts.append(
                    {
                        "order_id": oid,
                        "agent": author,
                        "prediction": f"Advance {gid} via {oid}: {pred}",
                        "code_change_commit": commit,
                        "measured_result": f"{bucket} (missed={str(missed_flag).lower()}) at {commit[:8]}",
                        "evidence_path": ep,
                    }
                )

        if not ev_paths:
            ev_paths = ["docs/v0.1.0/SCORECARD.md"]

        distinct_n = len(seen_authors)
        # Strict honesty: roadmap orders are linked progress, NOT 3 dedicated post-Required moonshot sprints.
        ded_complete = False
        missing_cnt = max(0, 3 - distinct_n)
        owner_needed = (
            f"Project owner decision required on {gid} ({status}): "
            f"{owner_blockers[0]} "
            f"(linked distinct agents={distinct_n}, dedicated moonshot iterations pending={max(3, missing_cnt) if not ded_complete else 0})."
        )

        rows.append(
            {
                "id": gid,
                "metric": g["metric"],
                "required": g["required"],
                "moonshot": g["moonshot"],
                "status": status,
                "best_result": best_result,
                "measured_commit": measured_commit,
                "host": host_label,
                "evidence_paths": ev_paths,
                "linked_orders": linked,
                "accepted_order_count": acc_cnt,
                "provisional_order_count": prov_cnt,
                "attempts": attempts,
                "distinct_attempt_agents": distinct_n,
                "dedicated_three_attempts_complete": ded_complete,
                "missing_attempts_count": missing_cnt if missing_cnt > 0 else 3,
                "explained_limit": explained_limit,
                "owner_blockers": owner_blockers,
                "external_decision_required": True,
                "independent_verified": False,
                "owner_decision_needed": owner_needed,
            }
        )

    summary = {
        "total_rows": len(rows),
        "met": sum(1 for r in rows if r["status"] == "met"),
        "partial": sum(1 for r in rows if r["status"] == "partial"),
        "not_met": sum(1 for r in rows if r["status"] == "not_met"),
        "blocked_external": sum(1 for r in rows if r["status"] == "blocked_external"),
        "owner_decision_required": sum(1 for r in rows if r["external_decision_required"]),
        "rows_with_three_distinct_linked_agents": sum(1 for r in rows if r["distinct_attempt_agents"] >= 3),
        "rows_dedicated_three_attempts_complete": sum(1 for r in rows if r["dedicated_three_attempts_complete"]),
    }

    report: dict[str, Any] = {
        "schema": SCHEMA_VERSION,
        "order": "Z06",
        "generated_at_base_commit": base_commit,
        "ledger_commit": ledger_commit,
        "host": host_label,
        "compiler_version": rustc_ver,
        "python_version": py_ver,
        "overall_moonshot_column_passed": False,
        "owner_decision_approved": False,
        "summary": summary,
        "rows": rows,
    }
    validate_report(report, plan["gates"])

    # Build human-readable owner decision dossier.
    lines = [
        "# Z06 Project Owner Decision Dossier — Scorecard Moonshot Column",
        "",
        f"- **Base integration commit:** `{base_commit}`",
        f"- **Ledger commit:** `{ledger_commit}`",
        f"- **Host:** `{host_label}`",
        f"- **Toolchain:** `{rustc_ver}` · `{py_ver}`",
        "- **`overall_moonshot_column_passed`:** `false` (strictly honest — zero rows falsely marked `met`)",
        "- **`owner_decision_approved`:** `false` (awaiting project owner decision)",
        "",
        "## Rollup",
        "",
        f"- Total Scorecard rows: **{summary['total_rows']}** (`A01`–`A45`)",
        f"- `met`: **{summary['met']}** · `partial`: **{summary['partial']}** · `not_met`: **{summary['not_met']}** · `blocked_external`: **{summary['blocked_external']}**",
        f"- Rows with >=3 distinct linked roadmap agents: **{summary['rows_with_three_distinct_linked_agents']} / 45**",
        f"- Rows with 3 dedicated post-Required moonshot code-change iterations: **{summary['rows_dedicated_three_attempts_complete']} / 45**",
        "",
        "## Per-Row Status & Owner Decision Needed",
        "",
        "| ID | Metric | Status | Acc/Prov | Distinct Agents | Commit | Best Result | Limit / Decision |",
        "| --- | --- | --- | --- | ---: | --- | --- | --- |",
    ]
    for r in rows:
        lines.append(
            f"| {r['id']} | {r['metric']} | `{r['status']}` | "
            f"{r['accepted_order_count']}/{r['provisional_order_count']} | "
            f"{r['distinct_attempt_agents']} | `{r['measured_commit'][:8]}` | "
            f"{r['best_result'].replace('|', '/')} | {r['owner_blockers'][0].replace('|', '/')} |"
        )
    lines.extend(
        [
            "",
            "## Decision Options for Each Open Row",
            "",
            "1. **Keep open and fund:** approve the hardware, paid trial budget, human study, or quiet-host sprint listed above.",
            "2. **Defer stretch column to v0.2.0:** ship v0.1.0 on the verified Required floor while keeping the exact Moonshot text unchanged.",
            "3. **Commission 3 dedicated moonshot sprints:** assign three distinct agents with isolated predictions, code changes, and measurements per row.",
            "",
        ]
    )
    return report, "\n".join(lines)


def write_manifest() -> dict[str, Any]:
    files = {}
    for p in sorted(OUT_DIR.iterdir()):
        if p.name in ("manifest.json", "__pycache__") or p.name.endswith(".pyc"):
            continue
        if p.is_symlink() or not p.is_file():
            raise RuntimeError(f"unexpected non-file in moonshot dir: {p.name}")
        files[p.name] = sha256_file(p)
    manifest = {"schema": "slime.moonshot.manifest.v1", "files": files}
    (OUT_DIR / "manifest.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return manifest


def main() -> int:
    report, dossier = build_report()
    (OUT_DIR / "results-macos-arm64.json").write_text(
        json.dumps(report, indent=2, sort_keys=False) + "\n", encoding="utf-8"
    )
    (OUT_DIR / "OWNER-DECISION-DOSSIER.md").write_text(dossier, encoding="utf-8")
    manifest = write_manifest()
    print(f"Z06_BUILT rows={report['summary']['total_rows']} files={len(manifest['files'])}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
