"""Build speed-lab workload binaries with exact provenance metadata."""
from __future__ import annotations

import datetime
import json
import os
import shutil
import subprocess
from pathlib import Path

from . import measure, oracle
from .manifest import load_manifest, resolve_source

SLIME_BUILD_TEMPLATE = [
    "slime",
    "build",
    "<staged-source>",
    "--target",
    "native",
    "--release",
    "--out",
    "<fresh-output-dir>",
]
RUST_BUILD_TEMPLATE = [
    "rustc",
    "--edition=2024",
    "-C",
    "opt-level=3",
    "-C",
    "overflow-checks=on",
    "-C",
    "debuginfo=0",
    "-C",
    "strip=symbols",
    "-o",
    "<binary>",
    "<staged-source>",
]


def canonical_json(obj) -> str:
    return json.dumps(obj, sort_keys=True, separators=(",", ":"), ensure_ascii=True)


def build_id_for(meta: dict) -> str:
    clean = {k: v for k, v in meta.items() if k != "build_id"}
    import hashlib

    return hashlib.sha256(canonical_json(clean).encode("utf-8")).hexdigest()


def _git_state(repo_root: Path) -> dict:
    def run(args):
        try:
            res = subprocess.run(
                ["git", "-C", str(repo_root), *args],
                capture_output=True,
                text=True,
                timeout=15,
                check=False,
            )
        except (OSError, subprocess.SubprocessError):
            return None
        return res.stdout if res.returncode == 0 else None

    rev = run(["rev-parse", "HEAD"])
    branch = run(["rev-parse", "--abbrev-ref", "HEAD"])
    status = run(["status", "--porcelain=v1", "-uall"])
    dirty_files = []
    if status:
        for line in status.splitlines():
            if line.strip():
                dirty_files.append(line[3:])
    return {
        "git_rev": rev.strip() if rev else None,
        "git_branch": branch.strip() if branch else None,
        "git_dirty": bool(dirty_files),
        "dirty_files": dirty_files[:50],
    }


def _compile_sample(argv, env, cwd, timeout):
    res = measure.run_process(argv, env=env, cwd=cwd, timeout=timeout)
    if res["timed_out"]:
        raise RuntimeError(f"build timed out: {' '.join(str(a) for a in argv[:2])}")
    if res["exit_code"] != 0:
        tail = (res["stderr"] or res["stdout"])[-1200:]
        raise RuntimeError(
            f"build failed (exit {res['exit_code']}): {' '.join(str(a) for a in argv[:2])}\n{tail}"
        )
    return {
        "wall_ns": res["wall_ns"],
        "user_ns": res["user_ns"],
        "sys_ns": res["sys_ns"],
        "cpu_ns": res["cpu_ns"],
        "instructions": res["instructions"],
        "cycles": res["cycles"],
        "energy_nj": res["energy_nj"],
        "peak_bytes": res["peak_bytes"],
    }


def _pick_artifact(out_dir: Path, source_stem: str) -> Path:
    candidates = [p for p in out_dir.iterdir() if p.is_file() and p.stat().st_mode & 0o111]
    named = [p for p in candidates if p.name == source_stem]
    if named:
        return named[0]
    if len(candidates) == 1:
        return candidates[0]
    raise RuntimeError(f"could not identify built executable in {out_dir.name}: {[p.name for p in candidates]}")


def _pinned_expected(lab_root: Path) -> dict:
    """Load pinned expected outputs; refuse missing, corrupt or stale pins."""
    path = Path(lab_root) / "expected.json"
    if not path.is_file():
        raise FileNotFoundError(f"pinned expected outputs missing: {path}")
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as exc:
        raise ValueError(f"pinned expected outputs are unreadable or invalid: {path}") from exc
    if not isinstance(data, dict) or data.get("oracle_sha256") != oracle.source_sha256():
        raise ValueError(
            f"pinned expected outputs are stale or do not match the oracle: {path}"
        )
    values = data.get("values")
    if not isinstance(values, dict):
        raise ValueError(f"pinned expected outputs lack a values table: {path}")
    return values


