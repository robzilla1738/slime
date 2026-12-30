#!/usr/bin/env python3
"""Deterministic CycloneDX 1.5 JSON SBOM generator for Slime release candidates."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import pathlib
import subprocess
import sys
import tomllib

FIRST_PARTY_DIRS = [
    "runtime",
    "std",
    "apps/package_registry",
]
SKIP_DIR_NAMES = {".git", ".slime", "target", "__pycache__", "node_modules"}


def sha256_file(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def hash_dir_deterministic(root: pathlib.Path) -> tuple[str, int]:
    h = hashlib.sha256()
    count = 0
    files: list[pathlib.Path] = []
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames[:] = sorted(d for d in dirnames if d not in SKIP_DIR_NAMES)
        for name in sorted(filenames):
            if name.startswith("."):
                continue
            p = pathlib.Path(dirpath) / name
            if p.is_symlink() or not p.is_file():
                continue
            files.append(p)
    for p in sorted(files, key=lambda x: x.relative_to(root).as_posix()):
        rel = p.relative_to(root).as_posix()
        data = p.read_bytes()
        h.update(rel.encode("utf-8"))
        h.update(b"\0")
        h.update(str(len(data)).encode("ascii"))
        h.update(b"\0")
        h.update(data)
        h.update(b"\0")
        count += 1
    return h.hexdigest(), count


def git_commit(repo: pathlib.Path) -> str:
    try:
        out = subprocess.check_output(
            ["git", "-C", str(repo), "rev-parse", "HEAD"],
            text=True,
            stderr=subprocess.DEVNULL,
        ).strip()
        return out or "unknown"
    except (OSError, subprocess.CalledProcessError):
        return "unknown"


def workspace_version(repo: pathlib.Path) -> str:
    data = tomllib.loads((repo / "Cargo.toml").read_text(encoding="utf-8"))
    return str(data.get("workspace", {}).get("package", {}).get("version", "0.0.0"))


def build_sbom(repo: pathlib.Path, artifacts: list[pathlib.Path]) -> dict:
    version = workspace_version(repo)
    commit = git_commit(repo)
    components: list[dict] = []

    lock_path = repo / "Cargo.lock"
    if lock_path.is_file():
        lock = tomllib.loads(lock_path.read_text(encoding="utf-8"))
        pkgs = sorted(
            lock.get("package", []),
            key=lambda p: (str(p.get("name", "")), str(p.get("version", ""))),
        )
        for pkg in pkgs:
            name = str(pkg.get("name", ""))
            ver = str(pkg.get("version", ""))
            source = str(pkg.get("source", ""))
            entry: dict = {
                "type": "library",
                "name": name,
                "version": ver,
                "purl": f"pkg:cargo/{name}@{ver}",
                "scope": "required",
                "properties": [
                    {"name": "slime:origin", "value": "workspace" if not source else "cargo"}
                ],
            }
            checksum = pkg.get("checksum")
            if checksum:
                entry["hashes"] = [{"alg": "SHA-256", "content": str(checksum).lower()}]
            components.append(entry)

    for rel in FIRST_PARTY_DIRS:
        base = repo / rel
        if not base.is_dir():
            continue
        if rel == "runtime":
            sub_dirs = sorted(
                p for p in base.iterdir()
                if p.is_dir() and not p.name.startswith(".") and p.name not in SKIP_DIR_NAMES
            )
            for sd in sub_dirs:
                digest, fcount = hash_dir_deterministic(sd)
                components.append({
                    "type": "library",
                    "name": f"slime-runtime/{sd.name}",
                    "version": version,
                    "hashes": [{"alg": "SHA-256", "content": digest}],
                    "properties": [
                        {"name": "slime:origin", "value": "first-party-runtime"},
                        {"name": "slime:file_count", "value": str(fcount)},
                    ],
                })
        elif rel == "std":
            sub_dirs = sorted(
                p for p in base.iterdir()
                if p.is_dir() and not p.name.startswith(".") and p.name not in SKIP_DIR_NAMES
            )
            for sd in sub_dirs:
                digest, fcount = hash_dir_deterministic(sd)
                components.append({
                    "type": "library",
                    "name": f"slime-std/{sd.name}",
                    "version": version,
                    "hashes": [{"alg": "SHA-256", "content": digest}],
                    "properties": [
                        {"name": "slime:origin", "value": "first-party-std"},
                        {"name": "slime:file_count", "value": str(fcount)},
                    ],
                })
        else:
            digest, fcount = hash_dir_deterministic(base)
            components.append({
                "type": "application",
                "name": rel,
                "version": version,
                "hashes": [{"alg": "SHA-256", "content": digest}],
                "properties": [
                    {"name": "slime:origin", "value": "first-party-app"},
                    {"name": "slime:file_count", "value": str(fcount)},
                ],
            })

    artifact_entries = []
    for art in sorted(artifacts, key=lambda p: p.name):
        if not art.is_file():
            raise FileNotFoundError(f"artifact not found: {art}")
        artifact_entries.append({
            "name": art.name,
            "size_bytes": str(art.stat().st_size),
            "sha256": sha256_file(art),
        })

    props = [{"name": "slime:git_commit", "value": commit}]
    for item in artifact_entries:
        props.append({"name": f"slime:artifact:{item['name']}:sha256", "value": item["sha256"]})
        props.append({"name": f"slime:artifact:{item['name']}:bytes", "value": item["size_bytes"]})

    return {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "metadata": {
            "component": {
                "type": "application",
                "name": "slime",
                "version": version,
            },
            "properties": props,
        },
        "components": components,
    }


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", required=True, type=pathlib.Path)
    parser.add_argument("--out", required=True, type=pathlib.Path)
    parser.add_argument("--artifact", action="append", default=[], type=pathlib.Path)
    args = parser.parse_args(argv)

    sbom = build_sbom(args.repo.resolve(), args.artifact)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    text = json.dumps(sbom, indent=2, sort_keys=True) + "\n"
    args.out.write_text(text, encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
