#!/usr/bin/env python3
"""Emit and verify Slime P08 target descriptors, unsigned rebuild identity, and signing variance."""

import argparse
import hashlib
import json
import pathlib
import re
import sys

USIZE_WIDTH_RULE_DOC = "docs/v0.1.0/evidence/orders/P08/usize-width-rule.md"
XTENSA_BACKEND_PLAN_DOC = "docs/v0.1.0/evidence/orders/P08/xtensa-backend-plan.md"

DEFAULT_FORBIDDEN_LEAKS = (
    "/Users/",
    "/home/",
    "/tmp/",
    "/var/folders/",
    "C:\\Users\\",
)

USIZE_W32 = {
    "rule_id": "slime-usize-w32-v1",
    "width_bits": 32,
    "align_bits": 32,
    "pointer_size_bytes": 4,
    "max_value_hex": "0xffffffff",
    "c_type": "uint32_t",
    "llvm_type": "i32",
    "signed_counterpart_bits": 32,
}

USIZE_W64 = {
    "rule_id": "slime-usize-w64-v1",
    "width_bits": 64,
    "align_bits": 64,
    "pointer_size_bytes": 8,
    "max_value_hex": "0xffffffffffffffff",
    "c_type": "uint64_t",
    "llvm_type": "i64",
    "signed_counterpart_bits": 64,
}


def _repo_root() -> pathlib.Path:
    return pathlib.Path(__file__).resolve().parents[2]


def _extract_const_strings(src: str) -> dict[str, str]:
    consts: dict[str, str] = {}
    for name, value in re.findall(r'const\s+(DL_[A-Z0-9_]+)\s*:\s*&str\s*=\s*"([^"]+)"', src):
        consts[name] = value
    return consts


def _extract_cap_sets(src: str) -> dict[str, dict[str, bool]]:
    sets: dict[str, dict[str, bool]] = {}
    blocks = re.findall(r"const\s+([A-Z0-9_]+_CAPS)\s*:\s*CapabilitySet\s*=\s*CapabilitySet\s*\{([^}]+)\};", src)
    for name, body in blocks:
        base_match = re.search(r"\.\.([A-Z0-9_]+_CAPS)", body)
        caps = dict(sets[base_match.group(1)]) if base_match else {}
        for field, val in re.findall(r"\b([a-z_]+)\s*:\s*(true|false)\b", body):
            caps[field] = val == "true"
        sets[name] = caps
    return sets


def _parse_enum_snake(raw: str) -> str:
    return {
        "X86_64": "x86_64",
        "Aarch64": "aarch64",
        "Riscv64": "riscv64",
        "Riscv32": "riscv32",
        "Arm32": "arm32",
        "Thumb": "thumb",
        "Wasm32": "wasm32",
        "Wasm64": "wasm64",
        "Xtensa": "xtensa",
        "Linux": "linux",
        "Windows": "windows",
        "Macos": "macos",
        "Ios": "ios",
        "Android": "android",
        "Freebsd": "freebsd",
        "Browser": "browser",
        "Wasi": "wasi",
        "None": "none",
        "Gnu": "gnu",
        "Musl": "musl",
        "Msvc": "msvc",
        "Apple": "apple",
        "Unknown": "unknown",
        "WasiP1": "wasip1",
        "WasiP2": "wasip2",
        "Eabi": "eabi",
        "Eabihf": "eabihf",
        "Elf": "elf",
        "Tier1": "tier1",
        "Tier2": "tier2",
        "Tier3": "tier3",
        "Planned": "planned",
        "Static": "static",
        "Dynamic": "dynamic",
        "Dwarf5": "dwarf5",
        "Dwarf4": "dwarf4",
        "CodeView": "codeview",
        "WasmDwarf": "wasm-dwarf",
        "Perf": "perf",
        "Instruments": "instruments",
        "Etw": "etw",
        "DTrace": "dtrace",
        "WasmNameSection": "wasm-name-section",
    }[raw]


