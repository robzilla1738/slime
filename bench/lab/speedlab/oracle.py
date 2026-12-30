"""Independent Python oracle for the speed-lab workloads.

The programs under `workloads/` implement these recurrences in Slime and in
Rust.  This module is a third, independent implementation used to compute the
expected decimal output for each registered input size.  Results are cached by
(oracle source hash, workload, size) in a caller-supplied cache directory.
"""
from __future__ import annotations

import hashlib
import json
import os
import tempfile
from pathlib import Path

MASK32 = 0xFFFFFFFF


def _xorshift32(state: int) -> int:
    state = (state ^ ((state << 13) & MASK32)) & MASK32
    state = (state ^ (state >> 17)) & MASK32
    state = (state ^ ((state << 5) & MASK32)) & MASK32
    return state


def checksum_loop(n: int) -> int:
    mask = MASK32
    state = 2463534242
    acc = 0
    i = 0
    while i < n:
        state = (state ^ ((state << 13) & mask)) & mask
        state = (state ^ (state >> 17)) & mask
        state = (state ^ ((state << 5) & mask)) & mask
        acc = (acc * 31 + state) & mask
        i += 1
    return acc & 0x7FFFFFFF


def unique_filter(n: int) -> int:
    mask = MASK32
    state = 2463534242
    seen = set()
    inserted = 0
    acc = 0
    i = 0
    while i < n:
        r = 0
        while r < 400:
            state = (state ^ ((state << 13) & mask)) & mask
            state = (state ^ (state >> 17)) & mask
            state = (state ^ ((state << 5) & mask)) & mask
            r += 1
        if state not in seen:
            seen.add(state)
            inserted = (inserted + 1) & mask
            acc = (acc * 31 + state) & mask
        i += 1
    out = (inserted & 0xFFFF) ^ ((acc & 0x7FFF) << 16)
    return out


def sort_values(n: int) -> int:
    mask = MASK32
    state = 2463534242
    values = []
    for _ in range(n):
        state = (state ^ ((state << 13) & mask)) & mask
        state = (state ^ (state >> 17)) & mask
        state = (state ^ ((state << 5) & mask)) & mask
        values.append(state)
    values.sort()
    acc = 0
    for value in values:
        acc = (acc * 31 + value) & mask
    return acc & 0x7FFFFFFF


COMPUTE = {
    "checksum_loop": checksum_loop,
    "unique_filter": unique_filter,
    "sort_values": sort_values,
}


def source_sha256() -> str:
    return hashlib.sha256(Path(__file__).read_bytes()).hexdigest()


def expected(workload: str, n: int, cache_dir: Path | None = None) -> int:
    if workload not in COMPUTE:
        raise KeyError(f"no oracle registered for {workload}")
    digest = source_sha256()
    key = f"{digest[:16]}-{workload}-{n}"
    if cache_dir is not None:
        cache_dir = Path(cache_dir)
        cache_dir.mkdir(parents=True, exist_ok=True)
        path = cache_dir / f"{key}.json"
        if path.exists():
            record = json.loads(path.read_text())
            if record.get("oracle_sha256") == digest and record.get("workload") == workload:
                if record.get("n") == n:
                    return int(record["value"])
        value = COMPUTE[workload](n)
        payload = json.dumps(
            {"oracle_sha256": digest, "workload": workload, "n": n, "value": value},
            sort_keys=True,
        )
        fd, tmp = tempfile.mkstemp(dir=cache_dir, prefix=key, suffix=".tmp")
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as fh:
                fh.write(payload)
            os.replace(tmp, path)
        finally:
            if os.path.exists(tmp):
                os.unlink(tmp)
        return value
    return COMPUTE[workload](n)


def expected_line(workload: str, n: int, cache_dir: Path | None = None) -> str:
    return str(expected(workload, n, cache_dir))


def check_stdout(workload: str, n: int, stdout: str, cache_dir: Path | None = None) -> bool:
    return stdout.strip() == expected_line(workload, n, cache_dir)
