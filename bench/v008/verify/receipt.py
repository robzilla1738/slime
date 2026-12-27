"""Bind a local qualification run to its inputs. Never authorizes publication."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import platform
import shutil
import subprocess
import sys

import heap_evidence
import semantic_evidence

ROOT = Path(__file__).resolve().parents[3]
BENCH = ROOT / "bench/v008"


def require(condition, why):
    if not condition:
        raise ValueError(why)


def unique(pairs):
    values = dict(pairs)
    require(len(values) == len(pairs), "duplicate JSON field")
    return values


def read(path):
    return json.loads(path.read_bytes(), object_pairs_hook=unique)


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def command(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True).strip()


def inputs(binary, mode):
    tools = {}
    for name in ("node", "rustc", "clang", "wasm-ld"):
        path = shutil.which(name)
        require(path, f"missing {name}")
        tools[name] = {"version": command(path, "--version").splitlines()[0], "sha256": digest(Path(path))}
    tools["python"] = {"version": platform.python_version(), "sha256": digest(Path(sys.executable))}
    return {
        "schema": 1, "mode": mode, "command": ["bash", "bench/v008/qualify.sh", mode],
        "revision": command("git", "rev-parse", "HEAD"),
        "tree": command("git", "rev-parse", "HEAD^{tree}"),
        "dirty": bool(command("git", "status", "--porcelain")),
        "host": platform.platform(), "machine": platform.machine(),
        "compiler": digest(binary), "tools": tools,
        "checks": {str(p.relative_to(ROOT)): digest(p)
                   for p in sorted(BENCH.rglob("*")) if p.is_file()
                   and p.suffix in {".py", ".sh", ".mjs", ".slime", ".toml", ".contract"}},
    }


def history(path, count, seed, compiler):
    with path.open() as f:
        for index in range(count + 1):
            row = json.loads(f.readline(), object_pairs_hook=unique)
            require(row["i"] == index and len(row["hash"]) == 64, f"missing transition {seed}/{index}")
        summary = json.loads(f.readline(), object_pairs_hook=unique)
        require(not f.read(), "trailing selection data")
    require(summary["edits"] == count and summary["matched"] == count + 1
            and summary["seed"] == seed and summary["compiler"] == compiler,
            "selection compiler, seed or coverage mismatch")


def audit(out, binary, mode):
    compiler = digest(binary)
    smoke = mode == "smoke"
    n = 12 if smoke else 1000
    incident = read(out / "incident.json")
    require(incident["cli_sha256"] == compiler and incident["budget"] == 30
            and incident["case_sha256"] == digest(ROOT / "apps/dispatch/replay/incident.slimecase"),
            "incident compiler, budget or fixture mismatch")
    for row, (kind, version, verdict, budget) in zip(incident["rows"], (
            ("broken", 2, "fail", True), ("snapshot", 1, "pass", False),
            ("fixed", 1, "pass", True)), strict=True):
        proof = row["proof"]
        steps = row["steps"]
        handles = proof["ownership"]
        require(row["kind"] == kind and proof["verdict"] == verdict and len(steps) == 5
                and steps[0]["name"] == "reserve" and steps[0]["version"] == version
                and steps[0]["status"] == 201 and steps[0]["expected"] == 1
                and row["correct"] is (verdict == "pass") and row["within_budget"] is budget
                and handles["complete"] is True and handles["opened"] == handles["closed"] == row["opened"]
                and (0 < row["opened"] <= 30) is budget, f"incident mismatch {kind}")
    for filename in ("server.log", "tls.log", "compute.log"):
        require((out / filename).stat().st_size > 0, f"empty {filename}")
    semantic = read(out / "semantics/report.json")
    sources = {str(p.relative_to(BENCH / "semantics").with_suffix("")): digest(p)
               for p in (BENCH / "semantics").rglob("*.slime")}
    require(semantic["compiler"] == compiler and semantic["sources"] == sources
            and len(semantic["checks"]) == 109 and semantic["verdict"] == "PASS", "semantic fixture mismatch")
    semantic_evidence.audit(semantic)
    editor = json.loads((out / "editor.log").read_text().splitlines()[-1], object_pairs_hook=unique)
    require(editor["compilerSha256"] == compiler and editor["count"] == 2*n
            and editor["planted"] == n and editor["realImporter"] is True
            and editor["targetEvidence"]["count"] == 10 and editor["targetEvidence"]["webBuilds"] == 6
            and editor["targetEvidence"]["diffTargets"] == ["native", "web"]
            and editor["gpu"]["count"] == 4, "adapter coverage mismatch")
    history(out / "selection.jsonl", n, 8401, compiler)
    report = read(out / "conformance/report.json")
    require(report["compiler"] == compiler and report["smoke"] is smoke
            and report["backendExecutions"] == (208 if smoke else 400112)
            and report["uniqueSources"] == (45 if smoke else 110013), "conformance mismatch")
    command(sys.executable, "-B", BENCH / "conformance/audit.py", out / "conformance",
            *(["--smoke"] if smoke else []))
    if not smoke:
        heap_evidence.dispatch(read(out / "heap.json"), compiler)
        heap_evidence.shop(read(out / "shop-heap.json"), compiler)
        for seed in range(8401, 8411):
            history(out / f"mixed/{seed}.jsonl", 10000, seed, compiler)
        command(sys.executable, "-B", BENCH / "cases/audit.py", "--slime", binary,
                *(out / f"{service}.json" for service in ("shop", "w5", "dispatch")))


def manifests(out):
    return {str(p.relative_to(out)): digest(p) for p in sorted(out.rglob("*"))
            if p.is_file() and p != out / "receipt.json" and p.suffix in {".json", ".jsonl", ".log"}}


def save(path, data):
    with path.open("x") as f:
        json.dump(data, f, indent=2, sort_keys=True)
        f.write("\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("start", "finish", "verify"))
    parser.add_argument("mode", choices=("full", "smoke"))
    parser.add_argument("compiler", type=Path)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    out = args.directory.resolve(strict=True)
    binary = args.compiler.resolve(strict=True)
    expected = inputs(binary, args.mode)
    start = out / "start.json"
    receipt = out / "receipt.json"
    now = datetime.now(timezone.utc).isoformat()
    if args.action == "start":
        save(start, {"started": now, "inputs": expected})
        return
    require(read(start)["inputs"] == expected, "run inputs changed")
    if args.action == "verify":
        require(read(receipt)["files"] == manifests(out), "missing or changed evidence")
    audit(out, binary, args.mode)
    if args.action == "finish":
        save(receipt, {"finished": now, "files": manifests(out),
                       "scope": "Local compiler and service checks only", "reviewer": None})
    print("Local evidence checked", args.mode, digest(receipt))


if __name__ == "__main__":
    main()
