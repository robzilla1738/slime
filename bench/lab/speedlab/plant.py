"""Deterministic plantable faults for the speed-lab proof controls.

Two controls are produced from pristine workloads without touching the
repository files:
  * `slowdown`: checksum_loop gains an output-preserving extra loop that
    performs a requested percentage of the main loop's iterations.
  * `quadratic`: unique_filter replaces its Set membership check with a
    nested linear scan over prior values, preserving the exact output while
    making the collection scan O(n^2).
"""
from __future__ import annotations

import shutil
from pathlib import Path


def copy_workloads_tree(src_workloads: Path, dst_workloads: Path) -> None:
    src_workloads = Path(src_workloads)
    dst_workloads = Path(dst_workloads)
    if dst_workloads.exists():
        shutil.rmtree(dst_workloads)
    dst_workloads.mkdir(parents=True)
    for path in sorted(src_workloads.rglob("*")):
        if path.is_dir():
            (dst_workloads / path.relative_to(src_workloads)).mkdir(parents=True, exist_ok=True)
        else:
            target = dst_workloads / path.relative_to(src_workloads)
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, target)


def _replace_once(text: str, old: str, new: str) -> str:
    count = text.count(old)
    if count != 1:
        raise ValueError(f"mutation anchor matched {count} times, expected 1")
    return text.replace(old, new, 1)


def plant_slowdown_source(text: str, percent: float) -> str:
    """Add an output-preserving loop of `percent` of the main loop's iterations."""
    if not (0.0 < percent < 20.0):
        raise ValueError("slowdown percent must be between 0 and 20")
    basis_points = int(round(percent * 100.0))  # 2.0% -> 200 basis points, /10000
    anchor = "    (acc & 0x7FFFFFFFu32).to_i32()\n"
    injection = f"""    // Planted slowdown control: run {percent:.3f}% extra work into a
    // separate accumulator whose impossible sentinel branch keeps it live
    // without changing the expected output.
    let mut noise = 1u32
    let mut extra_acc = 0u32
    let mut j = 0u32
    let extra = ((n / 10000u32) * {basis_points}u32)
        + (((n % 10000u32) * {basis_points}u32) / 10000u32)
    while j < extra {{
        noise = noise ^ noise.wrapping_shl(13u32)
        noise = noise ^ noise.wrapping_shr(17u32)
        noise = noise ^ noise.wrapping_shl(5u32)
        extra_acc = extra_acc.wrapping_mul(31u32).wrapping_add(noise)
        j = j.wrapping_add(1u32)
    }}
    if extra_acc == 0xFFFFFFFFu32 {{
        acc = acc ^ 1u32
    }}
{anchor}"""
    return _replace_once(text, anchor, injection)


def plant_slowdown(workloads_dir: Path, percent: float) -> None:
    path = Path(workloads_dir) / "checksum_loop.slime"
    if not path.is_file():
        # Manifest paths sometimes live under a nested workloads/ prefix.
        alt = Path(workloads_dir) / "workloads" / "checksum_loop.slime"
        path = alt if alt.is_file() else path
    if not path.is_file():
        raise FileNotFoundError(f"checksum_loop.slime not found under {workloads_dir}")
    path.write_text(plant_slowdown_source(path.read_text(encoding="utf-8"), percent), encoding="utf-8")


def plant_quadratic_source(text: str) -> str:
    old_set = "    let mut seen: Set<u32> = Set.with_capacity(n.to_usize())\n"
    new_vec = "    let mut values: Vec<u32> = Vec.with_capacity(n.to_usize())\n"
    text = _replace_once(text, old_set, new_vec)
    old_insert = """        if seen.insert(state) {
            inserted = inserted.wrapping_add(1u32)
            acc = acc.wrapping_mul(31u32).wrapping_add(state)
        }
"""
    new_scan = """        // Planted quadratic control: duplicate detection by nested linear scan.
        let mut duplicate = false
        let mut j = 0usize
        while j < values.len() {
            if values[j] == state {
                duplicate = true
                break
            }
            j += 1usize
        }
        if !duplicate {
            values.push(state)
            inserted = inserted.wrapping_add(1u32)
            acc = acc.wrapping_mul(31u32).wrapping_add(state)
        }
"""
    return _replace_once(text, old_insert, new_scan)


def plant_quadratic(workloads_dir: Path) -> None:
    path = Path(workloads_dir) / "unique_filter.slime"
    if not path.is_file():
        alt = Path(workloads_dir) / "workloads" / "unique_filter.slime"
        path = alt if alt.is_file() else path
    if not path.is_file():
        raise FileNotFoundError(f"unique_filter.slime not found under {workloads_dir}")
    path.write_text(plant_quadratic_source(path.read_text(encoding="utf-8")), encoding="utf-8")
