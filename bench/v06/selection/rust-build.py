"""Measure complete Slime builds followed by an unchanged downstream Cargo command."""
import argparse
import hashlib
import json
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import tempfile
import time


DEMO = Path(__file__).resolve().parents[3] / "examples/cartridge_demo"
CLIENT = """#![forbid(unsafe_code)]
use cartridge_demo::{segment_metrics, Vec2};
fn main() {
    let (p, d) = segment_metrics(Vec2 { x: 0., y: 0. }, Vec2 { x: 4., y: 3. });
    println!("{} {} {}", p.x, p.y, d);
}
"""
MANIFEST = """[package]
name = "consumer"
version = "0.1.0"
edition = "2021"
[dependencies]
cartridge_demo = { path = "bindings" }
"""


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def invoke(args, cwd):
    start = time.perf_counter_ns()
    process = subprocess.run(args, cwd=cwd, text=True, stdout=subprocess.PIPE, check=True, timeout=120)
    return process.stdout, time.perf_counter_ns() - start


def build(compiler, root, mode, expected, decision):
    app = root / mode
    out = app / "bindings"
    args = [compiler, "build", "demo", "--lib", "--target", "rust", "--offline",
            "--json", "--release", "--out", out]
    if mode == "reuse":
        args.append("--reuse")
    stdout, slime_ns = invoke(args, root)
    result = json.loads(stdout)
    assert result["ok"] and result.get("native_reuse") == (decision if mode == "reuse" else None)
    if mode == "reuse" and decision == "hit":
        assert result["native_reuse_basis"] == "mir"
    receipt = out / "cartridge_demo.slime-native.json"
    entries = json.loads(receipt.read_bytes())["artifacts"]
    hashes = {item["name"]: sha(out / item["name"]) for item in entries}
    assert len(hashes) == len(entries)
    assert set(hashes) == {"Cargo.toml", "build.rs", "src/lib.rs", "cartridge_demo.h",
                           "libcartridge_demo.a", "libcartridge_demo.o",
                           "cartridge_demo.wgsl", "cartridge_demo.manifest.json"}
    assert all(hashes[item["name"]] == item["sha256"] for item in entries)
    assert result["c_header_sha256"] == hashes["cartridge_demo.h"]
    stdout, cargo_ns = invoke(["cargo", "run", "--quiet", "--offline", "--target-dir", "target"], app)
    assert stdout.strip() == expected, (mode, stdout, expected)
    return {"slime_ns": slime_ns, "cargo_ns": cargo_ns, "total_ns": slime_ns + cargo_ns,
            "basis": result.get("native_reuse_basis"), "receipt": sha(receipt)}


def measure(compiler, rounds, root):
    original = sha(compiler)
    shutil.copytree(DEMO, root / "demo")
    source = root / "demo/src/main.slime"
    baseline = source.read_text()
    anchor = "let mid = (a + b) * 0.5"
    assert baseline.count(anchor) == 1
    modified = baseline.replace(anchor, "let mid = (a + b) * 0.25")
    modes = ("fresh", "reuse")
    for mode in modes:
        app = root / mode
        (app / "src").mkdir(parents=True)
        (app / "src/main.rs").write_text(CLIENT)
        (app / "Cargo.toml").write_text(MANIFEST)
    rows = []
    for i in range(rounds + 1):
        for j, (name, program, expected) in enumerate([
                ("restore", baseline, "2 1.5 5"), ("repeat", baseline, "2 1.5 5"),
                ("body", modified, "1 0.75 5"), ("repeat_body", modified, "1 0.75 5")]):
            if program != source.read_text():
                source.write_text(program)
            order = modes if (i + j) % 2 == 0 else modes[::-1]
            decision = "hit" if name.startswith("repeat") else "miss"
            pair = {mode: build(compiler, root, mode, expected, decision) for mode in order}
            assert pair["fresh"]["receipt"] == pair["reuse"]["receipt"]
            rows.append({"round": i, "stage": name, "source": sha(source), "expected": expected, **pair})
    assert original == sha(compiler)
    medians = {}
    for stage in ("repeat", "body", "repeat_body", "restore"):
        measured = [r for r in rows if r["round"] and r["stage"] == stage]
        medians[stage] = {mode: {key.removesuffix("_ns"): statistics.median(r[mode][key] for r in measured) / 1e6
                                for key in ("slime_ns", "cargo_ns", "total_ns")} for mode in modes}
    return {"compiler": original, "driver": sha(Path(__file__)), "host": platform.platform(),
            "cargo": invoke(["cargo", "--version"], root)[0].strip(),
            "rounds": rounds, "median_ms": medians, "pairs": rows}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--rounds", type=int, default=6)
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("at least one measured round required")
    with tempfile.TemporaryDirectory() as directory:
        print(json.dumps(measure(args.compiler.resolve(), args.rounds, Path(directory)), indent=2))
