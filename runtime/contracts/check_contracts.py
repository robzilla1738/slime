#!/usr/bin/env python3
"""Validate the shared runtime contract header and its generated Slime binding."""
from __future__ import annotations

import argparse
import gzip
import io
import json
import pathlib
import re
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from contract_parser import (  # noqa: E402
    ALLOWED_OWNERSHIP,
    SERVICES,
    SERVICE_FLAGS,
    THREAD_MARKERS,
    parse_contracts,
    pointer_params,
    scan_exported_functions,
    service_probe_source,
)
import gen_slime_binding  # noqa: E402
import gen_trusted_wrappers  # noqa: E402

DEFAULT_INVENTORY = pathlib.Path("crates/slime-mir/src/trusted/inventory.tsv")
INVENTORY_HEADER = (
    "id\tservice\ttier\tsymbol\townership\terrors\tthreads\twrapper_checks\tproof_or_test\twitness"
)
CORE_BUDGET_LINES = 8_000
CORE_RATCHET_LINES = 4_151
FULL_RUNTIME_RATCHET_LINES = 46_350
RUNTIME_SOURCE_EXTS = (".c", ".h", ".m", ".mm", ".cpp", ".cc", ".cxx", ".hpp")
KEYWORD_WITNESSES = {
    "return", "unsafe", "fn", "if", "else", "static", "void", "int",
    "const", "let", "pub", "struct", "enum", "true", "false", "null", "NULL",
}
INTEROP_HARNESS_FILES = {"runtime/slime-rt-tls/tls_interop_server.c"}


def _is_valid_proof_file(proof_rel: str, tier: str) -> bool:
    if tier == "host_capability" and (
        proof_rel == "runtime/contracts/check_contracts.py" or proof_rel in INTEROP_HARNESS_FILES
    ):
        return True
    name = pathlib.Path(proof_rel).name
    return (
        "/tests/" in proof_rel
        or name == "tests.rs"
        or name.startswith("test_")
        or name.endswith(("_test.rs", "_tests.rs", "_test.c", "_smoke.mjs"))
    )


def _parse_prim_inline_symbols(prim_text: str) -> list[str]:
    clean = re.sub(r"/\*.*?\*/", "", prim_text, flags=re.S)
    return sorted({
        m.group(1)
        for m in re.finditer(r"(?m)^SLIME_PRIM_INLINE\s+[^;{]*?\b(slime_prim_[A-Za-z0-9_]+)\s*\(", clean)
    })


def _count_service_c_lines(directory: pathlib.Path, *, skip_generated: bool) -> int:
    total = 0
    if not directory.is_dir():
        return 0
    for path in directory.rglob("*"):
        if not path.is_file() or path.suffix not in RUNTIME_SOURCE_EXTS:
            continue
        rel = path.relative_to(directory).parts
        if any(seg in ("parts", "tests", "contracts", "tools", "clap") for seg in rel):
            continue
        if path.name.startswith(("test_", "bench_")) or "interop_server" in path.name:
            continue
        if skip_generated and path.name == "slime_trusted_wrappers.h":
            continue
        total += path.read_bytes().count(b"\n")
    return total


def _budget_errors(root: pathlib.Path) -> list[str]:
    errors: list[str] = []
    runtime = root / "runtime"
    core_lines = _count_service_c_lines(runtime / "slime-rt-c", skip_generated=True)
    if core_lines >= CORE_BUDGET_LINES:
        errors.append(
            f"core runtime/slime-rt-c C lines ({core_lines}) reached budget ({CORE_BUDGET_LINES})"
        )
    if core_lines > CORE_RATCHET_LINES:
        errors.append(
            f"core runtime/slime-rt-c C lines ({core_lines}) grew past ratchet ({CORE_RATCHET_LINES})"
        )
    full_lines = sum(
        _count_service_c_lines(d, skip_generated=True)
        for d in sorted(runtime.iterdir())
        if d.is_dir() and d.name not in ("contracts", "tools", "tests", "slime-rt-web", "slime-rt-bindings", "win32-compat")
    )
    if full_lines > FULL_RUNTIME_RATCHET_LINES:
        errors.append(
            f"full runtime C lines ({full_lines}) grew past ratchet ({FULL_RUNTIME_RATCHET_LINES})"
        )
    return errors


