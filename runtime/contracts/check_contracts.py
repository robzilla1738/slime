#!/usr/bin/env python3
"""Validate the shared runtime contract header and its generated Slime binding."""
from __future__ import annotations

import argparse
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
    *,
    run_clang: bool = True,
    check_binding: bool = True,
    check_amalgamation: bool = True,
) -> list[str]:
    root = root.resolve()
    contract_path = contract_path or root / "runtime/slime_runtime_contracts.h"
    binding_dir = binding_dir or root / "runtime/slime-rt-bindings"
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

    exported = scan_exported_functions(root)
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
    return errors


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", type=pathlib.Path, default=HERE.parents[1])
    parser.add_argument("--contract", type=pathlib.Path)
    parser.add_argument("--binding-dir", type=pathlib.Path)
    args = parser.parse_args()
    errors = validate(args.root, args.contract, args.binding_dir)
    if errors:
        for err in errors:
            print(f"FAIL: {err}", file=sys.stderr)
        print(f"contracts FAILED: {len(errors)} issue(s)", file=sys.stderr)
        return 1
    entries = parse_contracts((args.contract or args.root / "runtime/slime_runtime_contracts.h").read_text(encoding="utf-8"))
    print(
        f"contracts OK: {len(entries)} exported functions across {len({e['service'] for e in entries})} services; "
        "ownership/errors/threads complete; C declarations compile; amalgamations and Slime binding fresh"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
