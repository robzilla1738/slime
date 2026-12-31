#!/usr/bin/env python3
"""Generate and verify authoritative Slime specification facts from source code.

Zero hand-typed versions, counts, catalogs, or tables: every generated artifact
under `docs/spec/generated/` and every `<!-- BEGIN GENERATED: ... -->` block in
prose docs is derived directly from compiler, runtime, stdlib, package, and
conformance sources.

Modes:
  python3 tools/spec_facts.py --write   Regenerate `docs/spec/generated/*` and
                                        inline generated blocks in docs.
  python3 tools/spec_facts.py --check   Verify generated files, inline blocks,
                                        diagnostic catalog completeness, target
                                        parity, prose contradiction checks, and
                                        `docs/spec/rules.toml` integrity.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import sys
import tomllib
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
GENERATED_DIR = ROOT / "docs" / "spec" / "generated"
RULES_PATH = ROOT / "docs" / "spec" / "rules.toml"
PROSE_GLOBS = [
    "docs/spec/*.md",
    "docs/spec/reference/*.md",
    "docs/book/*.md",
    "skills/slime/SKILL.md",
]
INLINE_MARKER_RE = re.compile(
    r"(<!-- BEGIN GENERATED: ([a-z0-9_-]+) -->)\n(.*?)\n(<!-- END GENERATED: \2 -->)",
    re.S,
)
RULE_ID_RE = re.compile(r"^SL-[A-Z]{3}-\d{3}$")


def _strip_rust_str(raw: str) -> str:
    raw = raw.strip()
    m = re.fullmatch(r'r(#+)"(.*)"\1', raw, re.S)
    if m:
        return m.group(2)
    if raw.startswith('"') and raw.endswith('"'):
        inner = raw[1:-1]
        out: list[str] = []
        i = 0
        while i < len(inner):
            ch = inner[i]
            if ch == "\\" and i + 1 < len(inner):
                nxt = inner[i + 1]
                escapes = {"n": "\n", "r": "\r", "t": "\t", "\\": "\\", '"': '"', "'": "'", "0": "\0"}
                if nxt in escapes:
                    out.append(escapes[nxt])
                    i += 2
                    continue
            out.append(ch)
            i += 1
        return "".join(out)
    return raw


def _read_rust_str_field(block: str, field: str) -> str | None:
    m = re.search(
        rf'\b{re.escape(field)}\s*:\s*(r(#+)".*?"\2|"(?:\\.|[^"\\])*")',
        block,
        re.S,
    )
    return _strip_rust_str(m.group(1)) if m else None


def _read_bool_field(block: str, field: str) -> bool | None:
    m = re.search(rf"\b{re.escape(field)}\s*:\s*(true|false)\b", block)
    return m.group(1) == "true" if m else None


def _extract_cargo_meta(root: Path) -> dict[str, Any]:
    cargo = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    ws = cargo["workspace"]
    pkg = ws["package"]
    return {
        "compiler_version": pkg["version"],
        "rust_msrv": pkg["rust-version"],
        "rust_edition": pkg["edition"],
        "license": pkg["license"],
        "workspace_crates": list(ws["members"]),
    }


def _extract_editions(root: Path) -> dict[str, Any]:
    syn_lib = (root / "crates/slime-syntax/src/lib.rs").read_text(encoding="utf-8")
    m = re.search(r"pub const fn as_str\(self\).*?match self \{(.*?)\}", syn_lib, re.S)
    if not m:
        raise ValueError("could not locate Edition::as_str in crates/slime-syntax/src/lib.rs")
    editions = re.findall(r'=>\s*"([^"]+)"', m.group(1))
    manifest_rs = (root / "crates/slime-pkg/src/manifest.rs").read_text(encoding="utf-8")
    legacy_alias = "2026" if 'if raw == "2026"' in manifest_rs else None
    m_def = re.search(r'match pkg\.get\("edition"\)\s*\{\s*None\s*=>\s*\{.*?(Edition::V0[45])', manifest_rs, re.S)
    default_manifest_ed = {"Edition::V04": "0.4", "Edition::V05": "0.5"}.get(m_def.group(1), "unknown") if m_def else "unknown"
    standalone_ed = "0.5" if re.search(r"pub fn source_edition.*?unwrap_or\(Edition::V05\)", manifest_rs, re.S) else "unknown"
    return {
        "canonical": editions,
        "legacy_aliases": {legacy_alias: "0.4"} if legacy_alias else {},
        "manifest_default": default_manifest_ed,
        "standalone_default": standalone_ed,
    }


def _extract_keywords(root: Path) -> list[str]:
    token_rs = (root / "crates/slime-syntax/src/token.rs").read_text(encoding="utf-8")
    m = re.search(r"pub fn keyword\(word: &str\).*?match word \{(.*?)\}", token_rs, re.S)
    if not m:
        raise ValueError("could not locate TokenKind::keyword in crates/slime-syntax/src/token.rs")
    words = re.findall(r'"([A-Za-z_][A-Za-z0-9_]*)"\s*=>', m.group(1))
    return sorted(words)


def _extract_trap_codes(root: Path) -> list[dict[str, Any]]:
    mir_types = (root / "crates/slime-mir/src/types.rs").read_text(encoding="utf-8")
    m = re.search(r"pub enum TrapCode \{(.*?)\}", mir_types, re.S)
    if not m:
        raise ValueError("could not locate TrapCode in crates/slime-mir/src/types.rs")
    mir_rows = sorted(
        (int(num), name)
        for name, num in re.findall(r"\b([A-Za-z0-9_]+)\s*=\s*(\d+)", m.group(1))
    )
    abi_rs = (root / "crates/slime-interop/src/abi.rs").read_text(encoding="utf-8")
    am = re.search(r"pub enum TrapCode \{(.*?)\}", abi_rs, re.S)
    if not am:
        raise ValueError("could not locate TrapCode in crates/slime-interop/src/abi.rs")
    abi_by_num: dict[int, tuple[str, str]] = {}
    for doc, name, num in re.findall(
        r"(?:///([^\n]*)\n\s*)?([A-Za-z0-9_]+)\s*=\s*(\d+)", am.group(1)
    ):
        abi_by_num[int(num)] = (name, doc.strip())
    if 0 not in abi_by_num:
        raise ValueError("slime-interop::TrapCode missing code 0 (Ok)")
    abi_nonzero_nums = sorted(num for num in abi_by_num if num != 0)
    mir_nums = [num for num, _ in mir_rows]
    if mir_nums != abi_nonzero_nums:
        raise ValueError(
            f"TrapCode numeric mismatch between slime-mir ({mir_nums}) and slime-interop ({abi_nonzero_nums})"
        )
    ok_name, ok_doc = abi_by_num[0]
    rows = [{"code": 0, "mir_name": ok_name, "abi_name": ok_name, "meaning": ok_doc}]
    for num, mir_name in mir_rows:
        abi_name, doc = abi_by_num[num]
        rows.append({"code": num, "mir_name": mir_name, "abi_name": abi_name, "meaning": doc})
    return rows


def _extract_stdlib_modules(root: Path) -> list[dict[str, str]]:
    lib_rs = (root / "crates/slime-stdlib/src/lib.rs").read_text(encoding="utf-8")
    m = re.search(r"pub (?:const|static) ALL_MODULES.*?= &\[(.*?)\];", lib_rs, re.S)
    if not m:
        raise ValueError("could not locate ALL_MODULES in crates/slime-stdlib/src/lib.rs")
    mods = re.findall(
        r'StdModule\s*\{\s*name:\s*"([^"]+)",\s*path:\s*"([^"]+)",\s*layer:\s*StdLayer::(\w+),\s*edition:\s*Edition::(\w+)',
        m.group(1),
    )
    ed_map = {"V04": "0.4", "V05": "0.5"}
    return [
        {"name": name, "path": path, "layer": layer, "edition": ed_map.get(ed, ed)}
        for name, path, layer, ed in mods
    ]


def _extract_manifest_rows(root: Path, base_rel: str, pattern: str) -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    for path in sorted((root / base_rel).glob(pattern)):
        rel = path.relative_to(root).as_posix()
        data = tomllib.loads(path.read_text(encoding="utf-8"))
        pkg = data.get("package")
        if not pkg:
            continue
        raw_ed = pkg.get("edition")
        eff_ed = "0.4" if raw_ed in (None, "2026") else str(raw_ed)
        rows.append(
            {
                "manifest": rel,
                "name": pkg["name"],
                "version": pkg.get("version", "0.1.0"),
                "raw_edition": raw_ed if raw_ed is not None else "<omitted>",
                "effective_edition": eff_ed,
                "trusted": bool(pkg.get("trusted", False)),
                "targets": list(pkg.get("targets", ["native", "web"])),
                "links": list(pkg.get("links", [])),
            }
        )
    return rows


def _extract_cli_and_mcp(root: Path) -> tuple[list[dict[str, Any]], list[dict[str, Any]]]:
    cmds_dir = root / "crates/slime-cli/src/commands"
    commands: list[dict[str, Any]] = []
    mcp_tools: list[dict[str, Any]] = []
    for mod_rs in sorted(cmds_dir.glob("*/mod.rs")):
        text = mod_rs.read_text(encoding="utf-8")
        if "pub(crate) const COMMAND: CommandSpec" not in text:
            continue
        block_m = re.search(r"pub\(crate\) const COMMAND: CommandSpec = CommandSpec \{(.*?)\n\};", text, re.S)
        if not block_m:
            continue
        block = block_m.group(1)
        name = _read_rust_str_field(block, "name") or mod_rs.parent.name
        about = _read_rust_str_field(block, "about") or ""
        json_m = re.search(r"json:\s*JsonSpec::(\w+)", block)
        json_mode = json_m.group(1) if json_m else "Unknown"
        agent_m = re.search(r"agent:\s*Some\(AgentToolSpec \{(.*?)\n\s*\}\),", block, re.S)
        agent_name = None
        if agent_m:
            ab = agent_m.group(1)
            agent_name = _read_rust_str_field(ab, "name")
            agent_desc = _read_rust_str_field(ab, "description") or ""
            order_m = re.search(r"\border\s*:\s*(\d+)", ab)
            order = int(order_m.group(1)) if order_m else 999
            mcp_tools.append(
                {
                    "name": agent_name,
                    "command": name,
                    "order": order,
                    "description": " ".join(agent_desc.split()),
                }
            )
        commands.append(
            {
                "name": name,
                "about": " ".join(about.split()),
                "json_mode": json_mode,
                "mcp_tool": agent_name,
            }
        )
    commands.sort(key=lambda c: c["name"])
    mcp_tools.sort(key=lambda t: (t["order"], t["name"]))
    return commands, mcp_tools


def _extract_targets(root: Path) -> tuple[list[dict[str, Any]], list[str]]:
    llvm_targets = (root / "crates/slime-llvm/src/targets/mod.rs").read_text(encoding="utf-8")
    m = re.search(r"pub const TARGETS: &\[TargetDescriptor\] = &\[(.*?)\n\];", llvm_targets, re.S)
    if not m:
        raise ValueError("could not locate TARGETS in crates/slime-llvm/src/targets/mod.rs")
    targets: list[dict[str, Any]] = []
    for entry in re.findall(r"TargetDescriptor \{(.*?)\n    \}", m.group(1), re.S):
        tid = _read_rust_str_field(entry, "id")
        triple = _read_rust_str_field(entry, "triple")
        if not tid or not triple:
            continue
        def enum_val(field: str) -> str:
            em = re.search(rf"\b{field}\s*:\s*[A-Za-z0-9_]+::([A-Za-z0-9_]+)", entry)
            return em.group(1) if em else "?"
        targets.append(
            {
                "id": tid,
                "triple": triple,
                "arch": enum_val("arch"),
                "os": enum_val("os"),
                "env": enum_val("env"),
                "tier": enum_val("tier"),
                "runtime_id": _read_rust_str_field(entry, "runtime_id") or "",
                "linker": _read_rust_str_field(entry, "linker") or "",
                "usize_rule": enum_val("usize_rule"),
                "default_link_mode": enum_val("default_link_mode"),
                "supports_static_exe": _read_bool_field(entry, "supports_static_exe") is True,
                "supports_dynamic_exe": _read_bool_field(entry, "supports_dynamic_exe") is True,
            }
        )
    syn_targets = (root / "crates/slime-syntax/src/forms/targets/mod.rs").read_text(encoding="utf-8")
    syn_m = re.search(r"pub const TARGET_PROFILES.*?= &\[(.*?)\n\];", syn_targets, re.S)
    if not syn_m:
        syn_ids = re.findall(r'^\s*id:\s*"([^"]+)"', syn_targets, re.M)
    else:
        syn_ids = re.findall(r'\bid:\s*"([^"]+)"', syn_m.group(1))
    return targets, syn_ids


def _extract_cartridge_targets(root: Path) -> list[str]:
    build_rs = (root / "crates/slime-cli/src/commands/build/mod.rs").read_text(encoding="utf-8")
    match_m = re.search(r"target\s*=\s*match\s+t\.as_str\(\)\s*\{(.*?)\n\s*\};", build_rs, re.S)
    if not match_m:
        raise ValueError("could not locate `--target` match block in crates/slime-cli/src/commands/build/mod.rs")
    parsed_targets: list[str] = []
    for pat, _variant in re.findall(r'((?:"[^"]+"\s*(?:\|\s*"[^"]+"\s*)*))=>\s*BuildTarget::(\w+)', match_m.group(1)):
        first = re.search(r'"([^"]+)"', pat)
        if first:
            parsed_targets.append(first.group(1))
    if not parsed_targets:
        raise ValueError("no BuildTarget arms parsed in crates/slime-cli/src/commands/build/mod.rs")
    help_m = re.search(r'flags: &\[r##"--target"##\].*?help: r##"Target ([^"]+)"##', build_rs, re.S)
    if not help_m:
        raise ValueError("could not locate --target option help in crates/slime-cli/src/commands/build/mod.rs")
    help_targets = [t.strip() for t in help_m.group(1).split("|") if t.strip()]
    if parsed_targets != help_targets:
        raise ValueError(
            f"`--target` parser arms {parsed_targets} disagree with help text {help_targets}"
        )
    return parsed_targets


def _extract_workflow_targets(root: Path) -> dict[str, list[str]]:
    """Derive which target ids / OS jobs appear in `.github/workflows/*.yml` (presence only, never run status)."""
    wf_dir = root / ".github/workflows"
    if not wf_dir.is_dir():
        return {}
    found: dict[str, set[str]] = {}
    needles = (
        "linux-x86_64-gnu",
        "linux-arm64-gnu",
        "macos-arm64",
        "macos-x86_64",
        "windows-x86_64-msvc",
        "wasm32-unknown-unknown",
        "ubuntu-24.04",
        "windows-latest",
        "macos-latest",
    )
    for wf in sorted(wf_dir.glob("*.yml")):
        text = wf.read_text(encoding="utf-8")
        for needle in needles:
            if needle in text:
                found.setdefault(needle, set()).add(wf.name)
    return {k: sorted(v) for k, v in sorted(found.items())}


def _extract_diagnostics(root: Path) -> tuple[list[dict[str, str]], list[dict[str, str]]]:
    explain_rs = (root / "crates/slime-diagnostics/src/explain.rs").read_text(encoding="utf-8")
    cat_m = re.search(r"pub const ERROR_CATALOG: &\[ErrorExplanation\] = &\[(.*?)\n\];", explain_rs, re.S)
    if not cat_m:
        raise ValueError("could not locate ERROR_CATALOG in crates/slime-diagnostics/src/explain.rs")
    diags: list[dict[str, str]] = []
    for line in cat_m.group(1).splitlines():
        line = line.strip()
        if not line.startswith("ErrorExplanation {"):
            continue
        code = _read_rust_str_field(line, "code")
        phase = _read_rust_str_field(line, "phase") or ""
        kind_m = re.search(r"kind:\s*ExampleKind::(\w+)", line)
        kind = kind_m.group(1) if kind_m else "?"
        summary = _read_rust_str_field(line, "summary") or ""
        fix = _read_rust_str_field(line, "fix") or ""
        if code:
            diags.append({"code": code, "phase": phase, "kind": kind, "summary": summary, "fix": fix})

    top_m = re.search(r"pub const TOPICS: &\[TopicEntry\] = &\[(.*?)\n\];", explain_rs, re.S)
    topics: list[dict[str, str]] = []
    if top_m:
        for entry in re.findall(r"TopicEntry \{(.*?)\n    \}", top_m.group(1), re.S):
            name = _read_rust_str_field(entry, "name") or ""
            summary = _read_rust_str_field(entry, "summary") or ""
            if name:
                topics.append({"name": name, "summary": summary})
    return diags, topics


def _scan_emitted_codes(root: Path) -> set[str]:
    """Mirror crates/slime-cli/src/explain.rs:collect_codes_in_dir exactly."""
    emitted: set[str] = set()
    for dirpath, dirnames, filenames in os.walk(root / "crates"):
        dirnames[:] = [d for d in dirnames if d not in ("tests", "target")]
        for fn in filenames:
            if not fn.endswith(".rs") or fn in ("explain.rs", "render.rs", "fix.rs"):
                continue
            text = (Path(dirpath) / fn).read_text(encoding="utf-8", errors="ignore")
            i = 0
            n = len(text)
            while i < n:
                if text[i] == '"':
                    start = i + 1
                    i += 1
                    while i < n and text[i] != '"':
                        i += 2 if text[i] == "\\" else 1
                    lit = text[start:i]
                    is_num = len(lit) == 5 and lit[0] == "E" and lit[1:].isascii() and lit[1:].isdigit()
                    is_named = (
                        len(lit) >= 4
                        and lit.startswith("E_")
                        and all(c.isupper() or c == "_" or c.isdigit() for c in lit[2:])
                        and any(c.isupper() for c in lit[2:])
                    )
                    if is_num or is_named:
                        emitted.add(lit)
                i += 1
    return emitted


def _extract_abi_and_obligations(root: Path) -> dict[str, Any]:
    abi_h = (root / "runtime/slime-rt-abi/slime_abi_v1.h").read_text(encoding="utf-8")
    def macro_int(name: str) -> int:
        mm = re.search(rf"#define\s+{name}\s+(\d+)u?\b", abi_h)
        if not mm:
            raise ValueError(f"missing {name} in slime_abi_v1.h")
        return int(mm.group(1))
    prim_h = (root / "runtime/slime-rt-c/slime_primitives.h").read_text(encoding="utf-8")
    obligations: list[str] = []
    for line in prim_h.splitlines():
        if "@slime-obligation(" in line:
            cleaned = line.strip()
            if cleaned.startswith("/*"):
                cleaned = cleaned[2:]
            if cleaned.endswith("*/"):
                cleaned = cleaned[:-2]
            obligations.append(cleaned.strip())
    return {
        "abi_major": macro_int("SLIME_ABI_VERSION_MAJOR"),
        "abi_minor": macro_int("SLIME_ABI_VERSION_MINOR"),
        "abi_patch": macro_int("SLIME_ABI_VERSION_PATCH"),
        "obligation_count": len(obligations),
        "obligations": obligations,
    }


def _extract_core_slime_rules(root: Path) -> list[dict[str, str]]:
    core_md = (root / "formal/semantics/CORE-SLIME.md").read_text(encoding="utf-8")
    return [
        {"id": rid, "title": title.strip()}
        for rid, title in re.findall(r"^### (R\d+)\s+—\s+(.+)$", core_md, re.M)
    ]


def _extract_conformance_summary(root: Path) -> dict[str, Any]:
    table = tomllib.loads((root / "conformance/table.toml").read_text(encoding="utf-8"))
    rows = table.get("rows", [])
    backends = list(table.get("backends", ()))
    by_backend: dict[str, dict[str, int]] = {}
    for b in backends:
        works = sum(1 for r in rows if r["cells"][b]["status"] == "works")
        refused = sum(1 for r in rows if r["cells"][b]["status"] != "works")
        by_backend[b] = {"works": works, "refused": refused}
    return {
        "schema": table.get("schema"),
        "total_rows": len(rows),
        "feature_rows": sum(1 for r in rows if r.get("kind") == "feature"),
        "library_rows": sum(1 for r in rows if r.get("kind") == "library"),
        "gap_count": len(table.get("gaps", [])),
        "backends": by_backend,
        "row_ids": sorted(r["id"] for r in rows),
    }


def _extract_spec_headings(root: Path) -> dict[str, str]:
    """Extract heading anchors for `docs/spec/*.md` and `docs/spec/reference/*.md`."""
    rules: dict[str, str] = {}
    paths = sorted((root / "docs/spec").glob("*.md")) + sorted((root / "docs/spec/reference").glob("*.md"))
    for path in paths:
        stem = path.name[:2]
        seen: dict[str, int] = {}
        fence = False
        for line in path.read_text(encoding="utf-8").splitlines():
            if line.startswith("```"):
                fence = not fence
                continue
            if fence:
                continue
            m = re.match(r"^(#{2,4})\s+(.*?)\s*#*$", line)
            if not m:
                continue
            title = m.group(2).strip()
            num = re.match(r"^(\d+(?:\.\d+)*)\.?\s", title)
            slug = num.group(1) if num else re.sub(r"[^a-z0-9]+", "-", title.lower()).strip("-")
            if not slug:
                continue
            key = f"{stem}#{slug}"
            if key in rules:
                seen[key] = seen.get(key, 0) + 1
                key = f"{key}-{seen[key]}"
            rules[key] = title
    return rules


def collect_facts(root: Path = ROOT) -> dict[str, Any]:
    cargo = _extract_cargo_meta(root)
    editions = _extract_editions(root)
    keywords = _extract_keywords(root)
    trap_codes = _extract_trap_codes(root)
    stdlib_modules = _extract_stdlib_modules(root)
    packages = _extract_manifest_rows(root, "packages", "*/slime.toml")
    apps = _extract_manifest_rows(root, "apps", "**/slime.toml")
    commands, mcp_tools = _extract_cli_and_mcp(root)
    targets, syntax_target_ids = _extract_targets(root)
    cartridge_targets = _extract_cartridge_targets(root)
    workflow_targets = _extract_workflow_targets(root)
    diagnostics, topics = _extract_diagnostics(root)
    abi = _extract_abi_and_obligations(root)
    core_slime_rules = _extract_core_slime_rules(root)
    conformance = _extract_conformance_summary(root)
    return {
        "schema": "slime-spec-facts/1",
        "cargo": cargo,
        "editions": editions,
        "keywords": keywords,
        "trap_codes": trap_codes,
        "stdlib_modules": stdlib_modules,
        "packages": packages,
        "apps": apps,
        "cli_commands": commands,
        "mcp_tools": mcp_tools,
        "targets": targets,
        "syntax_target_ids": syntax_target_ids,
        "cartridge_targets": cartridge_targets,
        "workflow_targets": workflow_targets,
        "diagnostics": diagnostics,
        "topics": topics,
        "abi": abi,
        "core_slime_rules": core_slime_rules,
        "conformance": conformance,
    }


def _md_esc(text: str) -> str:
    return text.replace("|", "\\|").replace("\n", " ").strip()


def _render_diagnostics_md(facts: dict[str, Any]) -> str:
    diags = facts["diagnostics"]
    by_phase: dict[str, list[dict[str, str]]] = {}
    for d in diags:
        by_phase.setdefault(d["phase"].split("/")[0] or "other", []).append(d)
    lines = [
        "# Generated Catalog — Diagnostics",
        "",
        "> Generated by `python3 tools/spec_facts.py --write`. Do not edit by hand.",
        "",
        f"Compiler version: `{facts['cargo']['compiler_version']}` · Cataloged codes: **{len(diags)}** · Topics: **{len(facts['topics'])}**",
        "",
        "## Summary by Phase",
        "",
        "| Phase Group | Count |",
        "| :--- | ---: |",
    ]
    for phase in sorted(by_phase):
        lines.append(f"| `{phase}` | {len(by_phase[phase])} |")
    lines.extend([
        "",
        "## Diagnostic Codes",
        "",
        "| Code | Phase | Example Kind | Summary | Fix |",
        "| :--- | :--- | :--- | :--- | :--- |",
    ])
    for d in diags:
        lines.append(
            f"| `{d['code']}` | `{d['phase']}` | `{d['kind']}` | {_md_esc(d['summary'])} | {_md_esc(d['fix'])} |"
        )
    lines.extend([
        "",
        "## `slime explain` Topics",
        "",
        "| Topic | Summary |",
        "| :--- | :--- |",
    ])
    for t in facts["topics"]:
        lines.append(f"| `{t['name']}` | {_md_esc(t['summary'])} |")
    return "\n".join(lines) + "\n"


def _target_lifecycle(
    tier: str,
    tid: str,
    workflow_targets: dict[str, list[str]],
) -> tuple[str, str, str, str, str, str, str]:
    """Derive parse/check/emit/link/run/debug/qualify status from tier and `.github/workflows/*.yml` presence only."""
    has_wf = tid in workflow_targets
    if tid == "linux-x86_64-gnu":
        wf = "ubuntu-24.04" in workflow_targets
        return ("yes", "yes", "yes", "workflow" if wf else "declared", "unverified-static", "symbols", "ci-workflow" if wf else "declared")
    if tid == "macos-arm64":
        return ("yes", "yes", "yes", "workflow" if has_wf else "declared", "unverified-static", "symbols", "ci-workflow" if has_wf else "declared")
    if tid == "windows-x86_64-msvc":
        return ("yes", "yes", "yes", "workflow" if has_wf else "declared", "unverified-static", "symbols", "ci-workflow" if has_wf else "declared")
    if tid in ("macos-x86_64", "linux-arm64-gnu"):
        return ("yes", "yes", "yes", "cross-workflow" if has_wf else "cross-declared", "unverified-static", "partial", "open-hardware")
    if tid == "wasm32-browser":
        wf = "wasm32-unknown-unknown" in workflow_targets
        return ("yes", "yes", "yes", "workflow" if wf else "declared", "unverified-static", "wasm-sym", "open-safari")
    if tier == "Tier1":
        return ("yes", "yes", "yes", "host-sdk", "unqualified", "partial", "blocked-machine")
    if tier == "Tier2":
        return ("yes", "yes", "yes", "sysroot", "unqualified", "partial", "blocked-machine")
    return ("yes", "yes", "yes", "external", "unqualified", "limited", "blocked-machine")


def _render_targets_md(facts: dict[str, Any]) -> str:
    targets = facts["targets"]
    cart = facts["cartridge_targets"]
    wf_targets = facts.get("workflow_targets", {})
    lines = [
        "# Generated Catalog — Target Matrix",
        "",
        "> Generated by `python3 tools/spec_facts.py --write`. Do not edit by hand.",
        "",
        f"Compiler version: `{facts['cargo']['compiler_version']}` · Target descriptors (`TARGETS`): **{len(targets)}** · CLI `--target` modes: **{len(cart)}**",
        "",
        "## CLI `--target` Cartridge & Build Modes",
        "",
        ", ".join(f"`{t}`" for t in cart),
        "",
        "## Compiler Target Descriptors (`crates/slime-llvm/src/targets/mod.rs`)",
        "",
        "| Target ID | Triple | Arch | OS | ABI Env | Tier | `usize` | Link | Static/Dyn | Runtime | Parse | Check | Emit | Link Step | Run | Debug | Qualify |",
        "| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |",
    ]
    for t in targets:
        p, c, e, lk, rn, db, q = _target_lifecycle(t["tier"], t["id"], wf_targets)
        sd = f"{'Y' if t['supports_static_exe'] else 'N'}/{'Y' if t['supports_dynamic_exe'] else 'N'}"
        lines.append(
            f"| `{t['id']}` | `{t['triple']}` | `{t['arch']}` | `{t['os']}` | `{t['env']}` | `{t['tier']}` | "
            f"`{t['usize_rule']}` | `{t['default_link_mode']}` | `{sd}` | `{t['runtime_id']}` | "
            f"{p} | {c} | {e} | {lk} | {rn} | {db} | {q} |"
        )
    lines.extend([
        "",
        "Status legend: `ci-workflow` means a GitHub Actions workflow references that target/runner in this repo; it does **not** assert that the latest remote CI run is green. `unverified-static` indicates live execution status is not read from remote CI by `spec_facts.py`. `blocked-machine` / `open-hardware` / `open-safari` indicate targets without physical hardware verification in this repository snapshot.",
    ])
    return "\n".join(lines) + "\n"


def _render_cli_and_mcp_md(facts: dict[str, Any]) -> str:
    cmds = facts["cli_commands"]
    tools = facts["mcp_tools"]
    lines = [
        "# Generated Catalog — CLI Subcommands and MCP Tools",
        "",
        "> Generated by `python3 tools/spec_facts.py --write`. Do not edit by hand.",
        "",
        f"Compiler version: `{facts['cargo']['compiler_version']}` · CLI subcommands: **{len(cmds)}** · MCP tools: **{len(tools)}**",
        "",
        "## CLI Subcommands (`crates/slime-cli/src/commands/`)",
        "",
        "| Subcommand | JSON Mode | MCP Tool | Summary |",
        "| :--- | :--- | :--- | :--- |",
    ]
    for c in cmds:
        tool = f"`{c['mcp_tool']}`" if c["mcp_tool"] else "—"
        lines.append(f"| `{c['name']}` | `{c['json_mode']}` | {tool} | {_md_esc(c['about'])} |")
    lines.extend([
        "",
        "## MCP Tools (`slime mcp`)",
        "",
        "| Order | Tool | Backed Command | Description |",
        "| ---: | :--- | :--- | :--- |",
    ])
    for t in tools:
        lines.append(f"| {t['order']} | `{t['name']}` | `{t['command']}` | {_md_esc(t['description'])} |")
    return "\n".join(lines) + "\n"


def _render_stdlib_and_packages_md(facts: dict[str, Any]) -> str:
    mods = facts["stdlib_modules"]
    pkgs = facts["packages"]
    apps = facts["apps"]
    v04_mods = sum(1 for m in mods if m["edition"] == "0.4")
    v05_mods = sum(1 for m in mods if m["edition"] == "0.5")
    lines = [
        "# Generated Catalog — Standard Library, Packages, and Apps",
        "",
        "> Generated by `python3 tools/spec_facts.py --write`. Do not edit by hand.",
        "",
        f"Embedded `std.*` modules: **{len(mods)}** (`0.4`: {v04_mods}, `0.5`: {v05_mods}) · "
        f"Packages under `packages/`: **{len(pkgs)}** · App manifests under `apps/`: **{len(apps)}**",
        "",
        "## Embedded Standard Library (`crates/slime-stdlib/src/lib.rs`)",
        "",
        "| Module | Path | Layer | Edition |",
        "| :--- | :--- | :--- | :--- |",
    ]
    for m in mods:
        lines.append(f"| `std.{m['name']}` | `{m['path']}` | `{m['layer']}` | `{m['edition']}` |")
    lines.extend([
        "",
        "## Repository Packages (`packages/*/slime.toml`)",
        "",
        "| Package | Version | Manifest Edition | Effective Edition | Trusted | Targets | Links |",
        "| :--- | :--- | :--- | :--- | :--- | :--- | :--- |",
    ])
    for p in pkgs:
        links = ", ".join(f"`{x}`" for x in p["links"]) if p["links"] else "—"
        targs = ", ".join(f"`{x}`" for x in p["targets"])
        lines.append(
            f"| `{p['name']}` | `{p['version']}` | `{p['raw_edition']}` | `{p['effective_edition']}` | "
            f"`{'yes' if p['trusted'] else 'no'}` | {targs} | {links} |"
        )
    lines.extend([
        "",
        "## App Manifests (`apps/**/slime.toml`)",
        "",
        "| Manifest | Package | Version | Manifest Edition | Effective Edition | Trusted |",
        "| :--- | :--- | :--- | :--- | :--- | :--- |",
    ])
    for a in apps:
        lines.append(
            f"| `{a['manifest']}` | `{a['name']}` | `{a['version']}` | `{a['raw_edition']}` | "
            f"`{a['effective_edition']}` | `{'yes' if a['trusted'] else 'no'}` |"
        )
    return "\n".join(lines) + "\n"


def _render_trap_codes_and_abi_md(facts: dict[str, Any]) -> str:
    abi = facts["abi"]
    lines = [
        "# Generated Catalog — Runtime Trap Codes, ABI Version, and Trusted Obligations",
        "",
        "> Generated by `python3 tools/spec_facts.py --write`. Do not edit by hand.",
        "",
        f"Compiler version: `{facts['cargo']['compiler_version']}` · "
        f"C ABI version (`slime_abi_v1.h`): **`{abi['abi_major']}.{abi['abi_minor']}.{abi['abi_patch']}`** · "
        f"Trap codes: **0..={facts['trap_codes'][-1]['code']}** · "
        f"Trusted obligations (`slime_primitives.h`): **{abi['obligation_count']}**",
        "",
        "## Standardized Runtime Trap Codes (`TrapCode`)",
        "",
        "| Code | MIR Name (`slime-mir`) | ABI Name (`slime-interop`) | Meaning |",
        "| ---: | :--- | :--- | :--- |",
    ]
    for r in facts["trap_codes"]:
        lines.append(f"| `{r['code']}` | `{r['mir_name']}` | `{r['abi_name']}` | {_md_esc(r['meaning'])} |")
    lines.extend([
        "",
        "## Reserved Keywords (`crates/slime-syntax/src/token.rs`)",
        "",
        f"Count: **{len(facts['keywords'])}**",
        "",
        "```text",
        " ".join(facts["keywords"]),
        "```",
        "",
        "## Trusted Operations Obligations (`runtime/slime-rt-c/slime_primitives.h`)",
        "",
    ])
    for i, ob in enumerate(abi["obligations"], 1):
        lines.append(f"{i}. `{ob}`")
    return "\n".join(lines) + "\n"


def _format_keyword_grid(keywords: list[str], cols: int = 6) -> str:
    rows = []
    for i in range(0, len(keywords), cols):
        chunk = keywords[i : i + cols]
        rows.append("".join(w.ljust(12) for w in chunk).rstrip())
    return "```text\n" + "\n".join(rows) + "\n```"


def _render_inline_blocks(facts: dict[str, Any]) -> dict[str, str]:
    ed = facts["editions"]
    conf = facts["conformance"]
    return {
        "spec_keywords": _format_keyword_grid(facts["keywords"]),
        "spec_overview_facts": (
            f"Compiler version: **`{facts['cargo']['compiler_version']}`** (independent of language editions "
            f"{', '.join(f'`{e}`' for e in ed['canonical'])}; legacy manifest alias `\"2026\"` maps to `\"0.4\"`; "
            f"omitted package `edition` defaults to `\"{ed['manifest_default']}\"`, standalone files default to `\"{ed['standalone_default']}\"`). "
            f"Workspace crates: **{len(facts['cargo']['workspace_crates'])}** · "
            f"Keywords: **{len(facts['keywords'])}** · "
            f"Embedded `std.*` modules: **{len(facts['stdlib_modules'])}** · "
            f"Packages: **{len(facts['packages'])}** · "
            f"App manifests: **{len(facts['apps'])}** · "
            f"CLI subcommands: **{len(facts['cli_commands'])}** · "
            f"MCP tools: **{len(facts['mcp_tools'])}** · "
            f"Target profiles: **{len(facts['targets'])}** · "
            f"Diagnostics: **{len(facts['diagnostics'])}** · "
            f"C ABI: **`{facts['abi']['abi_major']}.{facts['abi']['abi_minor']}.{facts['abi']['abi_patch']}`** · "
            f"Trusted obligations: **{facts['abi']['obligation_count']}** · "
            f"Conformance rows: **{conf['total_rows']}** ({conf['feature_rows']} feature, {conf['library_rows']} library)."
        ),
        "skill_keywords": (
            f"- **Keywords ({len(facts['keywords'])}):** `" + " ".join(facts["keywords"]) + "`."
        ),
        "skill_stdlib_heading": f"## 9. Standard Library (`std/`, {len(facts['stdlib_modules'])} Embedded Modules)",
        "skill_stdlib_list": (
            "Import with `use std.<module>.*` or `use std.<module>.{...}`:\n"
            + ", ".join(f"`{m['name']}`" for m in facts["stdlib_modules"])
            + "."
        ),
        "skill_mcp_tools": (
            f"  - `slime mcp` ({len(facts['mcp_tools'])} tools) — "
            + ", ".join(f"`{t['name']}`" for t in facts["mcp_tools"])
            + "."
        ),
    }


def _render_rule_index_md(rules_data: dict[str, Any], facts: dict[str, Any]) -> str:
    rules = rules_data.get("rules", [])
    lines = [
        "# Generated Catalog — Numbered Specification Rule Index",
        "",
        "> Generated from `docs/spec/rules.toml` and verified by `python3 tools/spec_facts.py --check`. Do not edit by hand.",
        "",
        f"Compiler version: `{facts['cargo']['compiler_version']}` · Numbered rules: **{len(rules)}** · "
        f"Core Slime rules: **{len(facts['core_slime_rules'])}** (`R1`–`R{len(facts['core_slime_rules'])}`)",
        "",
        "| Rule ID | Spec Anchor | Stability | Core Slime | Conformance Rows | Diagnostics | Test Files | Summary |",
        "| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |",
    ]
    for r in rules:
        core = ", ".join(f"`{c}`" for c in r.get("core_slime", [])) or f"N/A ({_md_esc(r.get('core_na_reason', 'outside Core Slime v1'))})"
        conf = ", ".join(f"`{c}`" for c in r.get("conformance_rows", [])) or "—"
        diags = ", ".join(f"`{d}`" for d in r.get("diagnostics", [])) or "—"
        tests = ", ".join(f"`{t}`" for t in r.get("tests", [])) or "—"
        anchors = ", ".join(f"`{a}`" for a in r.get("spec_anchors", []))
        lines.append(
            f"| `{r['id']}` | {anchors} | `{r['stability']}` | {core} | {conf} | {diags} | {tests} | {_md_esc(r['summary'])} |"
        )
    return "\n".join(lines) + "\n"


def _expected_generated_files(facts: dict[str, Any], rules_data: dict[str, Any]) -> dict[str, str]:
    slim_facts = dict(facts)
    slim_conf = dict(facts["conformance"])
    slim_conf.pop("row_ids", None)
    slim_facts["conformance"] = slim_conf
    return {
        "facts.json": json.dumps(slim_facts, indent=2, sort_keys=True) + "\n",
        "diagnostics.md": _render_diagnostics_md(facts),
        "targets.md": _render_targets_md(facts),
        "cli-and-mcp.md": _render_cli_and_mcp_md(facts),
        "stdlib-and-packages.md": _render_stdlib_and_packages_md(facts),
        "trap-codes-and-abi.md": _render_trap_codes_and_abi_md(facts),
        "rule-index.md": _render_rule_index_md(rules_data, facts),
    }


def _is_test_or_proof_path(rel: str) -> bool:
    p = rel.replace("\\", "/")
    name = p.rsplit("/", 1)[-1]
    return (
        "/tests/" in p
        or p.startswith("tests/")
        or name.startswith("test_") and name.endswith(".py")
        or name.endswith("_test.py")
        or p.endswith(".lean")
        or p in ("runtime/contracts/check_contracts.py", "runtime/contracts/run_sanitizers.py")
    )


def _check_rules_toml(root: Path, facts: dict[str, Any], rules_data: dict[str, Any]) -> list[str]:
    errors: list[str] = []
    headings = _extract_spec_headings(root)
    core_ids = {r["id"] for r in facts["core_slime_rules"]}
    conf_ids = set(facts["conformance"]["row_ids"])
    diag_ids = {d["code"] for d in facts["diagnostics"]}
    valid_stability = {"stable", "evolving", "experimental", "internal"}

    rules = rules_data.get("rules", [])
    if not rules:
        return ["docs/spec/rules.toml contains no [[rules]] entries"]

    seen_ids: set[str] = set()
    covered_headings: set[str] = set()
    for r in rules:
        rid = r.get("id", "")
        if not RULE_ID_RE.match(rid):
            errors.append(f"rules.toml: invalid rule id `{rid}` (expected SL-AAA-NNN)")
        if rid in seen_ids:
            errors.append(f"rules.toml: duplicate rule id `{rid}`")
        seen_ids.add(rid)
        if r.get("stability") not in valid_stability:
            errors.append(f"rules.toml: `{rid}` invalid stability `{r.get('stability')}`")
        if not r.get("summary", "").strip():
            errors.append(f"rules.toml: `{rid}` missing summary")
        anchors = r.get("spec_anchors", [])
        if not anchors:
            errors.append(f"rules.toml: `{rid}` missing spec_anchors")
        for a in anchors:
            if a in headings:
                covered_headings.add(a)
            else:
                errors.append(f"rules.toml: `{rid}` references unknown spec anchor `{a}`")
        for cs in r.get("core_slime", []):
            if cs not in core_ids:
                errors.append(f"rules.toml: `{rid}` references unknown Core Slime rule `{cs}`")
        if not r.get("core_slime") and not r.get("core_na_reason"):
            errors.append(f"rules.toml: `{rid}` must list core_slime or core_na_reason")
        for row in r.get("conformance_rows", []):
            if row not in conf_ids:
                errors.append(f"rules.toml: `{rid}` references unknown conformance row `{row}`")
        for d in r.get("diagnostics", []):
            if d not in diag_ids:
                errors.append(f"rules.toml: `{rid}` references unknown diagnostic `{d}`")
        tests = r.get("tests", [])
        if not tests:
            errors.append(f"rules.toml: `{rid}` must reference at least one test file")
        for t in tests:
            if not (root / t).exists():
                errors.append(f"rules.toml: `{rid}` references missing test path `{t}`")
            elif not _is_test_or_proof_path(t):
                errors.append(f"rules.toml: `{rid}` test path `{t}` is not a test or proof file")

    uncovered = sorted(set(headings) - covered_headings)
    if uncovered:
        errors.append(f"rules.toml: uncovered docs/spec heading(s): {uncovered}")

    # Every exact SL-XXX-NNN rule citation across non-generated spec docs must resolve in rules.toml.
    spec_docs = sorted((root / "docs/spec").glob("*.md")) + sorted((root / "docs/spec/reference").glob("*.md"))
    for path in spec_docs:
        rel = path.relative_to(root).as_posix()
        in_fence = False
        for idx, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
            if line.lstrip().startswith("```"):
                in_fence = not in_fence
                continue
            if in_fence:
                continue
            for cited in re.findall(r"\bSL-[A-Z]{3}-\d{3}\b", line):
                if cited not in seen_ids:
                    errors.append(f"{rel}:{idx}: dangling rule citation `{cited}` missing from docs/spec/rules.toml")
    return errors


def _check_prose_contradictions(root: Path, facts: dict[str, Any]) -> list[str]:
    errors: list[str] = []
    ver = facts["cargo"]["compiler_version"]
    kw_n = len(facts["keywords"])
    std_n = len(facts["stdlib_modules"])
    pkg_n = len(facts["packages"])
    mcp_n = len(facts["mcp_tools"])

    paths: list[Path] = []
    for pat in PROSE_GLOBS:
        paths.extend(sorted(root.glob(pat)))

    for path in paths:
        rel = path.relative_to(root).as_posix()
        text = path.read_text(encoding="utf-8")
        # Ignore fenced code blocks when checking prose claims.
        non_code_lines: list[tuple[int, str]] = []
        in_fence = False
        for idx, line in enumerate(text.splitlines(), 1):
            if line.lstrip().startswith("```"):
                in_fence = not in_fence
                continue
            if not in_fence:
                non_code_lines.append((idx, line))
        for idx, line in non_code_lines:
            # Skip explicit historical lines discussing prior versions.
            for m in re.finditer(r"\(compiler (0\.\d+\.\d+)\)", line):
                if m.group(1) != ver:
                    errors.append(f"{rel}:{idx}: stale compiler version `{m.group(1)}` (expected `{ver}`)")
            for m in re.finditer(r"This specification covers compiler `([^`]+)`", line):
                if m.group(1) != ver:
                    errors.append(f"{rel}:{idx}: stale compiler version `{m.group(1)}` (expected `{ver}`)")
            for m in re.finditer(r"(\d+)\s+reserved keywords\b", line, re.I):
                if int(m.group(1)) != kw_n:
                    errors.append(f"{rel}:{idx}: stale keyword count `{m.group(1)}` (expected `{kw_n}`)")
            for m in re.finditer(r"\bKeywords\s*\((\d+)\)", line):
                if int(m.group(1)) != kw_n:
                    errors.append(f"{rel}:{idx}: stale keyword count `{m.group(1)}` (expected `{kw_n}`)")
            for m in re.finditer(r"Embedded standard-library modules \(`(\d+)` modules", line):
                if int(m.group(1)) != std_n:
                    errors.append(f"{rel}:{idx}: stale stdlib module count `{m.group(1)}` (expected `{std_n}`)")
            for m in re.finditer(r"`std/`,\s*(\d+)\s+(?:Embedded\s+)?Modules\)", line):
                if int(m.group(1)) != std_n:
                    errors.append(f"{rel}:{idx}: stale stdlib module count `{m.group(1)}` (expected `{std_n}`)")
            for m in re.finditer(r"`(\d+)`\s+capability-sandboxed packages", line):
                if int(m.group(1)) != pkg_n:
                    errors.append(f"{rel}:{idx}: stale package count `{m.group(1)}` (expected `{pkg_n}`)")
            for m in re.finditer(r"\b(\d+)-tool\s+(?:`?slime mcp`?|stdio JSON-RPC)", line):
                if int(m.group(1)) != mcp_n:
                    errors.append(f"{rel}:{idx}: stale MCP tool count `{m.group(1)}` (expected `{mcp_n}`)")
    return errors


def _apply_inline_blocks(root: Path, blocks: dict[str, str], write: bool) -> list[str]:
    errors: list[str] = []
    paths: list[Path] = []
    for pat in PROSE_GLOBS:
        paths.extend(sorted(root.glob(pat)))
    for path in paths:
        rel = path.relative_to(root).as_posix()
        text = path.read_text(encoding="utf-8")
        def repl(m: re.Match[str]) -> str:
            name = m.group(2)
            if name not in blocks:
                errors.append(f"{rel}: unknown generated inline block `{name}`")
                return m.group(0)
            return f"{m.group(1)}\n{blocks[name]}\n{m.group(4)}"
        updated = INLINE_MARKER_RE.sub(repl, text)
        if updated != text:
            if write:
                path.write_text(updated, encoding="utf-8")
            else:
                errors.append(f"{rel}: inline generated block is stale; run `python3 tools/spec_facts.py --write`")
    return errors


def run_check(root: Path = ROOT) -> list[str]:
    errors: list[str] = []
    facts = collect_facts(root)
    rules_path = root / "docs/spec/rules.toml"
    if not rules_path.is_file():
        return ["missing docs/spec/rules.toml"]
    rules_data = tomllib.loads(rules_path.read_text(encoding="utf-8"))

    # 1. Target parity between slime-llvm and slime-syntax.
    llvm_ids = [t["id"] for t in facts["targets"]]
    syn_ids = facts["syntax_target_ids"]
    if llvm_ids != syn_ids:
        errors.append(f"target profile mismatch: slime-llvm has {len(llvm_ids)} ids, slime-syntax has {len(syn_ids)} ids")

    # 2. Diagnostic catalog completeness across crates/.
    catalog_codes = {d["code"] for d in facts["diagnostics"]}
    dupes = len(facts["diagnostics"]) - len(catalog_codes)
    if dupes:
        errors.append(f"ERROR_CATALOG contains {dupes} duplicate code(s)")
    missing_codes = sorted(_scan_emitted_codes(root) - catalog_codes)
    if missing_codes:
        errors.append(f"diagnostic codes emitted in crates/ missing from ERROR_CATALOG: {missing_codes}")

    # 3. Generated files exact byte match.
    gen_dir = root / "docs/spec/generated"
    expected = _expected_generated_files(facts, rules_data)
    for name, content in expected.items():
        p = gen_dir / name
        if not p.is_file():
            errors.append(f"missing generated file docs/spec/generated/{name}; run `python3 tools/spec_facts.py --write`")
        elif p.read_text(encoding="utf-8") != content:
            errors.append(f"stale generated file docs/spec/generated/{name}; run `python3 tools/spec_facts.py --write`")

    # 4. Inline generated blocks, prose contradictions, and rules.toml integrity.
    errors.extend(_apply_inline_blocks(root, _render_inline_blocks(facts), write=False))
    errors.extend(_check_prose_contradictions(root, facts))
    errors.extend(_check_rules_toml(root, facts, rules_data))
    return errors


def run_write(root: Path = ROOT) -> int:
    facts = collect_facts(root)
    rules_path = root / "docs/spec/rules.toml"
    rules_data = tomllib.loads(rules_path.read_text(encoding="utf-8")) if rules_path.is_file() else {"rules": []}
    gen_dir = root / "docs/spec/generated"
    gen_dir.mkdir(parents=True, exist_ok=True)
    expected = _expected_generated_files(facts, rules_data)
    for name, content in expected.items():
        (gen_dir / name).write_text(content, encoding="utf-8")
    errors = _apply_inline_blocks(root, _render_inline_blocks(facts), write=True)
    if errors:
        for e in errors:
            print(f"ERROR: {e}", file=sys.stderr)
        return 1
    print(
        f"wrote {len(expected)} generated spec files "
        f"(compiler={facts['cargo']['compiler_version']}, keywords={len(facts['keywords'])}, "
        f"stdlib={len(facts['stdlib_modules'])}, packages={len(facts['packages'])}, "
        f"cli={len(facts['cli_commands'])}, mcp={len(facts['mcp_tools'])}, "
        f"targets={len(facts['targets'])}, diagnostics={len(facts['diagnostics'])}, "
        f"rules={len(rules_data.get('rules', []))})"
    )
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description="Generate or verify Slime specification facts.")
    mode = ap.add_mutually_exclusive_group(required=True)
    mode.add_argument("--write", action="store_true", help="Regenerate docs/spec/generated/* and inline blocks.")
    mode.add_argument("--check", action="store_true", help="Verify generated facts and detect contradictions.")
    args = ap.parse_args()
    if args.write:
        return run_write(ROOT)
    errors = run_check(ROOT)
    if errors:
        print("FAIL: spec facts contradiction check failed:", file=sys.stderr)
        for e in errors:
            print(f"  - {e}", file=sys.stderr)
        return 1
    facts = collect_facts(ROOT)
    print(
        f"OK: spec facts verified "
        f"(compiler={facts['cargo']['compiler_version']}, keywords={len(facts['keywords'])}, "
        f"stdlib={len(facts['stdlib_modules'])}, packages={len(facts['packages'])}, "
        f"cli={len(facts['cli_commands'])}, mcp={len(facts['mcp_tools'])}, "
        f"targets={len(facts['targets'])}, diagnostics={len(facts['diagnostics'])})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
