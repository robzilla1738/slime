"""Deterministic offline audit of Slime ecosystem packages under `packages/`.

Checks every real package (excluding fixture manifests under `/tests/`) for:
  - manifest metadata (`name`, `version`, `edition`, `license`, `slime` compat range)
  - README presence and dependency list
  - trust/FFI surface via `slime verify --json` (plus `trusted` self-test/obligation check)
  - grant-free classification (no manifest grants/capabilities, no `uses { ... }` effects,
    no `extern "c"`, no native `links`)
  - offline `slime check --offline`
  - offline `slime test --offline --no-record --json` (when tests exist)
  - offline import by a separate temporary consumer package via path dependency

No metadata is fabricated and no failing package is skipped silently.
"""

from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[3]
EFFECT_TOKENS = (
    "Fs", "Net", "Db", "Process", "Clock", "Stdio", "OsRng", "Env",
    "Http", "Ws", "Audio", "Gpu", "Console", "Desktop",
)
USES_RE = re.compile(r"\buses\s*\{([^}]*)\}")
PUB_ITEM_RE = re.compile(r"^\s*pub\s+(?:struct|enum|fn|trait|type|const)\s+([A-Za-z_][A-Za-z0-9_]*)", re.M)
PUB_USE_RE = re.compile(r"^\s*pub\s+use\s+[A-Za-z_][A-Za-z0-9_.]*\.?\{\s*([A-Za-z_][A-Za-z0-9_]*)", re.M)
TEST_BLOCK_RE = re.compile(r'^\s*test\s+"[^"]*"', re.M)
OBLIGATION_RE = re.compile(r"@slime-obligation\s*\(")
BLOCK_COMMENT_RE = re.compile(r"/\*.*?\*/", re.S)


def strip_line_comments(text: str) -> str:
    return "\n".join(line.split("//", 1)[0] for line in text.splitlines())


def _extract_manifest_grants(manifest: dict[str, Any], pkg: dict[str, Any]) -> list[str]:
    found: set[str] = set()
    for section in (manifest, pkg):
        for key in ("grants", "capabilities"):
            val = section.get(key)
            if isinstance(val, dict):
                found.update(str(k) for k in val.keys())
            elif isinstance(val, list):
                found.update(str(item) for item in val if str(item).strip())
            elif isinstance(val, str) and val.strip():
                found.add(val.strip())
    return sorted(found)


def discover_packages(repo_root: Path) -> tuple[list[Path], list[str]]:
    pkg_root = repo_root / "packages"
    manifests = sorted(pkg_root.rglob("slime.toml"))
    real: list[Path] = []
    excluded: list[str] = []
    for manifest in manifests:
        rel = manifest.relative_to(repo_root).as_posix()
        if "/tests/" in rel:
            excluded.append(rel)
        else:
            real.append(manifest.parent)
    return real, excluded


def _sanitize_error(text: str, repo_root: Path, temp_dir: Path | None = None) -> str:
    out = text.strip().replace(str(repo_root), "<repo>")
    if temp_dir is not None:
        out = out.replace(str(temp_dir), "<tmp>")
    lines = [ln.strip() for ln in out.splitlines() if ln.strip()]
    return " | ".join(lines[:3])[:240]


def _run_slime(slime_bin: Path, args: list[str], cwd: Path, cache_dir: Path, timeout: int = 60) -> subprocess.CompletedProcess[str]:
    env = dict(os.environ, SLIME_CACHE_DIR=str(cache_dir))
    return subprocess.run(
        [str(slime_bin), *args],
        cwd=cwd,
        env=env,
        capture_output=True,
        text=True,
        timeout=timeout,
    )


