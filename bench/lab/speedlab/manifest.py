"""Manifest loading and validation for the speed lab."""
from __future__ import annotations

import hashlib
import tomllib
from pathlib import Path

from . import oracle


def sha256_bytes(raw: bytes) -> str:
    return hashlib.sha256(raw).hexdigest()


def load_manifest(lab_root: Path) -> dict:
    path = Path(lab_root) / "manifest.toml"
    raw = path.read_bytes()
    manifest = tomllib.loads(raw.decode("utf-8"))
    if manifest.get("version") != 1 or manifest.get("schema") != "slime-speed-lab.manifest.v1":
        raise ValueError("unsupported speed-lab manifest version/schema")
    limits = manifest.get("limits")
    if not isinstance(limits, dict):
        raise ValueError("manifest lacks [limits]")
    required_limits = (
        "runtime_regression_pct",
        "runtime_work_guard_pct",
        "runtime_cycles_guard_pct",
        "runtime_memory_guard_pct",
        "binary_growth_pct",
        "compile_growth_pct",
        "compile_growth_min_ms",
        "compile_work_guard_pct",
        "compiler_resident_bytes",
        "scaling_4x_max",
        "memory_scaling_4x_max",
        "timeout_seconds",
        "bootstrap_resamples",
    )
    for key in required_limits:
        if key not in limits:
            raise ValueError(f"manifest [limits] missing {key}")
    compile_cfg = manifest.get("compile")
    if not isinstance(compile_cfg, dict) or "probe" not in compile_cfg:
        raise ValueError("manifest lacks [compile].probe")
    workloads = manifest.get("workloads")
    if not isinstance(workloads, dict) or not workloads:
        raise ValueError("manifest has no workloads")
    for name, cfg in workloads.items():
        if name not in oracle.COMPUTE:
            raise ValueError(f"workload {name} has no independent oracle")
        for field in ("slime", "rust", "runtime_args", "growth_sizes", "growth_reps"):
            if field not in cfg:
                raise ValueError(f"workload {name} missing {field}")
        sizes = cfg["growth_sizes"]
        if len(sizes) < 2 or sorted(sizes) != list(sizes):
            raise ValueError(f"workload {name} growth_sizes must be >=2 ascending values")
        if int(cfg["growth_reps"]) < 1:
            raise ValueError(f"workload {name} growth_reps must be >=1")
        if int(cfg.get("runtime_blocks", 0)) < 1:
            raise ValueError(f"workload {name} runtime_blocks must be >=1")
    manifest["_lab_root"] = str(Path(lab_root).resolve())
    manifest["_manifest_sha256"] = sha256_bytes(raw)
    return manifest


def resolve_source(lab_root: Path, workloads_dir: Path, rel: str) -> Path:
    """Resolve a manifest source path inside the selected workloads tree."""
    base = Path(workloads_dir).resolve()
    # Manifest stores paths like "workloads/foo.slime"; the tree root replaces
    # the leading "workloads" folder when proving against staged mutants.
    rel_path = Path(rel)
    if rel_path.parts and rel_path.parts[0] == "workloads":
        rel_path = Path(*rel_path.parts[1:])
    candidate = (base / rel_path).resolve()
    if base not in candidate.parents and candidate != base:
        raise ValueError(f"workload path escapes workloads dir: {rel}")
    if not candidate.is_file():
        raise FileNotFoundError(f"workload source not found: {rel} (looked in {base})")
    return candidate


def compile_probe_path(lab_root: Path, workloads_dir: Path, manifest: dict) -> Path:
    return resolve_source(lab_root, workloads_dir, manifest["compile"]["probe"])
