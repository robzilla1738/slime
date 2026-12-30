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
    "native",
    "apps/package_registry",
]
SKIP_DIR_NAMES = {".git", ".slime", "target", "__pycache__", "node_modules"}


def sha256_file(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def hash_files_deterministic(root: pathlib.Path, files: list[pathlib.Path]) -> tuple[str, int]:
    h = hashlib.sha256()
    count = 0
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


def hash_dir_deterministic(root: pathlib.Path) -> tuple[str, int]:
    files: list[pathlib.Path] = []
    for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
        dp = pathlib.Path(dirpath)
        kept_dirs: list[str] = []
        for d in sorted(dirnames):
            if d in SKIP_DIR_NAMES:
                continue
            cand = dp / d
            if cand.is_symlink():
                raise ValueError(f"symlink directory rejected in SBOM scan: {cand}")
            kept_dirs.append(d)
        dirnames[:] = kept_dirs
        for name in sorted(filenames):
            p = dp / name
            if p.is_symlink():
                raise ValueError(f"symlink file rejected in SBOM scan: {p}")
            if not p.is_file():
                continue
            files.append(p)
    return hash_files_deterministic(root, files)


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
        if rel in ("runtime", "std", "native"):
            origin = f"first-party-{rel}"
            prefix = f"slime-{rel}"
            top_files: list[pathlib.Path] = []
            for entry in sorted(base.iterdir(), key=lambda p: p.name):
                if entry.name in SKIP_DIR_NAMES:
                    continue
                if entry.is_symlink():
                    raise ValueError(f"symlink rejected in SBOM scan: {entry}")
                if entry.is_dir():
                    digest, fcount = hash_dir_deterministic(entry)
                    components.append({
                        "type": "library",
                        "name": f"{prefix}/{entry.name}",
                        "version": version,
                        "hashes": [{"alg": "SHA-256", "content": digest}],
                        "properties": [
                            {"name": "slime:origin", "value": origin},
                            {"name": "slime:file_count", "value": str(fcount)},
                        ],
                    })
                elif entry.is_file():
                    top_files.append(entry)
            if top_files:
                digest, fcount = hash_files_deterministic(base, top_files)
                components.append({
                    "type": "library",
                    "name": f"{prefix}/_root",
                    "version": version,
                    "hashes": [{"alg": "SHA-256", "content": digest}],
                    "properties": [
                        {"name": "slime:origin", "value": origin},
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