def _scan_sources(pkg_dir: Path, lib_rel: str | None) -> dict[str, Any]:
    src_dir = pkg_dir / "src"
    slime_files = sorted(src_dir.rglob("*.slime")) if src_dir.is_dir() else []
    if lib_rel:
        lib_file = pkg_dir / lib_rel
        if lib_file.is_file() and lib_file not in slime_files:
            slime_files.append(lib_file)
            slime_files.sort()
    tests_dir = pkg_dir / "tests"
    if tests_dir.is_dir():
        for tf in sorted(tests_dir.rglob("*.slime")):
            rel = tf.relative_to(pkg_dir).as_posix()
            if "/invalid/" not in f"/{rel}" and tf not in slime_files:
                slime_files.append(tf)
    total_bytes = 0
    total_loc = 0
    test_count = 0
    obligation_count = 0
    effects: set[str] = set()
    first_pub_item: str | None = None

    for sf in slime_files:
        raw = sf.read_text(encoding="utf-8")
        total_bytes += len(raw.encode("utf-8"))
        total_loc += sum(1 for ln in raw.splitlines() if ln.strip())
        code = strip_line_comments(raw)
        test_count += len(TEST_BLOCK_RE.findall(code))
        obligation_count += len(OBLIGATION_RE.findall(BLOCK_COMMENT_RE.sub("", code)))
        for m in USES_RE.finditer(code):
            for tok in re.findall(r"[A-Za-z_][A-Za-z0-9_]*", m.group(1)):
                if tok in EFFECT_TOKENS:
                    effects.add(tok)
        if first_pub_item is None and lib_rel and sf == (pkg_dir / lib_rel):
            pm = PUB_ITEM_RE.search(code) or PUB_USE_RE.search(code)
            if pm:
                first_pub_item = pm.group(1)

    for hdr in sorted(pkg_dir.glob("*.h")):
        hdr_text = hdr.read_text(encoding="utf-8")
        obligation_count += len(OBLIGATION_RE.findall(hdr_text))

    return {
        "source_files": len(slime_files),
        "source_bytes": total_bytes,
        "source_loc": total_loc,
        "test_blocks": test_count,
        "obligation_count": obligation_count,
        "effects": sorted(effects),
        "first_pub_item": first_pub_item,
    }


def _check_consumer(
    slime_bin: Path,
    pkg_dir: Path,
    name: str,
    edition: str,
    first_pub_item: str | None,
    grants: list[str],
    trusted: bool,
    cache_dir: Path,
    repo_root: Path,
) -> tuple[bool, str | None, bool | None]:
    with tempfile.TemporaryDirectory(prefix="slime-q06-consumer-") as td:
        tmp = Path(td)
        (tmp / "src").mkdir()
        import_stmt = f"use {name}.{{{first_pub_item}}}" if first_pub_item else f"use {name}"
        (tmp / "src" / "main.slime").write_text(f"{import_stmt}\n\npub fn main() {{}}\n", encoding="utf-8")

        escalation_blocked: bool | None = None
        dep_opts = [f'path = "{pkg_dir.resolve()}"']
        if grants or trusted:
            (tmp / "slime.toml").write_text(
                f'[package]\nname = "q06_consumer_probe"\nversion = "0.1.0"\nedition = "{edition}"\n\n'
                f'[dependencies]\n{name} = {{ {", ".join(dep_opts)} }}\n',
                encoding="utf-8",
            )
            deny = _run_slime(slime_bin, ["check", ".", "--offline"], tmp, cache_dir)
            escalation_blocked = deny.returncode != 0 and "E0221" in (deny.stderr + deny.stdout)
            if grants:
                caps = ", ".join(f'"{g}"' for g in grants)
                dep_opts.append(f"capabilities = [{caps}]")
            if trusted:
                dep_opts.append("allow_trusted = true")

        (tmp / "slime.toml").write_text(
            f'[package]\nname = "q06_consumer_probe"\nversion = "0.1.0"\nedition = "{edition}"\n\n'
            f'[dependencies]\n{name} = {{ {", ".join(dep_opts)} }}\n',
            encoding="utf-8",
        )
        proc = _run_slime(slime_bin, ["check", ".", "--offline"], tmp, cache_dir)
        if proc.returncode == 0:
            return True, None, escalation_blocked
        return False, _sanitize_error(proc.stderr or proc.stdout, repo_root, tmp), escalation_blocked