def load_descriptors_from_rust(rs_path: pathlib.Path) -> dict:
    """Parse target descriptors directly from crates/slime-llvm/src/targets/mod.rs (single source of truth)."""
    src = rs_path.read_text(encoding="utf-8")
    dl_consts = _extract_const_strings(src)
    cap_sets = _extract_cap_sets(src)
    start = src.index("pub const TARGETS: &[TargetDescriptor] = &[")
    array_body = src[start:]
    blocks = re.findall(r"TargetDescriptor\s*\{(.*?)\n    \},", array_body, re.DOTALL)
    if not blocks:
        raise ValueError(f"no TargetDescriptor entries found in {rs_path}")

    def str_field(block: str, name: str) -> str:
        m = re.search(rf'\b{name}:\s*"([^"]*)"', block)
        if not m:
            raise ValueError(f"missing string field {name}")
        return m.group(1)

    def bool_field(block: str, name: str) -> bool:
        m = re.search(rf"\b{name}:\s*(true|false)\b", block)
        if not m:
            raise ValueError(f"missing bool field {name}")
        return m.group(1) == "true"

    def enum_field(block: str, name: str) -> str:
        m = re.search(rf"\b{name}:\s*[A-Za-z0-9_]+::([A-Za-z0-9_]+)", block)
        if not m:
            raise ValueError(f"missing enum field {name}")
        return _parse_enum_snake(m.group(1))

    targets = []
    for block in blocks:
        aliases_m = re.search(r"aliases:\s*&\[([^\]]*)\]", block)
        aliases = re.findall(r'"([^"]+)"', aliases_m.group(1)) if aliases_m else []
        dl_m = re.search(r"data_layout:\s*(DL_[A-Z0-9_]+)", block)
        if not dl_m or dl_m.group(1) not in dl_consts:
            raise ValueError("unknown data_layout constant")
        caps_m = re.search(r"capabilities:\s*([A-Z0-9_]+_CAPS)", block)
        if not caps_m or caps_m.group(1) not in cap_sets:
            raise ValueError("unknown capabilities constant")
        usize_m = re.search(r"usize_rule:\s*UsizeRule::(W32|W64)", block)
        if not usize_m:
            raise ValueError("missing usize_rule")
        plan_doc = XTENSA_BACKEND_PLAN_DOC if "Some(XTENSA_BACKEND_PLAN_DOC)" in block else None
        targets.append({
            "id": str_field(block, "id"),
            "triple": str_field(block, "triple"),
            "aliases": aliases,
            "arch": enum_field(block, "arch"),
            "os": enum_field(block, "os"),
            "env": enum_field(block, "env"),
            "tier": enum_field(block, "tier"),
            "data_layout": dl_consts[dl_m.group(1)],
            "runtime_id": str_field(block, "runtime_id"),
            "linker": str_field(block, "linker"),
            "sdk_hint": str_field(block, "sdk_hint"),
            "cpu_feature_min": str_field(block, "cpu_feature_min"),
            "debug_format": enum_field(block, "debug_format"),
            "profiler": enum_field(block, "profiler"),
            "usize_rule": dict(USIZE_W32 if usize_m.group(1) == "W32" else USIZE_W64),
            "default_link_mode": enum_field(block, "default_link_mode"),
            "supports_static_exe": bool_field(block, "supports_static_exe"),
            "supports_dynamic_exe": bool_field(block, "supports_dynamic_exe"),
            "exe_ext": str_field(block, "exe_ext"),
            "shared_lib_ext": str_field(block, "shared_lib_ext"),
            "static_lib_ext": str_field(block, "static_lib_ext"),
            "pic_default": bool_field(block, "pic_default"),
            "emulated_tls": bool_field(block, "emulated_tls"),
            "capabilities": dict(cap_sets[caps_m.group(1)]),
            "backend_plan_doc": plan_doc,
        })

    return {
        "schema_version": 1,
        "usize_width_rule_doc": USIZE_WIDTH_RULE_DOC,
        "xtensa_backend_plan_doc": XTENSA_BACKEND_PLAN_DOC,
        "targets": targets,
    }


def validate_manifest(manifest: dict) -> list[str]:
    errors: list[str] = []
    if manifest.get("schema_version") != 1:
        errors.append(f"unsupported schema_version: {manifest.get('schema_version')!r}")
    targets = manifest.get("targets")
    if not isinstance(targets, list) or not targets:
        return errors + ["targets must be a non-empty list"]
    seen_ids: set[str] = set()
    w32_arches = {"riscv32", "arm32", "thumb", "wasm32", "xtensa"}
    w64_arches = {"x86_64", "aarch64", "riscv64", "wasm64"}
    for t in targets:
        tid = t.get("id", "<missing>")
        if tid in seen_ids:
            errors.append(f"duplicate target id: {tid}")
        seen_ids.add(tid)
        for field in (
            "id", "triple", "arch", "os", "env", "tier", "data_layout",
            "runtime_id", "linker", "sdk_hint", "cpu_feature_min",
            "debug_format", "profiler", "usize_rule", "default_link_mode",
            "capabilities",
        ):
            if field not in t or t[field] in ("", None):
                errors.append(f"{tid}: missing field {field}")
        arch = t.get("arch")
        rule = t.get("usize_rule", {})
        if arch in w32_arches and rule.get("width_bits") != 32:
            errors.append(f"{tid}: expected W32 usize rule")
        if arch in w64_arches and rule.get("width_bits") != 64:
            errors.append(f"{tid}: expected W64 usize rule")
        if arch == "xtensa":
            if t.get("tier") != "planned":
                errors.append(f"{tid}: xtensa must stay tier=planned until backend ships")
            if t.get("backend_plan_doc") != XTENSA_BACKEND_PLAN_DOC:
                errors.append(f"{tid}: missing backend_plan_doc")
        if not (t.get("supports_static_exe") or t.get("supports_dynamic_exe")):
            errors.append(f"{tid}: must support static or dynamic executables")
        caps = t.get("capabilities", {})
        if len(caps) != 13:
            errors.append(f"{tid}: expected 13 capability flags, got {len(caps)}")
    for text in _iter_strings(manifest):
        for tok in DEFAULT_FORBIDDEN_LEAKS:
            if tok in text:
                errors.append(f"manifest leaks ambient path token: {tok}")
    return errors