def _inventory_errors(
    root: pathlib.Path,
    inventory_path: pathlib.Path,
    contracts: list[dict],
    *,
    trusted_only: bool,
) -> list[str]:
    errors: list[str] = []
    if not inventory_path.is_file():
        return [f"trusted inventory missing: {inventory_path}"]
    lines = [ln for ln in inventory_path.read_text(encoding="utf-8").splitlines() if ln]
    if not lines or lines[0] != INVENTORY_HEADER:
        return [f"trusted inventory has invalid header: {inventory_path}"]

    rows: dict[str, dict[str, str]] = {}
    cols = INVENTORY_HEADER.split("\t")
    file_cache: dict[str, str] = {}
    for line_no, raw in enumerate(lines[1:], start=2):
        parts = raw.split("\t")
        if len(parts) != 10:
            errors.append(f"inventory line {line_no}: expected 10 columns, got {len(parts)}")
            continue
        if any(not p.strip() for p in parts):
            errors.append(f"inventory line {line_no}: empty field")
            continue
        row = dict(zip(cols, parts))
        if row["id"] in rows:
            errors.append(f"inventory line {line_no}: duplicate id {row['id']}")
            continue
        rows[row["id"]] = row
        proof_rel = row["proof_or_test"]
        witness = row["witness"]
        if witness in KEYWORD_WITNESSES:
            errors.append(f"inventory {row['id']}: keyword witness {witness!r} rejected")
        if not _is_valid_proof_file(proof_rel, row["tier"]):
            errors.append(
                f"inventory {row['id']}: non-test proof_or_test rejected for tier {row['tier']}: {proof_rel}"
            )
        proof_path = root / proof_rel
        if not proof_path.is_file():
            errors.append(f"inventory {row['id']}: proof_or_test missing: {proof_rel}")
        else:
            if proof_rel not in file_cache:
                file_cache[proof_rel] = proof_path.read_text(encoding="utf-8", errors="ignore")
            if not re.search(r"\b" + re.escape(witness) + r"\b", file_cache[proof_rel]):
                errors.append(
                    f"inventory {row['id']}: witness {witness!r} not found as whole word in {proof_rel}"
                )

    expected_contracts = [
        e for e in contracts if not trusted_only or e["service"] == "slime-rt-c"
    ]
    for e in expected_contracts:
        rid = f"{e['service']}:{e['symbol']}"
        if rid not in rows:
            errors.append(f"inventory missing contract entry: {rid}")

    prim_text = (root / "runtime/slime-rt-c/slime_primitives.h").read_text(encoding="utf-8")
    for p in gen_trusted_wrappers.parse_prim_decls(prim_text):
        rid = f"slime-rt-c:{p['symbol']}"
        if rid not in rows:
            errors.append(f"inventory missing slime_primitives.h entry: {rid}")
    for sym in _parse_prim_inline_symbols(prim_text):
        rid = f"slime-rt-c:{sym}"
        if rid not in rows:
            errors.append(f"inventory missing SLIME_PRIM_INLINE helper: {rid}")

    for m in re.finditer(r'@slime-obligation\(id="([^"]+)"', prim_text):
        rid = f"obligation:{m.group(1)}"
        if rid not in rows:
            errors.append(f"inventory missing obligation entry: {rid}")

    if inventory_path.resolve() == (root / DEFAULT_INVENTORY).resolve():
        gz_path = inventory_path.with_name(inventory_path.name + ".gz")
        buf = io.BytesIO()
        with gzip.GzipFile(fileobj=buf, mode="wb", filename="", mtime=0, compresslevel=9) as gf:
            gf.write(inventory_path.read_bytes())
        if not gz_path.is_file():
            errors.append(f"compressed trusted inventory missing: {gz_path.relative_to(root)}")
        elif gz_path.read_bytes() != buf.getvalue():
            errors.append(f"compressed trusted inventory stale: {gz_path.relative_to(root)}")

    return errors


def _wrapper_errors(root: pathlib.Path) -> list[str]:
    errors: list[str] = []
    wanted = {
        root / "runtime/slime-rt-c/slime_trusted_wrappers.h": gen_trusted_wrappers.generate_c_header(root),
        root / "runtime/slime-rt-c/slime_trusted_wrappers.slime": gen_trusted_wrappers.generate_slime_wrappers(root),
    }
    for path, content in wanted.items():
        if not path.is_file():
            errors.append(f"generated trusted wrapper missing: {path.relative_to(root)}")
        elif path.read_text(encoding="utf-8") != content:
            errors.append(f"generated trusted wrapper stale: {path.relative_to(root)}")
    return errors


