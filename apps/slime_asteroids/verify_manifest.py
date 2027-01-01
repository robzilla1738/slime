#!/usr/bin/env python3
"""First-run download manifest generator and fail-closed SHA-256 verifier for apps/slime_asteroids.

Uses only the Python 3.9+ standard library and conforms to the `first_run_downloads`
schema consumed by `slime size --attribution --manifest <file>` (`tools/size_attribution.py`).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import stat
from pathlib import Path, PurePosixPath
import subprocess
import sys
import tempfile
from typing import Any

SCHEMA = "slime.first_run_manifest.v1"
APP_NAME = "slime_asteroids"
MEDIA_TYPES = {
    ".json": "application/json",
    ".wasm": "application/wasm",
    ".wgsl": "text/wgsl",
    ".png": "image/png",
    ".ogg": "audio/ogg",
}


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def _reject_constant(val: str) -> Any:
    raise ValueError(f"non-standard JSON constant not allowed: {val}")


def _unique_object(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for k, v in pairs:
        if k in out:
            raise ValueError(f"duplicate JSON key: {k!r}")
        out[k] = v
    return out


def _is_strict_nonneg_int(val: Any) -> bool:
    return isinstance(val, int) and not isinstance(val, bool) and val >= 0


def _validate_rel_path(rel: str) -> PurePosixPath:
    if not isinstance(rel, str) or not rel or rel.startswith("/") or "\\" in rel or "\x00" in rel:
        raise ValueError(f"invalid relative asset path: {rel!r}")
    p = PurePosixPath(rel)
    if p.is_absolute() or any(part in ("", ".", "..") for part in p.parts):
        raise ValueError(f"unsafe relative asset path: {rel!r}")
    if p.parts[0] != "assets":
        raise ValueError(f"asset path must live under assets/: {rel!r}")
    return p


def build_manifest(app_dir: Path, *, source: str = "first_run_cdn") -> dict[str, Any]:
    assets_dir = app_dir / "assets"
    if not assets_dir.is_dir() or assets_dir.is_symlink():
        raise ValueError(f"missing or symlinked assets directory: {assets_dir}")
    downloads: list[dict[str, Any]] = []
    for path in sorted(p for p in assets_dir.rglob("*") if p.is_file() or p.is_symlink()):
        st = path.lstat()
        if stat.S_ISLNK(st.st_mode) or not stat.S_ISREG(st.st_mode):
            raise ValueError(f"asset must be a regular non-symlink file: {path}")
        rel = path.relative_to(app_dir).as_posix()
        downloads.append(
            {
                "name": path.name,
                "path": rel,
                "bytes": st.st_size,
                "sha256": sha256_file(path),
                "source": source,
                "required": True,
                "media_type": MEDIA_TYPES.get(path.suffix, "application/octet-stream"),
            }
        )
    return {
        "schema": SCHEMA,
        "app": APP_NAME,
        "total_download_bytes": sum(d["bytes"] for d in downloads),
        "first_run_downloads": downloads,
    }


def verify_manifest(app_dir: Path, manifest_path: Path) -> dict[str, Any]:
    mst = manifest_path.lstat()
    if stat.S_ISLNK(mst.st_mode) or not stat.S_ISREG(mst.st_mode):
        raise ValueError(f"manifest must be a regular non-symlink file: {manifest_path}")
    manifest = json.loads(
        manifest_path.read_text(encoding="utf-8"),
        object_pairs_hook=_unique_object,
        parse_constant=_reject_constant,
    )
    if manifest.get("schema") != SCHEMA:
        raise ValueError(f"unexpected manifest schema: {manifest.get('schema')!r}")
    if manifest.get("app") != APP_NAME:
        raise ValueError(f"unexpected manifest app: {manifest.get('app')!r}")
    total = manifest.get("total_download_bytes")
    if not _is_strict_nonneg_int(total):
        raise ValueError(f"invalid total_download_bytes: {total!r}")
    items = manifest.get("first_run_downloads")
    if not isinstance(items, list) or not items:
        raise ValueError("first_run_downloads must be a non-empty array")

    root = app_dir.resolve()
    assets_dir = app_dir / "assets"
    if not assets_dir.is_dir() or assets_dir.is_symlink():
        raise ValueError(f"missing or symlinked assets directory: {assets_dir}")

    seen_paths: set[str] = set()
    byte_sum = 0
    for idx, item in enumerate(items):
        if not isinstance(item, dict):
            raise ValueError(f"first_run_downloads[{idx}] must be an object")
        name = item.get("name")
        if not isinstance(name, str) or not name:
            raise ValueError(f"first_run_downloads[{idx}] missing name")
        rel = _validate_rel_path(item.get("path", "")).as_posix()
        if rel in seen_paths:
            raise ValueError(f"duplicate manifest path: {rel}")
        seen_paths.add(rel)
        size = item.get("bytes")
        if not _is_strict_nonneg_int(size):
            raise ValueError(f"download {name!r} has invalid bytes: {size!r}")
        want_sha = item.get("sha256")
        if not isinstance(want_sha, str) or len(want_sha) != 64 or any(c not in "0123456789abcdef" for c in want_sha):
            raise ValueError(f"download {name!r} has invalid sha256: {want_sha!r}")
        if not isinstance(item.get("source"), str) or not item["source"]:
            raise ValueError(f"download {name!r} missing source")
        if not isinstance(item.get("required"), bool):
            raise ValueError(f"download {name!r} missing boolean required")

        target = app_dir / rel
        if not target.exists() and not target.is_symlink():
            raise ValueError(f"missing asset file: {rel}")
        st = target.lstat()
        if stat.S_ISLNK(st.st_mode) or not stat.S_ISREG(st.st_mode):
            raise ValueError(f"asset must be a regular non-symlink file: {rel}")
        resolved = target.resolve()
        if root not in resolved.parents:
            raise ValueError(f"asset escapes app directory: {rel}")
        if st.st_size != size:
            raise ValueError(f"byte size mismatch for {rel}: got {st.st_size}, want {size}")
        got_sha = sha256_file(target)
        if got_sha != want_sha:
            raise ValueError(f"SHA-256 mismatch for {rel}: got {got_sha}, want {want_sha}")
        byte_sum += size

    if byte_sum != total:
        raise ValueError(f"total_download_bytes mismatch: {total} != sum({byte_sum})")

    actual_paths = set()
    for p in assets_dir.rglob("*"):
        if p.is_symlink() or p.is_file():
            actual_paths.add(p.relative_to(app_dir).as_posix())
    extra = sorted(actual_paths - seen_paths)
    if extra:
        raise ValueError(f"unmanifested files under assets/: {extra}")

    return {"ok": True, "app": APP_NAME, "asset_count": len(items), "total_download_bytes": byte_sum}


def verify_with_slime_size(slime_bin: Path, app_dir: Path, manifest_path: Path) -> dict[str, Any]:
    with tempfile.TemporaryDirectory(prefix="asteroids-b05-") as tmp:
        out_dir = Path(tmp) / "out"
        out_dir.mkdir()
        b = subprocess.run(
            [str(slime_bin), "build", str(app_dir / "main.slime"), "--release", "--target", "web", "--out", str(out_dir)],
            capture_output=True,
            text=True,
            check=False,
        )
        if b.returncode != 0:
            raise RuntimeError(f"slime build failed:\n{b.stderr}{b.stdout}")
        wasm = out_dir / "main.wasm"
        if not wasm.is_file():
            cands = list(out_dir.glob("*.wasm"))
            if not cands:
                raise RuntimeError(f"no .wasm produced in {out_dir}")
            wasm = cands[0]
        s = subprocess.run(
            [
                str(slime_bin),
                "size",
                str(wasm),
                "--attribution",
                "--target",
                "web",
                "--manifest",
                str(manifest_path),
                "--json",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        if s.returncode != 0:
            raise RuntimeError(f"slime size --manifest failed:\n{s.stderr}{s.stdout}")
        report = json.loads(s.stdout, parse_constant=_reject_constant)
        want = json.loads(manifest_path.read_text(encoding="utf-8"), parse_constant=_reject_constant)["total_download_bytes"]
        got = report.get("first_run_download_bytes")
        if got != want:
            raise RuntimeError(f"slime size reported first_run_download_bytes={got}, want {want}")
        return {"ok": True, "wasm_bytes": wasm.stat().st_size, "first_run_download_bytes": got}


def main() -> int:
    ap = argparse.ArgumentParser(description="Generate or verify apps/slime_asteroids first-run download manifest.")
    ap.add_argument("--app-dir", type=Path, default=Path(__file__).resolve().parent)
    ap.add_argument("--manifest", type=Path, default=None)
    ap.add_argument("--write", action="store_true", help="Regenerate manifest.download.json from assets/.")
    ap.add_argument("--slime", type=Path, default=None, help="Optionally verify via `slime size --attribution --manifest`.")
    args = ap.parse_args()
    app_dir = args.app_dir.resolve()
    manifest_path = (args.manifest or (app_dir / "manifest.download.json")).resolve()
    if args.write:
        manifest = build_manifest(app_dir)
        manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    res = verify_manifest(app_dir, manifest_path)
    if args.slime:
        res["slime_size"] = verify_with_slime_size(args.slime.resolve(), app_dir, manifest_path)
    print(json.dumps(res, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