def _sha256_file(path: pathlib.Path) -> tuple[int, str]:
    data = path.read_bytes()
    return len(data), hashlib.sha256(data).hexdigest()


def _iter_strings(value: object):
    if isinstance(value, str):
        yield value
    elif isinstance(value, list):
        for item in value:
            yield from _iter_strings(item)
    elif isinstance(value, dict):
        for k, v in value.items():
            yield str(k)
            yield from _iter_strings(v)


def check_repro(path_a: pathlib.Path, path_b: pathlib.Path, forbid: list[str]) -> dict:
    bytes_a = path_a.read_bytes()
    bytes_b = path_b.read_bytes()
    sha_a = hashlib.sha256(bytes_a).hexdigest()
    sha_b = hashlib.sha256(bytes_b).hexdigest()
    tokens = list(DEFAULT_FORBIDDEN_LEAKS) + forbid
    leaks_a = [tok for tok in tokens if tok and tok.encode("utf-8") in bytes_a]
    leaks_b = [tok for tok in tokens if tok and tok.encode("utf-8") in bytes_b]
    identical = bytes_a == bytes_b
    return {
        "identical": identical,
        "bytes_a": len(bytes_a),
        "bytes_b": len(bytes_b),
        "sha256_a": sha_a,
        "sha256_b": sha_b,
        "leaks_a": leaks_a,
        "leaks_b": leaks_b,
        "ok": identical and not leaks_a and not leaks_b,
    }


def record_signing_variance(
    unsigned_path: pathlib.Path,
    signed_path: pathlib.Path,
    platform: str,
    identity_owner: str,
    algorithm: str,
) -> dict:
    u_bytes, u_sha = _sha256_file(unsigned_path)
    s_bytes, s_sha = _sha256_file(signed_path)
    return {
        "schema_version": 1,
        "unsigned_payload": {
            "name": unsigned_path.name,
            "bytes": u_bytes,
            "sha256": u_sha,
        },
        "signing_variance": {
            "platform": platform,
            "signed": u_sha != s_sha,
            "identity_owner": identity_owner,
            "algorithm": algorithm,
            "signed_bytes": s_bytes,
            "signed_sha256": s_sha,
            "delta_bytes": s_bytes - u_bytes,
        },
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_emit = sub.add_parser("emit", help="emit deterministic targets.json from Rust descriptors")
    p_emit.add_argument("--source", type=pathlib.Path, default=_repo_root() / "crates/slime-llvm/src/targets/mod.rs")
    p_emit.add_argument("--out", type=pathlib.Path, required=True)

    p_verify = sub.add_parser("verify", help="validate targets.json schema and invariants")
    p_verify.add_argument("manifest", type=pathlib.Path)

    p_repro = sub.add_parser("check-repro", help="verify byte-identical unsigned payloads and scan for leaks")
    p_repro.add_argument("artifact_a", type=pathlib.Path)
    p_repro.add_argument("artifact_b", type=pathlib.Path)
    p_repro.add_argument("--forbid", action="append", default=[])

    p_sign = sub.add_parser("signing-variance", help="record signing delta separately from unsigned payload")
    p_sign.add_argument("unsigned", type=pathlib.Path)
    p_sign.add_argument("signed", type=pathlib.Path)
    p_sign.add_argument("--platform", required=True)
    p_sign.add_argument("--identity-owner", default="project-owner")
    p_sign.add_argument("--algorithm", default="detached-signature")
    p_sign.add_argument("--out", type=pathlib.Path, required=True)

    args = parser.parse_args(argv)
    if args.cmd == "emit":
        manifest = load_descriptors_from_rust(args.source)
        errs = validate_manifest(manifest)
        if errs:
            raise SystemExit("manifest invalid:\n" + "\n".join(errs))
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8", newline="\n")
        return 0
    if args.cmd == "verify":
        manifest = json.loads(args.manifest.read_text(encoding="utf-8"))
        errs = validate_manifest(manifest)
        if errs:
            print("\n".join(errs), file=sys.stderr)
            return 1
        print(f"OK: {len(manifest['targets'])} target descriptors verified")
        return 0
    if args.cmd == "check-repro":
        result = check_repro(args.artifact_a, args.artifact_b, args.forbid)
        print(json.dumps(result, indent=2))
        return 0 if result["ok"] else 1
    if args.cmd == "signing-variance":
        record = record_signing_variance(
            args.unsigned, args.signed, args.platform, args.identity_owner, args.algorithm
        )
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8", newline="\n")
        return 0
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