def _ownership_errors(entries: list[dict]) -> list[str]:
    errors: list[str] = []
    for e in entries:
        tag = f"{e['service']}:{e['symbol']}"
        own = e["ownership"].strip()
        if not own or "TBD" in own or "unknown" in own.lower():
            errors.append(f"{tag}: ownership missing or placeholder")
            continue
        if own.startswith("no pointer parameters or return"):
            if "*" in e["ret"] or pointer_params(e["params"]):
                errors.append(f"{tag}: ownership claims no pointers but signature has one")
            continue
        pairs = re.findall(r"([A-Za-z_]\w*)=([a-z_]+)", own)
        if not pairs:
            errors.append(f"{tag}: ownership lacks name=class clauses")
        for name, cls in pairs:
            if cls not in ALLOWED_OWNERSHIP:
                errors.append(f"{tag}: unknown ownership class for {name}: {cls}")
        for pname in pointer_params(e["params"]):
            if not re.search(r"(^|; )" + re.escape(pname) + r"=", own):
                errors.append(f"{tag}: pointer parameter {pname} lacks ownership")
        if "*" in e["ret"] and "return=" not in own:
            errors.append(f"{tag}: pointer return lacks ownership")
    return errors


def _error_and_thread_errors(entries: list[dict]) -> list[str]:
    errors: list[str] = []
    for e in entries:
        tag = f"{e['service']}:{e['symbol']}"
        err = e["errors"].strip()
        if len(err) < 10 or "TBD" in err or "unknown error" in err.lower():
            errors.append(f"{tag}: error contract missing or too short")
        elif not any(k in err for k in ("SLIME_", "returns", "no error", "noreturn", "trap", "false", "NULL", "void", "hook", "failure", "never unwind")):
            errors.append(f"{tag}: error contract does not state error meaning")
        th = e["threads"].strip()
        if len(th) < 8 or "TBD" in th:
            errors.append(f"{tag}: thread contract missing or too short")
        elif not any(k in th for k in THREAD_MARKERS):
            errors.append(f"{tag}: thread contract lacks thread rule")
    return errors


def _clang_errors(root: pathlib.Path, entries: list[dict]) -> list[str]:
    errors: list[str] = []
    by_service: dict[str, list[dict]] = {}
    for e in entries:
        by_service.setdefault(e["service"], []).append(e)
    for service in SERVICES:
        if service not in by_service:
            continue
        flags = list(SERVICE_FLAGS.get(service, []))
        if service in ("slime-rt-io", "slime-rt-desktop"):
            flags.append("-I" + str(root / "runtime/win32-compat"))
        if service == "slime-rt-desktop":
            flags.extend(
                subprocess.check_output(["pkg-config", "--cflags", "sdl3"], text=True).split()
            )
        with tempfile.TemporaryDirectory(prefix="slime-contract-check-") as td:
            src = pathlib.Path(td) / "check.c"
            src.write_text(service_probe_source(root, service, by_service[service]), encoding="utf-8")
            cmd = [
                "clang", "-std=c11", "-fsyntax-only", "-Wall", "-Wextra", "-Werror",
                "-Wno-unused-function", *flags, str(src),
            ]
            proc = subprocess.run(cmd, capture_output=True, text=True)
            if proc.returncode != 0:
                first = "\n".join(proc.stderr.splitlines()[:8])
                errors.append(f"C declaration check failed for {service}:\n{first}")
    return errors


