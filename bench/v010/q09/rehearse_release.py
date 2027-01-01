#!/usr/bin/env python3
"""Local release rehearsal harness for Slime v0.1.0 order Q09.

Never tags, pushes, uploads, or publishes. Exercises version validation,
optional clean-room kit/toolchain packaging, dependency and license inventory,
CycloneDX SBOM generation, SHA256SUMS, ephemeral Ed25519 signing/verification,
negative tamper controls, two isolated offline installations, local staged
upgrade and rollback, and cross-directory reproducibility plus warm-cache timing.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import tomllib
from collections import Counter
from typing import Any


CONFORMANCE_EXAMPLES = [
    "examples/01_hello_math.slime",
    "examples/02_particle_arena.slime",
    "examples/03_audio_synth.slime",
]
WASM_REPRO_EXAMPLES = [
    "examples/01_hello_math.slime",
    "examples/05_web_physics_lib.slime",
]
SKIP_PKG_FIXTURE_SEG = "/tests/"


def sha256_file(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def run_cmd(
    cmd: list[str],
    *,
    cwd: pathlib.Path | None = None,
    env: dict[str, str] | None = None,
    check: bool = True,
) -> subprocess.CompletedProcess[str]:
    res = subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        env=env,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if check and res.returncode != 0:
        detail = (res.stderr or res.stdout).strip()
        raise RuntimeError(f"command failed ({res.returncode}): {' '.join(cmd)}\n{detail}")
    return res


def sanitize(text: str, replacements: list[tuple[pathlib.Path, str]]) -> str:
    out = text
    for path, token in replacements:
        for variant in {str(path), str(path.resolve())}:
            out = out.replace(variant, token)
    return out


def check_release_workflow(text: str) -> list[str]:
    """Verify release.yml only allows workflow_dispatch and gates draft creation per step."""
    errors: list[str] = []
    raw_lines = text.splitlines()
    lines = [ln.split("#", 1)[0].rstrip() for ln in raw_lines]

    in_on = False
    has_on = False
    has_dispatch = False
    has_rehearsal_bool = False
    has_rehearsal_default_true = False
    in_rehearsal_input = False
    for ln in lines:
        if not ln.strip():
            continue
        indent = len(ln) - len(ln.lstrip(" "))
        stripped = ln.strip()
        if indent == 0:
            if stripped == "on:":
                has_on = True
                in_on = True
            elif stripped.startswith("on:"):
                has_on = True
                in_on = False
                errors.append(f"release.yml inline `on:` trigger forbidden: {stripped}")
            else:
                in_on = False
            in_rehearsal_input = False
            continue
        if in_on:
            if indent == 2 and ":" in stripped:
                key = stripped.split(":", 1)[0].strip()
                if key == "workflow_dispatch":
                    has_dispatch = True
                    val = stripped.split(":", 1)[1].strip()
                    if val:
                        errors.append(f"release.yml unexpected inline workflow_dispatch value: {val}")
                else:
                    errors.append(f"release.yml forbids automatic trigger `{key}:`")
            if indent == 6 and stripped == "rehearsal:":
                in_rehearsal_input = True
            elif indent <= 6 and stripped != "rehearsal:":
                in_rehearsal_input = False
            if in_rehearsal_input and indent == 8:
                if stripped == "type: boolean":
                    has_rehearsal_bool = True
                if stripped == "default: true":
                    has_rehearsal_default_true = True

    if not has_on or not has_dispatch:
        errors.append("release.yml missing `workflow_dispatch:` trigger")
    if not has_rehearsal_bool:
        errors.append("release.yml `workflow_dispatch.inputs.rehearsal` must declare `type: boolean`")
    if not has_rehearsal_default_true:
        errors.append("release.yml `workflow_dispatch.inputs.rehearsal` must default to true")

    # Split YAML step blocks (indent 6 `- `) and inspect every step invoking `gh release`.
    steps: list[list[str]] = []
    current_step: list[str] | None = None
    in_steps = False
    steps_indent = 0
    for ln in raw_lines:
        stripped = ln.strip()
        if not stripped or stripped.startswith("#"):
            if current_step is not None:
                current_step.append(ln)
            continue
        indent = len(ln) - len(ln.lstrip(" "))
        if stripped == "steps:":
            in_steps = True
            steps_indent = indent
            current_step = None
            continue
        if in_steps:
            if indent <= steps_indent:
                in_steps = False
                current_step = None
            elif indent == steps_indent + 2 and stripped.startswith("- "):
                current_step = [ln]
                steps.append(current_step)
            elif current_step is not None:
                current_step.append(ln)

    release_steps = [
        "\n".join(step)
        for step in steps
        if "gh release create" in "\n".join(step) or "gh release upload" in "\n".join(step)
    ]
    if not release_steps:
        errors.append("release.yml missing draft `gh release` step")
    for idx, step_text in enumerate(release_steps, 1):
        has_gate = any(
            ln.strip() == "if: ${{ inputs.rehearsal == false }}"
            for ln in step_text.splitlines()
        )
        if not has_gate:
            errors.append(
                f"release.yml `gh release` step #{idx} must carry `if: ${{{{ inputs.rehearsal == false }}}}`"
            )
        if "gh release create" in step_text and "--draft" not in step_text:
            errors.append(f"release.yml `gh release create` step #{idx} must pass `--draft`")
        if 'is_draft" != "true"' not in step_text:
            errors.append(
                f"release.yml `gh release` step #{idx} must refuse to overwrite a non-draft published release"
            )
    return errors


def build_dependency_license_inventory(repo: pathlib.Path) -> dict[str, Any]:
    cargo_toml = tomllib.loads((repo / "Cargo.toml").read_text(encoding="utf-8"))
    version = str(cargo_toml["workspace"]["package"]["version"])

    meta_res = run_cmd(
        ["cargo", "metadata", "--locked", "--offline", "--format-version", "1"],
        cwd=repo,
    )
    meta = json.loads(meta_res.stdout)
    meta_by_nv: dict[tuple[str, str], dict[str, Any]] = {}
    for pkg in meta["packages"]:
        meta_by_nv[(pkg["name"], pkg["version"])] = pkg

    lock = tomllib.loads((repo / "Cargo.lock").read_text(encoding="utf-8"))
    rust_entries: list[dict[str, Any]] = []
    rust_licenses: Counter[str] = Counter()
    rust_missing_license = 0
    for pkg in sorted(lock.get("package", []), key=lambda p: (p["name"], p["version"])):
        name = str(pkg["name"])
        ver = str(pkg["version"])
        origin = "cargo" if pkg.get("source") else "workspace"
        mp = meta_by_nv.get((name, ver))
        lic = str(mp.get("license") or "") if mp else ""
        if not lic and mp and mp.get("license_file"):
            lic = f"LicenseRef:{mp['license_file']}"
        if not lic:
            rust_missing_license += 1
        rust_licenses[lic or "UNSPECIFIED"] += 1
        rust_entries.append({
            "name": name,
            "version": ver,
            "origin": origin,
            "license": lic or None,
            "checksum": pkg.get("checksum"),
        })

    slime_entries: list[dict[str, Any]] = []
    slime_licenses: Counter[str] = Counter()
    slime_missing_license = 0
    for manifest in sorted((repo / "packages").rglob("slime.toml")):
        rel = manifest.relative_to(repo).as_posix()
        if SKIP_PKG_FIXTURE_SEG in rel:
            continue
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        pkg = data.get("package", {})
        lic = str(pkg.get("license") or "")
        if not lic:
            slime_missing_license += 1
        slime_licenses[lic or "UNSPECIFIED"] += 1
        deps = sorted((data.get("dependencies") or {}).keys())
        slime_entries.append({
            "path": manifest.parent.relative_to(repo).as_posix(),
            "name": str(pkg.get("name", "")),
            "version": str(pkg.get("version", "")),
            "license": lic or None,
            "slime": str(pkg.get("slime", "")) or None,
            "dependencies": deps,
        })

    return {
        "schema_version": 1,
        "workspace_version": version,
        "rust_crates": {
            "count": len(rust_entries),
            "missing_license_count": rust_missing_license,
            "license_counts": dict(sorted(rust_licenses.items())),
            "packages": rust_entries,
        },
        "slime_packages": {
            "count": len(slime_entries),
            "missing_license_count": slime_missing_license,
            "license_counts": dict(sorted(slime_licenses.items())),
            "packages": slime_entries,
        },
    }


def write_sha256sums(directory: pathlib.Path, names: list[str]) -> pathlib.Path:
    lines = [f"{sha256_file(directory / name)}  {name}\n" for name in sorted(names)]
    out = directory / "SHA256SUMS"
    out.write_text("".join(lines), encoding="utf-8")
    return out


def verify_sha256sums(sha_file: pathlib.Path) -> list[str]:
    errors: list[str] = []
    base = sha_file.parent.resolve()
    for raw in sha_file.read_text(encoding="utf-8").splitlines():
        if not raw.strip():
            continue
        parts = raw.split(None, 1)
        if len(parts) != 2:
            errors.append(f"malformed checksum line: {raw!r}")
            continue
        expected = parts[0].lower()
        name = parts[1].removeprefix("*").removeprefix("./")
        if (
            not name
            or name.startswith(("/", "\\"))
            or "\\" in name
            or ":" in name
            or any(seg in ("", ".", "..") for seg in name.split("/"))
        ):
            errors.append(f"unsafe path in SHA256SUMS: {parts[1]!r}")
            continue
        target = base / name
        if target.is_symlink():
            errors.append(f"symlink rejected in SHA256SUMS: {name}")
            continue
        resolved = target.resolve()
        if not resolved.is_relative_to(base):
            errors.append(f"path escapes checksum directory: {name}")
            continue
        if not resolved.is_file():
            errors.append(f"missing file: {name}")
            continue
        actual = sha256_file(resolved)
        if actual != expected:
            errors.append(f"checksum mismatch for {name}: expected {expected}, got {actual}")
    return errors


def _flip_one_byte(path: pathlib.Path, offset: int | None = None) -> None:
    data = bytearray(path.read_bytes())
    if not data:
        raise ValueError(f"cannot tamper empty file: {path}")
    idx = len(data) // 2 if offset is None else offset
    data[idx] ^= 0x01
    path.write_bytes(data)


def exercise_signing_and_tamper_controls(
    repo: pathlib.Path,
    stage: pathlib.Path,
    tag: str,
    workflow_text: str,
    archive_name: str,
) -> dict[str, Any]:
    sign_py = repo / "tools/redteam/sign_release.py"
    manifest = stage / "release-manifest.json"
    sig = stage / "release-manifest.sig.json"

    with tempfile.TemporaryDirectory(prefix="slime-q09-ephemeral-key-") as key_dir:
        kd = pathlib.Path(key_dir)
        priv = kd / "ephemeral_ed25519.pem"
        run_cmd(["openssl", "genpkey", "-algorithm", "ED25519", "-out", str(priv)])
        os.chmod(priv, 0o600)
        run_cmd([
            sys.executable, "-B", str(sign_py), "sign",
            "--tag", tag,
            "--manifest", str(manifest),
            "--key", str(priv),
            "--out", str(sig),
        ])
        pubkey = json.loads(sig.read_text(encoding="utf-8"))["ed25519_pubkey"]
        ver = run_cmd([
            sys.executable, "-B", str(sign_py), "verify",
            "--tag", tag,
            "--manifest", str(manifest),
            "--sig", str(sig),
            "--pubkey", pubkey,
        ])

        # Negative control 1: 1-byte tampered archive rejected by SHA256SUMS.
        t1_dir = kd / "tamper_archive"
        t1_dir.mkdir()
        shutil.copy2(stage / archive_name, t1_dir / archive_name)
        shutil.copy2(stage / "SHA256SUMS", t1_dir / "SHA256SUMS")
        _flip_one_byte(t1_dir / archive_name)
        t1_errs = verify_sha256sums(t1_dir / "SHA256SUMS")
        archive_tamper_rejected = any(archive_name in e for e in t1_errs)

        # Negative control 2: 1-byte tampered manifest rejected by Ed25519 verify.
        t2_dir = kd / "tamper_manifest"
        t2_dir.mkdir()
        shutil.copy2(manifest, t2_dir / "release-manifest.json")
        shutil.copy2(sig, t2_dir / "release-manifest.sig.json")
        _flip_one_byte(t2_dir / "release-manifest.json", offset=10)
        t2_res = run_cmd([
            sys.executable, "-B", str(sign_py), "verify",
            "--tag", tag,
            "--manifest", str(t2_dir / "release-manifest.json"),
            "--sig", str(t2_dir / "release-manifest.sig.json"),
            "--pubkey", pubkey,
            "--skip-assets",
        ], check=False)
        manifest_tamper_rejected = t2_res.returncode != 0

    # Negative control 3: workflow with `push: tags:` rejected by workflow guard.
    tampered_wf = workflow_text.replace(
        "  workflow_dispatch:\n",
        "  push:\n    tags:\n      - 'v*'\n  workflow_dispatch:\n",
        1,
    )
    wf_errs = check_release_workflow(tampered_wf)
    workflow_tamper_rejected = any("push:" in e for e in wf_errs)

    leaked_keys = [
        p.relative_to(stage).as_posix()
        for p in stage.rglob("*")
        if p.is_file() and (p.suffix == ".pem" or "priv" in p.name.lower())
    ]

    return {
        "ephemeral_sign_verify_ok": ver.returncode == 0,
        "manifest_sha256": sha256_file(manifest),
        "ephemeral_pubkey_prefix": pubkey[:16],
        "private_key_deleted": not leaked_keys,
        "leaked_keys": leaked_keys,
        "negative_controls": {
            "tampered_archive_sha256_rejected": archive_tamper_rejected,
            "tampered_manifest_sig_rejected": manifest_tamper_rejected,
            "tampered_workflow_push_tags_rejected": workflow_tamper_rejected,
        },
    }


def _isolated_env(home: pathlib.Path, tmpdir: pathlib.Path, cache: pathlib.Path, epoch: int) -> dict[str, str]:
    env = os.environ.copy()
    for key in ("XDG_CACHE_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "SLIME_OFFLINE"):
        env.pop(key, None)
    env["HOME"] = str(home)
    env["TMPDIR"] = str(tmpdir)
    env["TMP"] = str(tmpdir)
    env["TEMP"] = str(tmpdir)
    env["SLIME_CACHE_DIR"] = str(cache)
    env["SOURCE_DATE_EPOCH"] = str(epoch)
    return env


def run_two_offline_installs(tarball: pathlib.Path, repo: pathlib.Path, epoch: int) -> dict[str, Any]:
    results: dict[str, Any] = {}
    with tempfile.TemporaryDirectory(prefix="slime-q09-installs-") as td:
        base = pathlib.Path(td)
        for label, folder in (("install_a", "alpha-station"), ("install_b", "beta-workstation")):
            inst = base / folder
            home = base / f"{folder}-home"
            tmp = base / f"{folder}-tmp"
            cache = base / f"{folder}-cache"
            for d in (inst, home, tmp, cache):
                d.mkdir(parents=True)
            with tarfile.open(tarball, "r:*") as tf:
                tf.extractall(inst, filter="data")
            roots = [p for p in inst.iterdir() if p.is_dir()]
            if len(roots) != 1:
                raise RuntimeError(f"expected single root in {tarball}, found {roots}")
            root = roots[0]
            sha_errs = verify_sha256sums(root / "SHA256SUMS")
            if sha_errs:
                raise RuntimeError(f"{label} SHA256SUMS failed: {sha_errs}")
            slime_bin = root / "bin/slime"
            env = _isolated_env(home, tmp, cache, epoch)
            ver = run_cmd([str(slime_bin), "--version"], cwd=inst, env=env).stdout.strip()
            ex_results: dict[str, Any] = {}
            work = base / f"{folder}-examples"
            work.mkdir()
            for rel in CONFORMANCE_EXAMPLES:
                src = work / pathlib.Path(rel).name
                shutil.copy2(repo / rel, src)
                t_res = run_cmd(
                    [str(slime_bin), "test", str(src), "--offline", "--no-record", "--json"],
                    cwd=work, env=env,
                )
                tdata = json.loads(t_res.stdout)
                ex_results[rel] = {
                    "passed": int(tdata["passed"]),
                    "failed": int(tdata["failed"]),
                }
            wasm_hashes: dict[str, str] = {}
            for rel in WASM_REPRO_EXAMPLES:
                src = work / pathlib.Path(rel).name
                if not src.exists():
                    shutil.copy2(repo / rel, src)
                out_dir = work / ("wasm-" + src.stem)
                run_cmd(
                    [str(slime_bin), "build", str(src), "--lib", "--release", "--target", "web", "--offline", "--out", str(out_dir)],
                    cwd=work, env=env,
                )
                wasm_file = out_dir / f"{src.stem}.wasm"
                wasm_hashes[rel] = sha256_file(wasm_file)
            results[label] = {
                "version": ver,
                "examples": ex_results,
                "wasm_sha256": wasm_hashes,
            }

    parity_examples = results["install_a"]["examples"] == results["install_b"]["examples"]
    parity_wasm = results["install_a"]["wasm_sha256"] == results["install_b"]["wasm_sha256"]
    return {
        "install_a": results["install_a"],
        "install_b": results["install_b"],
        "examples_match": parity_examples,
        "wasm_bytes_match": parity_wasm,
    }


def _snapshot_tree(root: pathlib.Path) -> dict[str, str]:
    return {
        p.relative_to(root).as_posix(): sha256_file(p)
        for p in sorted(root.rglob("*"))
        if p.is_file() and p.name != "slime.lock" and "target" not in p.parts and not p.name.startswith(".")
    }


def run_staged_upgrade_and_rollback(slime_bin: pathlib.Path, epoch: int) -> dict[str, Any]:
    with tempfile.TemporaryDirectory(prefix="slime-q09-upgrade-") as td:
        base = pathlib.Path(td)
        home = base / "home"
        tmp = base / "tmp"
        cache = base / "cache"
        for d in (home, tmp, cache):
            d.mkdir()
        env = _isolated_env(home, tmp, cache, epoch)

        dep_old = base / "dep_010"
        dep_new = base / "dep_011"
        consumer = base / "consumer"
        for d in (dep_old / "src", dep_new / "src", consumer / "src"):
            d.mkdir(parents=True)

        (dep_old / "slime.toml").write_text(
            '[package]\nname = "mathkit"\nversion = "0.1.0"\nedition = "0.5"\n\n[lib]\npath = "src/lib.slime"\n',
            encoding="utf-8",
        )
        (dep_old / "src/lib.slime").write_text(
            "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
            encoding="utf-8",
        )
        (dep_new / "slime.toml").write_text(
            '[package]\nname = "mathkit"\nversion = "0.1.1"\nedition = "0.5"\n\n[lib]\npath = "src/lib.slime"\n',
            encoding="utf-8",
        )
        (dep_new / "src/lib.slime").write_text(
            "pub fn add(a: i32, b: i32) -> i32 { a + b }\npub fn mul(a: i32, b: i32) -> i32 { a * b }\n",
            encoding="utf-8",
        )
        (consumer / "slime.toml").write_text(
            '[package]\nname = "app"\nversion = "0.1.0"\nedition = "0.5"\n\n[lib]\npath = "src/lib.slime"\n\n[dependencies]\nmathkit = { path = "../dep_010" }\n',
            encoding="utf-8",
        )
        (consumer / "src/lib.slime").write_text(
            'use mathkit.add;\npub fn total(x: i32) -> i32 { add(x, 2) }\ntest "total" { assert total(40) == 42 }\n',
            encoding="utf-8",
        )

        # Generate initial 0.1.0 lockfile offline, verify locked check & test.
        run_cmd(
            [str(slime_bin), "build", str(consumer), "--lib", "--target", "web", "--offline", "--out", str(base / "out_010")],
            cwd=base, env=env,
        )
        run_cmd([str(slime_bin), "check", str(consumer), "--offline", "--locked"], cwd=base, env=env)
        t0 = json.loads(run_cmd([str(slime_bin), "test", str(consumer), "--offline", "--no-record", "--json"], cwd=base, env=env).stdout)
        before_snap = _snapshot_tree(consumer)
        before_lock_sha = sha256_file(consumer / "slime.lock")

        # Plan + apply upgrade to 0.1.1.
        plan_res = run_cmd([
            str(slime_bin), "upgrade-diff", str(dep_old), str(dep_new),
            "--consumer", str(consumer), "--plan", "--json",
        ], cwd=base, env=env)
        apply_res = run_cmd([
            str(slime_bin), "upgrade-diff", str(dep_old), str(dep_new),
            "--consumer", str(consumer), "--apply", "--json",
        ], cwd=base, env=env)
        apply_json = json.loads(apply_res.stdout)
        proposal = apply_json.get("proposal") or {}
        if not proposal.get("applied"):
            raise RuntimeError(f"upgrade-diff --apply did not apply: proposal={proposal!r}")
        digest = proposal.get("restore")
        if not isinstance(digest, str) or not digest:
            raise RuntimeError(f"upgrade-diff --apply missing proposal.restore digest: proposal={proposal!r}")

        run_cmd([str(slime_bin), "check", str(consumer), "--offline", "--locked"], cwd=base, env=env)
        t1 = json.loads(run_cmd([str(slime_bin), "test", str(consumer), "--offline", "--no-record", "--json"], cwd=base, env=env).stdout)
        upgraded_manifest = (consumer / "slime.toml").read_text(encoding="utf-8")

        # Roll back to 0.1.0 using restore digest.
        restore_res = run_cmd([
            str(slime_bin), "upgrade-diff", str(consumer),
            "--restore", str(digest), "--json",
        ], cwd=base, env=env)
        run_cmd([str(slime_bin), "check", str(consumer), "--offline", "--locked"], cwd=base, env=env)
        t2 = json.loads(run_cmd([str(slime_bin), "test", str(consumer), "--offline", "--no-record", "--json"], cwd=base, env=env).stdout)
        after_snap = _snapshot_tree(consumer)
        after_lock_sha = sha256_file(consumer / "slime.lock")

        return {
            "v010_test_passed": int(t0["passed"]),
            "plan_exit": plan_res.returncode,
            "upgraded_to_011": "dep_011" in upgraded_manifest,
            "v011_test_passed": int(t1["passed"]),
            "restore_exit": restore_res.returncode,
            "restore_digest_prefix": str(digest)[:16],
            "rollback_files_exact_match": before_snap == after_snap,
            "rollback_lock_exact_match": before_lock_sha == after_lock_sha,
            "rollback_test_passed": int(t2["passed"]),
        }


def run_reproducibility_and_warm_cache(slime_bin: pathlib.Path, repo: pathlib.Path, epoch: int) -> dict[str, Any]:
    bg_py = repo / "tools/dist/build_graph.py"
    with tempfile.TemporaryDirectory(prefix="slime-q09-repro-") as td:
        base = pathlib.Path(td)
        cache = base / "shared-cache"
        cache.mkdir()

        roots: list[pathlib.Path] = []
        for name in ("root_alpha", "root_beta_long_dir", "root_gamma_warm"):
            r = base / name
            (r / "examples").mkdir(parents=True)
            for rel in WASM_REPRO_EXAMPLES:
                shutil.copy2(repo / rel, r / rel)
            (r / "hello_exe.slime").write_text("fn main() -> i32 { 42 }\n", encoding="utf-8")
            roots.append(r)

        graph = {
            "schema_version": 1,
            "workspace_name": "slime_q09_rehearsal",
            "features": {
                "math": {"enables": []},
                "web": {"enables": ["math"]},
            },
            "nodes": [
                {
                    "id": "hello_math",
                    "kind": "package",
                    "rel_path": "examples/01_hello_math.slime",
                    "input_sha256": sha256_file(repo / "examples/01_hello_math.slime"),
                    "link_mode": "dynamic",
                    "targets": ["linux-x86_64-gnu", "macos-arm64"],
                    "enabled_features": ["math"],
                    "deps": [],
                },
                {
                    "id": "web_physics",
                    "kind": "package",
                    "rel_path": "examples/05_web_physics_lib.slime",
                    "input_sha256": sha256_file(repo / "examples/05_web_physics_lib.slime"),
                    "link_mode": "static",
                    "targets": ["wasm32-browser"],
                    "enabled_features": ["web"],
                    "deps": ["hello_math"],
                },
            ],
        }
        graph_file = base / "graph.json"
        graph_file.write_text(json.dumps(graph, indent=2), encoding="utf-8")
        run_cmd([sys.executable, "-B", str(bg_py), "validate", str(graph_file)])
        cmp_res = json.loads(run_cmd([
            sys.executable, "-B", str(bg_py), "compare-roots",
            str(roots[0]), str(roots[1]), "--rel", "examples",
        ]).stdout)

        wasm_by_root: dict[str, dict[str, str]] = {}
        native_by_root: dict[str, str] = {}
        timings_s: dict[str, float] = {}
        for idx, r in enumerate(roots):
            home = base / f"home-{idx}"
            tmp = base / f"tmp-{idx}"
            home.mkdir()
            tmp.mkdir()
            env = _isolated_env(home, tmp, cache, epoch)
            t0 = time.perf_counter()
            hashes: dict[str, str] = {}
            for rel in WASM_REPRO_EXAMPLES:
                src = r / rel
                out_dir = r / ("out-" + src.stem)
                run_cmd(
                    [str(slime_bin), "build", str(src), "--lib", "--release", "--target", "web", "--offline", "--out", str(out_dir)],
                    cwd=r, env=env,
                )
                hashes[rel] = sha256_file(out_dir / f"{src.stem}.wasm")
            exe_out = r / "out-exe"
            run_cmd(
                [str(slime_bin), "build", str(r / "hello_exe.slime"), "--release", "--target", "native", "--offline", "--out", str(exe_out)],
                cwd=r, env=env,
            )
            timings_s[r.name] = round(time.perf_counter() - t0, 3)
            wasm_by_root[r.name] = hashes
            native_by_root[r.name] = sha256_file(exe_out / "hello_exe")

        wasm_all_match = (
            wasm_by_root["root_alpha"] == wasm_by_root["root_beta_long_dir"] == wasm_by_root["root_gamma_warm"]
        )
        native_all_match = len(set(native_by_root.values())) == 1
        warm_s = timings_s["root_gamma_warm"]
        return {
            "build_graph_compare_roots_ok": bool(cmp_res["ok"]),
            "source_date_epoch": epoch,
            "wasm_sha256": wasm_by_root["root_alpha"],
            "wasm_all_three_roots_match": wasm_all_match,
            "native_sha256_match": native_all_match,
            "native_sha256_by_root": native_by_root,
            "timings_seconds": timings_s,
            "warm_cache_under_5s": warm_s < 5.0,
        }


def _verify_reused_toolchain_archive(tarball: pathlib.Path, epoch: int) -> bool:
    """Verify an externally supplied toolchain archive inside an isolated directory."""
    with tempfile.TemporaryDirectory(prefix="slime-q09-tc-verify-") as td:
        base = pathlib.Path(td)
        inst = base / "inst"
        home = base / "home"
        tmp = base / "tmp"
        cache = base / "cache"
        for d in (inst, home, tmp, cache):
            d.mkdir(parents=True)
        with tarfile.open(tarball, "r:*") as tf:
            tf.extractall(inst, filter="data")
        roots = [p for p in inst.iterdir() if p.is_dir()]
        if len(roots) != 1:
            return False
        root = roots[0]
        if verify_sha256sums(root / "SHA256SUMS"):
            return False
        env = _isolated_env(home, tmp, cache, epoch)
        res = run_cmd([str(root / "bin/slime"), "--version"], cwd=inst, env=env, check=False)
        return res.returncode == 0 and res.stdout.strip().startswith("slime ")


def evaluate_rehearsal_ok(report: dict[str, Any], *, run_kit: bool) -> bool:
    """Strict pass predicate across every required local Q09 rehearsal check."""
    neg = report["signing"]["negative_controls"]
    up = report["upgrade_rollback"]
    inst = report["offline_installs"]
    examples_ok = True
    for label in ("install_a", "install_b"):
        exs = inst[label]["examples"]
        if not exs or any(v["failed"] != 0 or v["passed"] < 1 for v in exs.values()):
            examples_ok = False
    repro = report["reproducibility"]
    return bool(
        report["workflow_check"]["ok"]
        and report["version_check"]["ok"]
        and report["packaging"]["toolchain_isolated_verify_ok"]
        and (not run_kit or bool(report["packaging"]["sdk_kit"]))
        and report["signing"]["ephemeral_sign_verify_ok"]
        and report["signing"]["private_key_deleted"]
        and all(neg.values())
        and examples_ok
        and inst["examples_match"]
        and inst["wasm_bytes_match"]
        and up["plan_exit"] == 0
        and up["restore_exit"] == 0
        and up["upgraded_to_011"]
        and up["v010_test_passed"] >= 1
        and up["v011_test_passed"] >= 1
        and up["rollback_test_passed"] >= 1
        and up["rollback_files_exact_match"]
        and up["rollback_lock_exact_match"]
        and repro["build_graph_compare_roots_ok"]
        and repro["wasm_all_three_roots_match"]
        and repro["native_sha256_match"]
        and repro["warm_cache_under_5s"]
    )


def run_rehearsal(args: argparse.Namespace) -> tuple[dict[str, Any], int]:
    repo = args.repo.resolve(strict=True)
    slime_bin = args.slime.resolve(strict=True)
    out_dir = args.out_dir.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    replacements = [(repo, "<repo>"), (out_dir, "<stage>"), (pathlib.Path.home(), "<home>")]

    rev = run_cmd(["git", "-C", str(repo), "rev-parse", "HEAD"]).stdout.strip()
    epoch = int(run_cmd(["git", "-C", str(repo), "show", "-s", "--format=%ct", "HEAD"]).stdout.strip())
    cargo_ver = tomllib.loads((repo / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    tag = args.tag or f"v{cargo_ver}-rehearsal"

    report: dict[str, Any] = {
        "schema_version": 1,
        "revision": rev,
        "source_date_epoch": epoch,
        "cargo_version": cargo_ver,
        "candidate_tag": tag,
        "host": f"{platform.system()} {platform.machine()}",
        "publication_authorized": False,
        "workflow_check": {},
        "version_check": {},
        "packaging": {},
        "inventory": {},
        "signing": {},
        "offline_installs": {},
        "upgrade_rollback": {},
        "reproducibility": {},
    }

    wf_text = (repo / ".github/workflows/release.yml").read_text(encoding="utf-8")
    wf_errs = check_release_workflow(wf_text)
    report["workflow_check"] = {"ok": not wf_errs, "errors": wf_errs}
    if wf_errs:
        return report, 1

    vc = run_cmd([sys.executable, "-B", str(repo / "tools/dist/check-version.py"), str(slime_bin)], cwd=repo)
    report["version_check"] = {"ok": vc.returncode == 0, "output": vc.stdout.strip()}

    stage = out_dir / "release-assets"
    if stage.exists():
        shutil.rmtree(stage)
    stage.mkdir(parents=True)

    # Package immutable toolchain archive (or reuse verified archive built in same rehearsal).
    if args.toolchain_archive:
        tc_archive = args.toolchain_archive.resolve(strict=True)
        tc_sha = pathlib.Path(f"{tc_archive}.sha256")
        if not tc_sha.is_file():
            raise FileNotFoundError(f"missing checksum sidecar: {tc_sha}")
        expected_sha = tc_sha.read_text(encoding="utf-8").split()[0].lower()
        actual_sha = sha256_file(tc_archive)
        if actual_sha != expected_sha:
            raise RuntimeError(f"toolchain archive checksum mismatch: expected {expected_sha}, got {actual_sha}")
        shutil.copy2(tc_archive, stage / tc_archive.name)
        shutil.copy2(tc_sha, stage / tc_sha.name)
        tc_iso_ok = _verify_reused_toolchain_archive(tc_archive, epoch)
        tc_iso_mode = "reused_archive_verify"
    else:
        tc_out = out_dir / "toolchain"
        if tc_out.exists():
            shutil.rmtree(tc_out)
        tc_env = os.environ.copy()
        tc_env["SLIME_DIST_OUT"] = str(tc_out)
        tc_res = run_cmd(["bash", str(repo / "tools/dist/package_toolchain.sh"), "--verify"], cwd=repo, env=tc_env)
        tc_archives = sorted(tc_out.glob("slime-*.tar.gz"))
        if len(tc_archives) != 1:
            raise RuntimeError(f"expected 1 toolchain archive in {tc_out}, found {tc_archives}")
        tc_archive = tc_archives[0]
        shutil.copy2(tc_archive, stage / tc_archive.name)
        shutil.copy2(tc_out / f"{tc_archive.name}.sha256", stage / f"{tc_archive.name}.sha256")
        tc_iso_ok = "ISOLATED_VERIFY: PASS" in tc_res.stdout
        tc_iso_mode = "package_toolchain --verify"
    asset_names = [tc_archive.name]

    kit_info: dict[str, Any] | None = None
    if args.run_kit:
        dirty = run_cmd(["git", "-C", str(repo), "diff", "--quiet", "HEAD", "--"], check=False).returncode != 0
        if dirty:
            raise RuntimeError("package-kit.sh requires a clean HEAD; commit changes before running --run-kit")
        dist_dir = repo / "dist"
        existed_before = dist_dir.exists()
        try:
            kit_res = run_cmd(["bash", str(repo / "tools/dist/package-kit.sh")], cwd=repo)
            kit_path = pathlib.Path(kit_res.stdout.strip().splitlines()[-1])
            chk_res = run_cmd([sys.executable, "-B", str(repo / "bench/v06/w8/check-kit.py"), str(kit_path)], cwd=repo)
            kit_info = json.loads(chk_res.stdout.strip())
            shutil.copy2(kit_path, stage / kit_path.name)
            shutil.copy2(pathlib.Path(f"{kit_path}.sha256"), stage / f"{kit_path.name}.sha256")
            asset_names.append(kit_path.name)
        finally:
            if not existed_before and dist_dir.exists():
                shutil.rmtree(dist_dir)

    report["packaging"] = {
        "toolchain_archive": tc_archive.name,
        "toolchain_bytes": tc_archive.stat().st_size,
        "toolchain_sha256": sha256_file(tc_archive),
        "toolchain_isolated_verify_ok": tc_iso_ok,
        "toolchain_isolated_verify_mode": tc_iso_mode,
        "sdk_kit": kit_info,
    }

    # Copy installer scripts.
    for inst in ("install.sh", "install.ps1"):
        shutil.copy2(repo / "tools/dist" / inst, stage / inst)
        asset_names.append(inst)

    # Dependency & license inventory + CycloneDX SBOM + SHA256SUMS + manifest.
    inv = build_dependency_license_inventory(repo)
    inv_path = stage / "dependency-license-inventory.json"
    inv_path.write_text(json.dumps(inv, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    asset_names.append(inv_path.name)
    report["inventory"] = {
        "rust_crates": inv["rust_crates"]["count"],
        "rust_missing_licenses": inv["rust_crates"]["missing_license_count"],
        "slime_packages": inv["slime_packages"]["count"],
        "slime_missing_licenses": inv["slime_packages"]["missing_license_count"],
        "inventory_sha256": sha256_file(inv_path),
    }

    sbom_path = stage / "slime-sbom.cdx.json"
    sbom_cmd = [sys.executable, "-B", str(repo / "tools/redteam/sbom.py"), "--repo", str(repo), "--out", str(sbom_path)]
    for name in sorted(n for n in asset_names if n.endswith((".tar.gz", ".tar.xz"))):
        sbom_cmd.extend(["--artifact", str(stage / name)])
    run_cmd(sbom_cmd, cwd=repo)
    asset_names.append(sbom_path.name)

    sha_path = write_sha256sums(stage, asset_names)
    if verify_sha256sums(sha_path):
        raise RuntimeError(f"SHA256SUMS self-check failed: {verify_sha256sums(sha_path)}")
    manifest_path = stage / "release-manifest.json"
    run_cmd([
        sys.executable, "-B", str(repo / "tools/redteam/sign_release.py"), "manifest",
        "--tag", tag,
        "--out", str(manifest_path),
        *[str(stage / n) for n in sorted([*asset_names, sha_path.name])],
    ], cwd=repo)

    report["signing"] = exercise_signing_and_tamper_controls(repo, stage, tag, wf_text, tc_archive.name)
    report["offline_installs"] = run_two_offline_installs(tc_archive, repo, epoch)
    report["upgrade_rollback"] = run_staged_upgrade_and_rollback(slime_bin, epoch)
    report["reproducibility"] = run_reproducibility_and_warm_cache(slime_bin, repo, epoch)

    ok = evaluate_rehearsal_ok(report, run_kit=args.run_kit)
    report["all_required_checks_ok"] = ok
    rendered = sanitize(json.dumps(report, indent=2, sort_keys=True) + "\n", replacements)
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(rendered, encoding="utf-8")
    print(rendered, end="")
    return report, (0 if ok else 1)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[3])
    parser.add_argument("--slime", type=pathlib.Path, required=True)
    parser.add_argument("--out-dir", type=pathlib.Path, required=True)
    parser.add_argument("--tag", default=None)
    parser.add_argument("--toolchain-archive", type=pathlib.Path, help="Reuse an already-verified toolchain .tar.gz with sibling .sha256")
    parser.add_argument("--run-kit", action="store_true", help="Also build and check the compact SDK kit (.tar.xz)")
    parser.add_argument("--json-out", type=pathlib.Path)
    args = parser.parse_args(argv)
    _, code = run_rehearsal(args)
    return code


if __name__ == "__main__":
    raise SystemExit(main())