def audit_package(
    repo_root: Path,
    pkg_dir: Path,
    slime_bin: Path,
    cache_dir: Path,
) -> dict[str, Any]:
    rel = pkg_dir.relative_to(repo_root).as_posix()
    manifest = tomllib.loads((pkg_dir / "slime.toml").read_text(encoding="utf-8"))
    pkg = manifest.get("package", {})
    name = str(pkg.get("name", ""))
    version = str(pkg.get("version", ""))
    edition = str(pkg.get("edition", "0.4"))
    license_val = pkg.get("license")
    slime_req = pkg.get("slime")
    links = list(pkg.get("links", [])) if isinstance(pkg.get("links"), list) else []
    deps = sorted(manifest.get("dependencies", {}).keys()) if isinstance(manifest.get("dependencies"), dict) else []
    manifest_grants = _extract_manifest_grants(manifest, pkg)

    lib_sec = manifest.get("lib")
    if isinstance(lib_sec, dict) and isinstance(lib_sec.get("path"), str):
        lib_rel: str | None = lib_sec["path"]
    elif (pkg_dir / "src" / "lib.slime").is_file():
        lib_rel = "src/lib.slime"
    elif (pkg_dir / "lib.slime").is_file():
        lib_rel = "lib.slime"
    else:
        lib_rel = None

    has_lib = bool(lib_rel and (pkg_dir / lib_rel).is_file())
    src = _scan_sources(pkg_dir, lib_rel if has_lib else None)

    chk = _run_slime(slime_bin, ["check", str(pkg_dir), "--offline"], repo_root, cache_dir)
    check_ok = chk.returncode == 0
    check_error = None if check_ok else _sanitize_error(chk.stderr or chk.stdout, repo_root)

    ver = _run_slime(slime_bin, ["verify", str(pkg_dir), "--json"], repo_root, cache_dir)
    trusted = bool(pkg.get("trusted", False))
    extern_c_count = 0
    raw_ptr_count = 0
    verify_obligations = 0
    verify_ok = False
    verify_error: str | None = None
    if ver.returncode == 0:
        try:
            vdata = json.loads(ver.stdout)
            if not isinstance(vdata, dict):
                raise ValueError("verify output must be a JSON object")
            trusted = int(vdata.get("total_trusted_packages", 0)) > 0 or trusted
            extern_c_count = int(vdata.get("total_extern_c", 0))
            raw_ptr_count = int(vdata.get("total_raw_ptrs", 0))
            verify_obligations = int(vdata.get("total_obligations", 0))
            verify_ok = True
        except (json.JSONDecodeError, ValueError, TypeError) as exc:
            verify_error = f"invalid verify JSON: {exc}"
    else:
        verify_error = _sanitize_error(ver.stderr or ver.stdout, repo_root) or f"verify exited {ver.returncode}"

    tests_executed = 0
    tests_passed = 0
    tests_failed = 0
    test_ok: bool | None = None
    test_error: str | None = None
    if src["test_blocks"] > 0:
        tst = _run_slime(slime_bin, ["test", str(pkg_dir), "--offline", "--no-record", "--json"], repo_root, cache_dir)
        try:
            tdata = json.loads(tst.stdout)
            if not isinstance(tdata, dict):
                raise ValueError("test output must be a JSON object")
            tests_executed = int(tdata.get("executed", 0))
            tests_passed = int(tdata.get("passed", 0))
            tests_failed = int(tdata.get("failed", 0))
            test_ok = tst.returncode == 0 and tests_failed == 0 and tests_executed > 0
        except (json.JSONDecodeError, ValueError, TypeError) as exc:
            test_ok = False
            test_error = f"invalid test JSON: {exc}"
        if not test_ok and test_error is None:
            test_error = _sanitize_error(tst.stderr or tst.stdout, repo_root)

    grants = sorted(set(manifest_grants) | set(src["effects"]))
    grant_free = verify_ok and (not grants) and (not trusted) and extern_c_count == 0 and (not links)

    consumer_ok: bool | None = None
    consumer_error: str | None = None
    escalation_blocked: bool | None = None
    if has_lib and name:
        consumer_ok, consumer_error, escalation_blocked = _check_consumer(
            slime_bin, pkg_dir, name, edition, src["first_pub_item"], grants, trusted, cache_dir, repo_root
        )

    # Rely on compiler-verified obligations (`verify_obligations`) plus non-comment
    # annotations when `verify` succeeded, and never treat a failing test suite as verified.
    all_obligations = verify_obligations if verify_ok else 0
    if test_ok is False:
        trusted_self_verified = not trusted
    else:
        trusted_self_verified = (not trusted) or (src["test_blocks"] > 0 and test_ok is True) or (all_obligations > 0)

    return {
        "path": rel,
        "name": name,
        "version": version,
        "edition": edition,
        "license": license_val,
        "slime_requirement": slime_req,
        "has_readme": (pkg_dir / "README.md").is_file(),
        "has_lib": has_lib,
        "dependencies": deps,
        "links": links,
        "trusted": trusted,
        "extern_c_count": extern_c_count,
        "raw_ptr_count": raw_ptr_count,
        "obligations": all_obligations,
        "trusted_self_verified": trusted_self_verified,
        "grants": grants,
        "grant_free": grant_free,
        "escalation_blocked": escalation_blocked,
        "source_files": src["source_files"],
        "source_bytes": src["source_bytes"],
        "source_loc": src["source_loc"],
        "test_blocks": src["test_blocks"],
        "tests_executed": tests_executed,
        "tests_passed": tests_passed,
        "tests_failed": tests_failed,
        "check_ok": check_ok,
        "check_error": check_error,
        "verify_ok": verify_ok,
        "verify_error": verify_error,
        "test_ok": test_ok,
        "test_error": test_error,
        "consumer_ok": consumer_ok,
        "consumer_error": consumer_error,
        "imported_symbol": src["first_pub_item"],
    }