def validate(
    root: pathlib.Path,
    contract_path: pathlib.Path | None = None,
    binding_dir: pathlib.Path | None = None,
    inventory_path: pathlib.Path | None = None,
    *,
    run_clang: bool = True,
    check_binding: bool = True,
    check_amalgamation: bool = True,
    trusted_only: bool = False,
) -> list[str]:
    root = root.resolve()
    contract_path = contract_path or root / "runtime/slime_runtime_contracts.h"
    binding_dir = binding_dir or root / "runtime/slime-rt-bindings"
    inventory_path = inventory_path or root / DEFAULT_INVENTORY
    errors: list[str] = []
    try:
        entries = parse_contracts(contract_path.read_text(encoding="utf-8"))
    except Exception as exc:  # noqa: BLE001
        return [f"cannot parse contract header: {exc}"]

    seen: set[tuple[str, str]] = set()
    for e in entries:
        key = (e["service"], e["symbol"])
        if e["service"] not in SERVICES:
            errors.append(f"unknown service {e['service']!r} for {e['symbol']}")
        if key in seen:
            errors.append(f"duplicate contract for {e['service']}:{e['symbol']}")
        seen.add(key)
        if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", e["symbol"]):
            errors.append(f"invalid symbol name {e['symbol']!r}")

    if trusted_only:
        core_entries = [e for e in entries if e["service"] == "slime-rt-c"]
        errors.extend(_ownership_errors(core_entries))
        errors.extend(_error_and_thread_errors(core_entries))
        if run_clang:
            errors.extend(_clang_errors(root, core_entries))
        if check_amalgamation:
            tool = root / "runtime/tools/amalgamate.py"
            proc = subprocess.run(
                [sys.executable, str(tool), "--check"], capture_output=True, text=True
            )
            if proc.returncode != 0:
                errors.append((proc.stderr or proc.stdout).strip())
        errors.extend(_inventory_errors(root, inventory_path, entries, trusted_only=True))
        errors.extend(_wrapper_errors(root))
        errors.extend(_budget_errors(root))
        return errors

    exported = scan_exported_functions(root)
    prim_text = (root / "runtime/slime-rt-c/slime_primitives.h").read_text(encoding="utf-8")
    prim_syms = {p["symbol"] for p in gen_trusted_wrappers.parse_prim_decls(prim_text)}
    exported["slime-rt-c"] = exported.get("slime-rt-c", set()) - prim_syms
    contract_keys = seen
    for service in SERVICES:
        for sym in sorted(exported.get(service, set()) - {k[1] for k in contract_keys if k[0] == service}):
            errors.append(f"exported function lacks contract: {service}:{sym}")
    for key in sorted(contract_keys):
        if key[1] not in exported.get(key[0], set()):
            errors.append(f"contract names unknown exported function: {key[0]}:{key[1]}")

    errors.extend(_ownership_errors(entries))
    errors.extend(_error_and_thread_errors(entries))

    if run_clang:
        errors.extend(_clang_errors(root, entries))

    if check_amalgamation:
        tool = root / "runtime/tools/amalgamate.py"
        proc = subprocess.run(
            [sys.executable, str(tool), "--check"], capture_output=True, text=True
        )
        if proc.returncode != 0:
            errors.append((proc.stderr or proc.stdout).strip())

    if check_binding:
        try:
            manifest, lib_slime = gen_slime_binding.generate(root, contract_path)
        except Exception as exc:  # noqa: BLE001
            errors.append(f"Slime binding generation failed: {exc}")
        else:
            wanted = {
                binding_dir / "slime.toml": manifest,
                binding_dir / "src/lib.slime": lib_slime,
            }
            for path, text in wanted.items():
                if not path.is_file():
                    errors.append(f"generated Slime binding missing: {path}")
                elif path.read_text(encoding="utf-8") != text:
                    errors.append(f"generated Slime binding is stale: {path}")

    errors.extend(_inventory_errors(root, inventory_path, entries, trusted_only=False))
    errors.extend(_wrapper_errors(root))
    errors.extend(_budget_errors(root))
    return errors


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=pathlib.Path, default=HERE.parents[1])
    parser.add_argument("--contract", type=pathlib.Path)
    parser.add_argument("--binding-dir", type=pathlib.Path)
    parser.add_argument("--inventory", type=pathlib.Path)
    parser.add_argument("--trusted-only", action="store_true")
    args = parser.parse_args()
    errors = validate(
        args.root,
        args.contract,
        args.binding_dir,
        args.inventory,
        trusted_only=args.trusted_only,
    )
    if errors:
        for err in errors:
            print(f"FAIL: {err}", file=sys.stderr)
        print(f"contracts FAILED: {len(errors)} issue(s)", file=sys.stderr)
        return 1
    entries = parse_contracts((args.contract or args.root / "runtime/slime_runtime_contracts.h").read_text(encoding="utf-8"))
    core_lines = _count_service_c_lines(args.root.resolve() / "runtime/slime-rt-c", skip_generated=True)
    if args.trusted_only:
        print(
            f"trusted contracts OK: slime-rt-c ({core_lines} / {CORE_BUDGET_LINES} lines), "
            "inventory & witnesses verified, generated wrappers fresh"
        )
    else:
        print(
            f"contracts OK: {len(entries)} exported functions across {len({e['service'] for e in entries})} services; "
            f"slime-rt-c {core_lines} / {CORE_BUDGET_LINES} lines; ownership/errors/threads complete; "
            "C declarations compile; amalgamations, Slime binding, inventory and wrappers fresh"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
