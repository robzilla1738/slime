#!/usr/bin/env python3
"""Reviewer boundary-edit and wrong-fresh checks for the E06 harness.

Exercises the direct encoder on edge immediates and shift counts, verifies
patched code matches fresh native builds and the independent oracle, and
confirms a swapped fresh-library manifest makes the harness fail.
"""

from __future__ import annotations

import json
import os
import random
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
E06 = HERE.parent
MASK = (1 << 64) - 1
OPS = 13
TEST_A = [
    0, 1, 0xFFFFFFFFFFFFFFFF, 0x8000000000000000,
    0x0123456789ABCDEF, 123456789, 0xDEADBEEFCAFEBABE, 0x5555555555555555,
]
TEST_B = [
    0, 2, 1, 0x7FFFFFFFFFFFFFFF,
    0xFEDCBA9876543210, 987654321, 0x1122334455667788, 0xAAAAAAAAAAAAAAAA,
]


def eval_ops(ops: list[tuple[int, int]], a: int, b: int) -> int:
    x = a & MASK
    for op, imm in ops:
        shift = imm & 63
        if op == 0:
            x = (x + imm) & MASK
        elif op == 1:
            x = (x - imm) & MASK
        elif op == 2:
            x ^= imm
        elif op == 3:
            x = (x * imm) & MASK
        elif op == 4:
            x = (x + b) & MASK
        elif op == 5:
            x = (x - b) & MASK
        elif op == 6:
            x ^= b
        elif op == 7:
            x = (x * b) & MASK
        elif op == 8:
            x = (x << shift) & MASK
        elif op == 9:
            x >>= shift
        elif op == 10:
            x = x if x < b else b
        elif op == 11:
            x = x if x > b else b
        elif op == 12:
            x = (-x) & MASK
    return x


def c_source(ops: list[tuple[int, int]]) -> str:
    lines = [
        "#include <stdint.h>",
        "#if defined(_WIN32)",
        "__declspec(dllexport)",
        "#else",
        '__attribute__((visibility("default")))',
        "#endif",
        "uint64_t edited_fn(uint64_t a, uint64_t b) {",
        "    uint64_t x = a;",
    ]
    for op, imm in ops:
        im = f"0x{imm:016x}ULL"
        shift = imm & 63
        if op == 0:
            lines.append(f"    x = x + {im};")
        elif op == 1:
            lines.append(f"    x = x - {im};")
        elif op == 2:
            lines.append(f"    x = x ^ {im};")
        elif op == 3:
            lines.append(f"    x = x * {im};")
        elif op == 4:
            lines.append("    x = x + b;")
        elif op == 5:
            lines.append("    x = x - b;")
        elif op == 6:
            lines.append("    x = x ^ b;")
        elif op == 7:
            lines.append("    x = x * b;")
        elif op == 8:
            lines.append(f"    x = x << {shift};")
        elif op == 9:
            lines.append(f"    x = x >> {shift};")
        elif op == 10:
            lines.append("    x = x < b ? x : b;")
        elif op == 11:
            lines.append("    x = x > b ? x : b;")
        elif op == 12:
            lines.append("    x = 0 - x;")
    lines += ["    return x;", "}", ""]
    return "\n".join(lines)


def edge_edits() -> list[list[tuple[int, int]]]:
    edits = [
        [(8, 0), (9, 0), (8, 1), (9, 1), (8, 63), (9, 63)],
        [(10, 0), (11, 0), (10, MASK), (11, MASK)],
        [(12, 0), (0, 0), (1, 0), (2, 0), (3, 1), (12, 0)],
        [(0, MASK), (1, MASK), (2, MASK), (3, MASK)],
        [(4, MASK), (5, 0), (6, MASK), (7, 0)],
        [(0, 1 << 63), (3, MASK), (8, 0), (9, 0)],
        [(10, MASK), (11, 0), (8, 63), (9, 63)],
        [(1, 1), (4, 0), (5, MASK), (12, 0), (7, MASK), (8, 1)],
        [(2, 0xAAAAAAAAAAAAAAAA), (6, 0x5555555555555555), (9, 31), (8, 33)],
        [(12, 0), (12, 0), (12, 0), (12, 0), (12, 0), (12, 0)],
        [(3, 0), (0, 0), (1, 0)],
        [(7, 0), (4, 0), (8, 0), (9, 0), (10, 0), (11, 0)],
        [(0, MASK), (4, MASK), (9, 1)],
        [(5, 1 << 63), (6, 1 << 63), (7, 0x7FFFFFFFFFFFFFFF)],
        [(8, 32), (9, 32), (3, 0xDEADBEEFCAFEBABE)],
    ]
    rng = random.Random(0xE06AD)
    boundary = [0, 1, MASK, 1 << 63, 63, 32, 0xAAAAAAAAAAAAAAAA]
    while len(edits) < 45:
        nops = rng.randint(1, 6)
        edits.append([
            (rng.randrange(OPS), rng.getrandbits(64) if rng.randrange(4) == 0
             else rng.choice(boundary))
            for _ in range(nops)
        ])
    distinct = []
    previous = None
    for idx, ops in enumerate(edits):
        vector = tuple(eval_ops(ops, a, b) for a, b in zip(TEST_A, TEST_B))
        if vector == previous:
            ops = [(0, (idx * 0x9E3779B97F4A7C15 + 1) & MASK)] + ops[:5]
            vector = tuple(eval_ops(ops, a, b) for a, b in zip(TEST_A, TEST_B))
        previous = vector
        distinct.append(ops)
    return distinct