def run_audit(
    repo_root: Path,
    slime_bin: Path,
    *,
    strict_trusted: bool = False,
) -> tuple[dict[str, Any], int]:
    pkg_dirs, excluded = discover_packages(repo_root)
    with tempfile.TemporaryDirectory(prefix="slime-q06-cache-") as td:
        cache_dir = Path(td)
        entries = [audit_package(repo_root, pdir, slime_bin, cache_dir) for pdir in pkg_dirs]

    entries.sort(key=lambda e: e["path"])
    check_failures = [e["path"] for e in entries if not e["check_ok"]]
    verify_failures = [e["path"] for e in entries if not e["verify_ok"]]
    test_failures = [e["path"] for e in entries if e["test_ok"] is False]
    consumer_failures = [e["path"] for e in entries if e["consumer_ok"] is False]
    trusted_unverified = [e["path"] for e in entries if e["trusted"] and not e["trusted_self_verified"]]

    summary = {
        "total_packages": len(entries),
        "excluded_fixtures": len(excluded),
        "check_passed": sum(1 for e in entries if e["check_ok"]),
        "check_failed": len(check_failures),
        "verify_passed": sum(1 for e in entries if e["verify_ok"]),
        "verify_failed": len(verify_failures),
        "lib_packages": sum(1 for e in entries if e["has_lib"]),
        "consumer_passed": sum(1 for e in entries if e["consumer_ok"] is True),
        "consumer_failed": len(consumer_failures),
        "packages_with_tests": sum(1 for e in entries if e["test_blocks"] > 0),
        "tests_passed_packages": sum(1 for e in entries if e["test_ok"] is True),
        "tests_failed_packages": len(test_failures),
        "total_tests_executed": sum(e["tests_executed"] for e in entries),
        "grant_free_packages": sum(1 for e in entries if e["grant_free"]),
        "trusted_packages": sum(1 for e in entries if e["trusted"]),
        "trusted_unverified_self": trusted_unverified,
        "with_license": sum(1 for e in entries if bool(e["license"])),
        "with_slime_compat": sum(1 for e in entries if bool(e["slime_requirement"])),
        "with_readme": sum(1 for e in entries if e["has_readme"]),
        "total_source_bytes": sum(e["source_bytes"] for e in entries),
        "total_source_loc": sum(e["source_loc"] for e in entries),
    }

    report = {
        "schema_version": 1,
        "summary": summary,
        "excluded_fixtures": excluded,
        "failures": {
            "check": check_failures,
            "verify": verify_failures,
            "test": test_failures,
            "consumer": consumer_failures,
            "trusted_unverified_self": trusted_unverified if strict_trusted else [],
        },
        "packages": entries,
    }

    exit_code = 0
    if check_failures or verify_failures or test_failures or consumer_failures:
        exit_code = 1
    if strict_trusted and trusted_unverified:
        exit_code = 1
    return report, exit_code


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=REPO_ROOT)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--json-out", type=Path)
    parser.add_argument("--strict-trusted", action="store_true")
    args = parser.parse_args(argv)

    repo_root = args.repo.resolve(strict=True)
    slime_bin = args.slime.resolve(strict=True)
    report, code = run_audit(repo_root, slime_bin, strict_trusted=args.strict_trusted)
    rendered = json.dumps(report, indent=2, sort_keys=True) + "\n"
    if args.json_out:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        args.json_out.write_text(rendered, encoding="utf-8")
    print(json.dumps(report["summary"], indent=2, sort_keys=True))
    return code


if __name__ == "__main__":
    sys.exit(main())