def build(
    lab_root: Path,
    *,
    role: str,
    slime_path: Path,
    workloads_dir: Path,
    out_dir: Path,
    oracle_cache: Path | None,
    overwrite: bool = False,
) -> dict:
    lab_root = Path(lab_root).resolve()
    manifest = load_manifest(lab_root)
    pinned = _pinned_expected(lab_root)
    limits = manifest["limits"]
    timeout = float(limits["timeout_seconds"]) * 4.0
    slime_path = Path(slime_path).resolve()
    if not slime_path.is_file():
        raise FileNotFoundError(f"slime compiler not found: {slime_path}")
    out_dir = Path(out_dir).resolve()
    if out_dir.exists() and any(out_dir.iterdir()):
        if not overwrite:
            raise FileExistsError(f"build output directory is not empty: {out_dir}")
        shutil.rmtree(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)
    (out_dir / "src").mkdir()
    (out_dir / "bin").mkdir()

    slime_identity = measure.tool_identity(slime_path)
    rustc = measure.which_or_raise("rustc")
    rustc_identity = {
        "sha256": measure.sha256_file(rustc),
        "bytes": rustc.stat().st_size,
        "version": measure._cmd_output([str(rustc), "--version"]) or "",
    }
    build_samples = int(manifest["compile"].get("build_samples", 3))
    if build_samples < 2:
        raise ValueError("compile.build_samples must be >= 2 so compile times have a range")

    workloads = {}
    for name, cfg in manifest["workloads"].items():
        entry = {"name": name}
        # Stage exact source bytes for both languages.
        slime_src = resolve_source(lab_root, workloads_dir, cfg["slime"])
        rust_src = resolve_source(lab_root, workloads_dir, cfg["rust"])
        staged_slime = out_dir / "src" / f"{name}.slime"
        staged_rust = out_dir / "src" / f"{name}.rs"
        shutil.copyfile(slime_src, staged_slime)
        shutil.copyfile(rust_src, staged_rust)
        entry["sources"] = {
            "slime": {
                "path": f"src/{name}.slime",
                "sha256": measure.sha256_file(staged_slime),
                "bytes": staged_slime.stat().st_size,
            },
            "rust": {
                "path": f"src/{name}.rs",
                "sha256": measure.sha256_file(staged_rust),
                "bytes": staged_rust.stat().st_size,
            },
        }

        # Slime native build: cold cache and a relative staged source path so
        # identical sources/compiler produce bit-identical binaries in any
        # build directory.  Fresh output directory per sample.
        slime_samples = []
        final_slime_bin = out_dir / "bin" / f"{name}.slime"
        for rep in range(build_samples):
            work_rel = f".tmp-slime-{name}-{rep}"
            work = out_dir / work_rel
            if work.exists():
                shutil.rmtree(work)
            try:
                (work / "out").mkdir(parents=True)
                (work / "cache").mkdir()
                env = os_environ_without_paths()
                env["SLIME_CACHE_DIR"] = str(work / "cache")
                argv = [
                    str(slime_path),
                    "build",
                    f"src/{name}.slime",
                    "--target",
                    "native",
                    "--release",
                    "--out",
                    f"{work_rel}/out",
                ]
                sample = _compile_sample(argv, env, out_dir, timeout)
                artifact = _pick_artifact(work / "out", staged_slime.stem)
                if rep == build_samples - 1:
                    shutil.copy2(artifact, final_slime_bin)
                slime_samples.append(sample)
            finally:
                shutil.rmtree(work, ignore_errors=True)
        final_slime_bin.chmod(0o755)
        entry["slime_binary"] = {
            "path": f"bin/{name}.slime",
            "sha256": measure.sha256_file(final_slime_bin),
            "bytes": final_slime_bin.stat().st_size,
        }
        entry["compile"] = {
            "slime": {
                "command_template": SLIME_BUILD_TEMPLATE,
                "samples": slime_samples,
            }
        }

        # Rust reference build with relative paths for determinism.
        rust_samples = []
        final_rust_bin = out_dir / "bin" / f"{name}.rust"
        for rep in range(build_samples):
            work_rel = f".tmp-rust-{name}-{rep}"
            work = out_dir / work_rel
            if work.exists():
                shutil.rmtree(work)
            try:
                work.mkdir(parents=True)
                out_bin = work / "binary"
                argv = [
                    str(rustc),
                    "--edition=2024",
                    "-C",
                    "opt-level=3",
                    "-C",
                    "overflow-checks=on",
                    "-C",
                    "debuginfo=0",
                    "-C",
                    "strip=symbols",
                    "-o",
                    f"{work_rel}/binary",
                    f"src/{name}.rs",
                ]
                sample = _compile_sample(argv, os_environ_without_paths(), out_dir, timeout)
                if rep == build_samples - 1:
                    shutil.copy2(out_bin, final_rust_bin)
                rust_samples.append(sample)
            finally:
                shutil.rmtree(work, ignore_errors=True)
        final_rust_bin.chmod(0o755)
        entry["rust_binary"] = {
            "path": f"bin/{name}.rust",
            "sha256": measure.sha256_file(final_rust_bin),
            "bytes": final_rust_bin.stat().st_size,
        }
        entry["compile"]["rust"] = {
            "command_template": RUST_BUILD_TEMPLATE,
            "samples": rust_samples,
        }

        # Independent expected outputs for every registered input size.
        sizes = [int(cfg["runtime_args"])] + [int(s) for s in cfg["growth_sizes"]]
        seen = sorted(set(sizes))
        expected = {}
        for n in seen:
            if name not in pinned or not isinstance(pinned[name], dict) or str(n) not in pinned[name]:
                raise ValueError(f"pinned expected outputs missing {name}@{n}")
            expected[str(n)] = str(pinned[name][str(n)])
        entry["expected_outputs"] = expected
        workloads[name] = entry

    expected_path = lab_root / "expected.json"
    expected_sha = (
        measure.sha256_file(expected_path) if expected_path.is_file() else None
    )
    meta = {
        "schema": "slime-speed-lab.build.v1",
        "role": role,
        "created_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "manifest_sha256": manifest["_manifest_sha256"],
        "oracle_sha256": oracle.source_sha256(),
        "expected_file_sha256": expected_sha,
        "host": measure.host_info(),
        "source_control": _git_state(lab_root),
        "compilers": {
            "slime": slime_identity,
            "rustc": rustc_identity,
        },
        "workloads": workloads,
    }
    meta["build_id"] = build_id_for(meta)
    (out_dir / "build.json").write_text(
        json.dumps(meta, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )
    return meta


def os_environ_without_paths() -> dict:
    """Environment for builds: stable locale/accounting, no path rewriting."""
    env = dict(os.environ)
    env["LC_ALL"] = "C"
    return env


def load_build(build_dir: Path, *, expected_role: str | None = None) -> tuple[dict, Path]:
    build_dir = Path(build_dir).resolve()
    path = build_dir / "build.json"
    if not path.is_file():
        raise FileNotFoundError(f"missing build metadata: {path}")
    meta = json.loads(path.read_text(encoding="utf-8"))
    if meta.get("schema") != "slime-speed-lab.build.v1":
        raise ValueError(f"unsupported build schema in {path}")
    if expected_role is not None and meta.get("role") != expected_role:
        raise ValueError(f"build role mismatch: expected {expected_role}, got {meta.get('role')}")
    if meta.get("build_id") != build_id_for(meta):
        raise ValueError(f"build metadata hash mismatch: {path}")
    for name, entry in meta["workloads"].items():
        for lang in ("slime", "rust"):
            src = entry["sources"][lang]
            src_path = build_dir / src["path"]
            if not src_path.is_file() or measure.sha256_file(src_path) != src["sha256"]:
                raise ValueError(f"staged source changed or missing: {name}.{lang}")
            bin_meta = entry[f"{lang}_binary"]
            bin_path = build_dir / bin_meta["path"]
            if not bin_path.is_file() or measure.sha256_file(bin_path) != bin_meta["sha256"]:
                raise ValueError(f"built binary changed or missing: {name}.{lang}")
    return meta, build_dir


def binary_path(build_dir: Path, meta: dict, workload: str, lang: str) -> Path:
    return build_dir / meta["workloads"][workload][f"{lang}_binary"]["path"]