def compiler() -> str:
    if os.environ.get("CC"):
        return os.environ["CC"]
    if os.name == "nt":
        for name in ("cl", "clang", "gcc"):
            if shutil.which(name):
                return name
    return "cc"


def lib_suffix() -> str:
    if sys.platform == "darwin":
        return ".dylib"
    if os.name == "nt":
        return ".dll"
    return ".so"


def compile_harness(cc: str, out: Path) -> None:
    if os.name == "nt" and Path(cc).stem.lower() == "cl":
        cmd = [cc, "/nologo", "/std:c11", "/O2", f"/Fe:{out}", str(E06 / "harness.c")]
    else:
        cmd = [cc, "-O2", "-Wall", "-Wextra", "-o", str(out), str(E06 / "harness.c")]
    subprocess.run(cmd, check=True, capture_output=True, text=True)


def compile_library(cc: str, src: Path, out: Path) -> None:
    if os.name == "nt" and Path(cc).stem.lower() == "cl":
        obj = out.with_suffix(".obj")
        cmd = [cc, "/nologo", "/std:c11", "/O2", "/LD",
               f"/Fo:{obj}", f"/Fe:{out}", str(src)]
    elif sys.platform == "darwin":
        cmd = [cc, "-O2", "-dynamiclib", "-fPIC", "-o", str(out), str(src)]
    else:
        cmd = [cc, "-O2", "-shared", "-fPIC", "-o", str(out), str(src)]
    subprocess.run(cmd, check=True, capture_output=True, text=True)


def run_harness(harness: Path, edits: Path, manifest: Path, csv: Path) -> tuple[int, dict]:
    proc = subprocess.run(
        [str(harness), "run", str(edits), str(manifest), str(csv)],
        capture_output=True, text=True,
    )
    return proc.returncode, json.loads(proc.stdout.strip())


def main() -> int:
    cc = compiler()
    edits = edge_edits()
    with tempfile.TemporaryDirectory(prefix="e06-boundary-") as tmp:
        work = Path(tmp)
        harness = work / ("harness.exe" if os.name == "nt" else "harness")
        compile_harness(cc, harness)
        edits_path = work / "edits.txt"
        edits_path.write_text("\n".join(
            f"{len(ops)} " + " ".join(f"{op} 0x{imm:016x}" for op, imm in ops)
            for ops in edits
        ) + "\n")
        libraries = []
        for idx, ops in enumerate(edits):
            src = work / f"edit_{idx:03d}.c"
            lib = work / f"edit_{idx:03d}{lib_suffix()}"
            src.write_text(c_source(ops))
            compile_library(cc, src, lib)
            libraries.append(str(lib))
        manifest = work / "manifest.txt"
        manifest.write_text("\n".join(libraries) + "\n")
        code, result = run_harness(harness, edits_path, manifest, work / "out.csv")
        assert code == 0 and result["ok"], result
        assert result["patch_failures"] == 0, result
        assert result["patched_mismatch_inputs"] == 0, result
        assert result["fresh_oracle_mismatch_inputs"] == 0, result
        assert result["stale_detected_edits"] == len(edits), result

        swapped = libraries.copy()
        swapped[0], swapped[1] = swapped[1], swapped[0]
        swapped_manifest = work / "manifest-swapped.txt"
        swapped_manifest.write_text("\n".join(swapped) + "\n")
        bad_code, bad = run_harness(
            harness, edits_path, swapped_manifest, work / "bad.csv",
        )
        assert bad_code != 0 and not bad["ok"], bad
        assert bad["fresh_oracle_mismatch_inputs"] > 0, bad
        assert bad["patched_mismatch_inputs"] > 0, bad

    print(
        f"E06 boundary check passed: {len(edits)} edits, 0 mismatches, "
        f"{result['stale_detected_edits']}/{len(edits)} stale detections; "
        f"swapped-manifest control failed with "
        f"{bad['fresh_oracle_mismatch_inputs']} fresh/oracle and "
        f"{bad['patched_mismatch_inputs']} patched mismatches"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
