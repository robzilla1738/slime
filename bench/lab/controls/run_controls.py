#!/usr/bin/env python3
"""Negative and passing integration controls for the H06 speed lab.

Builds one baseline and four changed/misused builds, then requires:
  * unchanged old/new build comparison PASSES with zero alarms (passing control)
  * a wrong-output workload is caught by the correctness guard
  * a runtime trap is caught by the correctness guard
  * a modified built binary / metadata is refused before measurement
  * a >1% binary size growth is caught by the binary_size_regression guard
"""
from __future__ import annotations

import argparse
import json
import shutil
import sys
from pathlib import Path

LAB = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(LAB))

from speedlab import build as build_mod  # noqa: E402
from speedlab.compare import compare_builds  # noqa: E402
from speedlab.manifest import load_manifest  # noqa: E402
from speedlab.plant import copy_workloads_tree  # noqa: E402


def stage_mutant(lab_root: Path, workloads_dir: Path, name: str, edit) -> Path:
    tree = workloads_dir / name
    copy_workloads_tree(lab_root / "workloads", tree)
    edit(tree)
    return tree


def guard_present(report: dict, guard: str, workload: str | None = None) -> bool:
    for alarm in report["alarms"]:
        if alarm["guard"] == guard and (workload is None or alarm.get("workload") == workload):
            return True
    return False


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    lab_root = LAB.resolve()
    slime = args.slime.resolve()
    manifest = load_manifest(lab_root)
    out = args.out.resolve()
    if out.exists() and any(out.iterdir()):
        raise SystemExit(f"output directory is not empty: {out}")
    out.mkdir(parents=True, exist_ok=True)
    builds = out / "builds"
    workloads = out / "workloads"
    builds.mkdir()
    workloads.mkdir()
    results = {}

    base_old = build_mod.build(
        lab_root,
        role="old",
        slime_path=slime,
        workloads_dir=lab_root / "workloads",
        out_dir=builds / "baseline_old",
        oracle_cache=None,
    )
    base_new = build_mod.build(
        lab_root,
        role="new",
        slime_path=slime,
        workloads_dir=lab_root / "workloads",
        out_dir=builds / "baseline_new",
        oracle_cache=None,
    )
    passing = compare_builds(
        lab_root, manifest, builds / "baseline_old", builds / "baseline_new", slime, slime
    )
    ok_pass = passing["status"] == "PASS" and not passing["alarms"]
    results["passing_unchanged"] = {"passed": ok_pass, "alarms": passing["alarms"]}
    print(f"passing unchanged control: {'PASS' if ok_pass else 'FAIL'}")
    if not ok_pass:
        return 1

    # 1. Wrong output.
    def edit_wrong(tree: Path):
        src = tree / "checksum_loop.slime"
        text = src.read_text(encoding="utf-8")
        old = "    (acc & 0x7FFFFFFFu32).to_i32()\n"
        new = "    ((acc & 0x7FFFFFFFu32) ^ 1u32).to_i32()\n"
        if text.count(old) != 1:
            raise RuntimeError("wrong-output anchor not unique")
        src.write_text(text.replace(old, new, 1), encoding="utf-8")

    wrong_tree = stage_mutant(lab_root, workloads, "wrong_output", edit_wrong)
    build_mod.build(
        lab_root,
        role="new",
        slime_path=slime,
        workloads_dir=wrong_tree,
        out_dir=builds / "wrong_output",
        oracle_cache=None,
    )
    wrong = compare_builds(
        lab_root, manifest, builds / "baseline_old", builds / "wrong_output", slime, slime
    )
    ok_wrong = guard_present(wrong, "correctness", "checksum_loop")
    results["wrong_output"] = {"caught": ok_wrong, "alarms": wrong["alarms"]}
    print(f"wrong-output control: {'caught' if ok_wrong else 'MISSED'}")

    # 2. Runtime trap (out-of-bounds read).
    def edit_trap(tree: Path):
        src = tree / "checksum_loop.slime"
        text = src.read_text(encoding="utf-8")
        anchor = "    let mut state = 2463534242u32\n"
        inject = (
            "    let mut trap: Vec<i32> = Vec.new()\n"
            "    trap.push(1)\n"
            "    let _trap_value = trap[n.to_usize()]\n"
            "    let mut state = 2463534242u32\n"
        )
        if text.count(anchor) != 1:
            raise RuntimeError("trap anchor not unique")
        src.write_text(text.replace(anchor, inject, 1), encoding="utf-8")

    trap_tree = stage_mutant(lab_root, workloads, "trap", edit_trap)
    build_mod.build(
        lab_root,
        role="new",
        slime_path=slime,
        workloads_dir=trap_tree,
        out_dir=builds / "trap",
        oracle_cache=None,
    )
    trap = compare_builds(
        lab_root, manifest, builds / "baseline_old", builds / "trap", slime, slime
    )
    ok_trap = guard_present(trap, "correctness", "checksum_loop")
    results["runtime_trap"] = {"caught": ok_trap, "alarms": trap["alarms"]}
    print(f"runtime-trap control: {'caught' if ok_trap else 'MISSED'}")

    # 3. Tampered binary and metadata are refused (exact build linkage).
    tampered_bin = out / "tampered_binary_build"
    shutil.copytree(builds / "baseline_old", tampered_bin)
    target = tampered_bin / "bin" / "checksum_loop.slime"
    target.write_bytes(target.read_bytes() + b"\x00")
    try:
        compare_builds(lab_root, manifest, tampered_bin, builds / "baseline_new", slime, slime)
        rejected_bin = False
    except ValueError as exc:
        rejected_bin = "binary changed or missing" in str(exc)
    tampered_meta = out / "tampered_metadata_build"
    shutil.copytree(builds / "baseline_old", tampered_meta)
    meta_path = tampered_meta / "build.json"
    meta = json.loads(meta_path.read_text())
    meta["build_id"] = "0" * 64
    meta_path.write_text(json.dumps(meta))
    try:
        compare_builds(lab_root, manifest, tampered_meta, builds / "baseline_new", slime, slime)
        rejected_meta = False
    except ValueError as exc:
        rejected_meta = "build metadata hash mismatch" in str(exc)
    results["tampered_binary_rejected"] = rejected_bin
    results["tampered_metadata_rejected"] = rejected_meta
    print(
        "tamper controls: "
        f"binary={'refused' if rejected_bin else 'ACCEPTED'} "
        f"metadata={'refused' if rejected_meta else 'ACCEPTED'}"
    )

    # 4. Binary size growth > 1% in the Rust sort reference.
    def edit_size(tree: Path):
        src = tree / "sort_values.rs"
        text = src.read_text(encoding="utf-8")
        anchor = "fn main() {\n"
        inject = (
            "static LAB_PAD: [u8; 16384] = [7u8; 16384];\n\n"
            "fn main() {\n"
        )
        if text.count(anchor) != 1:
            raise RuntimeError("size anchor not unique")
        text = text.replace(anchor, inject, 1)
        tail = "    println!(\"{}\", (acc & 0x7fffffff) as i32);\n"
        add = (
            "    if n == 0xFFFF_FFFF {\n"
            "        println!(\"{}\", LAB_PAD[0]);\n"
            "    }\n"
            "    println!(\"{}\", (acc & 0x7fffffff) as i32);\n"
        )
        if text.count(tail) != 1:
            raise RuntimeError("size tail anchor not unique")
        src.write_text(text.replace(tail, add, 1), encoding="utf-8")

    size_tree = stage_mutant(lab_root, workloads, "size_growth", edit_size)
    build_mod.build(
        lab_root,
        role="new",
        slime_path=slime,
        workloads_dir=size_tree,
        out_dir=builds / "size_growth",
        oracle_cache=None,
    )
    size = compare_builds(
        lab_root, manifest, builds / "baseline_old", builds / "size_growth", slime, slime
    )
    ok_size = guard_present(size, "binary_size_regression", "sort_values")
    results["binary_size_growth"] = {"caught": ok_size, "alarms": size["alarms"]}
    print(f"binary-size growth control: {'caught' if ok_size else 'MISSED'}")

    passed = ok_pass and ok_wrong and ok_trap and rejected_bin and rejected_meta and ok_size
    results["pass"] = passed
    (out / "controls-summary.json").write_text(
        json.dumps(results, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    print(f"controls {'PASS' if passed else 'FAIL'}")
    return 0 if passed else 1


if __name__ == "__main__":
    raise SystemExit(main())
