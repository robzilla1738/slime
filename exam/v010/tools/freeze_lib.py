#!/usr/bin/env python3
"""Shared freeze-manifest helpers for the Slime v0.1.0 final exam.

The freeze manifest is a plain JSON file (FREEZE.json) holding the SHA-256 of
every file in exam/v010 except the manifest itself, plus a root hash over the
sorted (digest, path) lines.  These helpers are deliberately dependency-free so
the independent reviewer can rerun them anywhere Python 3.9+ is installed.
"""
from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MANIFEST_NAME = "FREEZE.json"
EXCLUDED_PARTS = {"__pycache__", ".DS_Store"}
EXCLUDED_SUFFIXES = (".pyc", ".pyo")


def included(rel: Path) -> bool:
    if rel.as_posix() == MANIFEST_NAME:
        return False
    if any(part in EXCLUDED_PARTS for part in rel.parts):
        return False
    if rel.suffix in EXCLUDED_SUFFIXES:
        return False
    return True


def files_on_disk(root: Path = ROOT) -> list[Path]:
    return sorted(
        p.relative_to(root)
        for p in root.rglob("*")
        if p.is_file() and included(p.relative_to(root))
    )


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def tree_digests(root: Path = ROOT) -> dict[str, str]:
    return {p.as_posix(): sha256_file(root / p) for p in files_on_disk(root)}


def root_hash(digests: dict[str, str]) -> str:
    h = hashlib.sha256()
    for rel in sorted(digests):
        h.update(f"{digests[rel]}  {rel}\n".encode("utf-8"))
    return h.hexdigest()


def challenge_dir() -> Path:
    value = os.environ.get("SLIME_EXAM_PRIVATE")
    if not value:
        raise ValueError("SLIME_EXAM_PRIVATE must point to the sealed grading bundle")
    path = Path(value).resolve()
    if not path.is_dir() or ROOT.parents[1] in (path, *path.parents):
        raise ValueError("expected a grading bundle outside the public checkout")
    return path


def challenge_manifest(path: Path) -> dict:
    files = tree_digests(path)
    if "cases.json" not in files or "__init__.py" not in files:
        raise ValueError("incomplete sealed grading bundle")
    return {
        "schema": "slime-exam-challenge-v1",
        "file_count": len(files),
        "root_sha256": root_hash(files),
    }


def verify_challenge() -> Path:
    path = challenge_dir()
    commitment = json.loads((ROOT / "CHALLENGE.json").read_text(encoding="utf-8"))
    if challenge_manifest(path) != commitment:
        raise ValueError("sealed grading bundle does not match CHALLENGE.json")
    return path


def verified_root() -> str:
    ok, errors = verify()
    if not ok:
        raise ValueError("\n".join(errors))
    verify_challenge()
    return json.loads((ROOT / MANIFEST_NAME).read_text(encoding="utf-8"))["root_sha256"]


def build_manifest(root: Path = ROOT, extra: dict | None = None) -> dict:
    digests = tree_digests(root)
    manifest = {
        "schema": "slime-final-exam-freeze-v1",
        "root_sha256": root_hash(digests),
        "file_count": len(digests),
        "files": digests,
    }
    if extra:
        manifest.update(extra)
    return manifest


def verify(root: Path = ROOT) -> tuple[bool, list[str]]:
    manifest_path = root / MANIFEST_NAME
    if not manifest_path.is_file():
        return False, [f"missing {MANIFEST_NAME}"]
    try:
        manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    except Exception as exc:  # noqa: BLE001 - report malformed manifests
        return False, [f"malformed {MANIFEST_NAME}: {exc}"]
    if manifest.get("schema") != "slime-final-exam-freeze-v1":
        return False, [f"unknown schema {manifest.get('schema')!r}"]
    recorded = manifest.get("files")
    if not isinstance(recorded, dict) or not recorded:
        return False, ["manifest has no files map"]
    actual = tree_digests(root)
    errors: list[str] = []
    for rel in sorted(set(recorded) - set(actual)):
        errors.append(f"missing frozen file: {rel}")
    for rel in sorted(set(actual) - set(recorded)):
        errors.append(f"unfrozen extra file: {rel}")
    for rel in sorted(set(recorded) & set(actual)):
        if recorded[rel] != actual[rel]:
            errors.append(
                f"modified frozen file: {rel} (frozen {recorded[rel][:12]}, now {actual[rel][:12]})"
            )
    if manifest.get("file_count") != len(recorded):
        errors.append("file_count does not match files map")
    want_root = root_hash(recorded)
    if manifest.get("root_sha256") != want_root:
        errors.append(
            f"root_sha256 mismatch (manifest {str(manifest.get('root_sha256'))[:12]}, computed {want_root[:12]})"
        )
    if actual and manifest.get("root_sha256") != root_hash(actual):
        errors.append("root_sha256 does not match files on disk")
    return not errors, errors


if __name__ == "__main__":
    ok, errs = verify(ROOT)
    if ok:
        m = json.loads((ROOT / MANIFEST_NAME).read_text(encoding="utf-8"))
        print(f"FROZEN OK root_sha256={m['root_sha256']} files={m['file_count']}")
    else:
        for e in errs:
            print(f"FAIL: {e}")
        raise SystemExit(1)
