#!/usr/bin/env python3
"""Generate docs/v0.0.7-api-reference.md from contracts/v007_ops.toml.

Usage:
    python3 -B tools/gen_v007_api_docs.py          # write docs/v0.0.7-api-reference.md
    python3 -B tools/gen_v007_api_docs.py --check  # exit non-zero if doc drifted
"""
from __future__ import annotations

import argparse
import difflib
import sys
import tomllib
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CONTRACT_PATH = ROOT / "contracts" / "v007_ops.toml"
OUT_PATH = ROOT / "docs" / "v0.0.7-api-reference.md"
BACKENDS = ("vm", "cranelift", "llvm", "wasm")
CAP_ORDER = ("Clock", "Fs", "Net", "Db", "Chan", "Task")


def md_code(value: object) -> str:
    return f"`{value}`"


def md_escape(value: object) -> str:
    return str(value).replace("|", "\\|")


def example_link(rel_path: str | None) -> str:
    if not rel_path:
        return "—"
    full = ROOT / rel_path
    if not full.is_file():
        raise FileNotFoundError(f"contract references missing example: {rel_path}")
    return f"[{Path(rel_path).name}](../{rel_path})"


def render_kv_table(title: str, rows: dict[str, object], key_col: str, val_col: str) -> list[str]:
    lines = [f"## {title}", "", f"| {key_col} | {val_col} |", "|---|---:|"]
    for key, val in sorted(rows.items(), key=lambda kv: (int(kv[1]), kv[0])):
        lines.append(f"| {md_code(key)} | {val} |")
    lines.append("")
    return lines


def render_types(types: dict[str, dict[str, object]]) -> list[str]:
    lines = ["## Types and Error Enums", ""]
    for name, spec in types.items():
        generics = spec.get("generic")
        heading = f"`{name}<{', '.join(generics)}>`" if generics else f"`{name}`"
        attrs = [f"kind: `{spec['kind']}`", f"since: `{spec['since']}`"]
        if spec.get("copy"):
            attrs.append("`@copy`")
        lines.append(f"### {heading}")
        lines.append("")
        lines.append(", ".join(attrs) + ".")
        if note := spec.get("note"):
            lines.extend(["", str(note)])
        if variants := spec.get("variants"):
            lines.extend(["", "Variants: " + ", ".join(md_code(v) for v in variants)])
        if fields := spec.get("fields"):
            lines.extend(["", "Fields: " + ", ".join(md_code(f) for f in fields)])
        lines.append("")
    return lines


def render_handles(handles: dict[str, dict[str, object]]) -> list[str]:
    lines = [
        "## Linear Handles",
        "",
        "| Handle | Capability | Linear | Copy | Send | Drop / Finalization Policy | C ABI Representation |",
        "|---|---|---:|---:|---:|---|---|",
    ]
    for name, spec in handles.items():
        lines.append(
            f"| {md_code(name)} | {md_code(spec['cap'])} | {spec['linear']} | {spec['copy']} | "
            f"{spec['send']} | {md_code(spec['drop_policy'])} | {md_escape(spec['c_abi_handle'])} |"
        )
    lines.append("")
    return lines


def render_ops(ops: list[dict[str, object]]) -> list[str]:
    by_cap: dict[str, list[dict[str, object]]] = defaultdict(list)
    for op in ops:
        by_cap[str(op["cap"])].append(op)

    ordered_caps = [c for c in CAP_ORDER if c in by_cap]
    ordered_caps.extend(sorted(c for c in by_cap if c not in CAP_ORDER))

    lines = [
        "## Operations Catalog",
        "",
        f"Total operations: **{len(ops)}** across **{len(ordered_caps)}** capabilities.",
        "",
        "| Capability | Ops | `active` | `planned_v007` |",
        "|---|---:|---:|---:|",
    ]
    for cap in ordered_caps:
        cap_ops = by_cap[cap]
        active = sum(1 for op in cap_ops if op["status"] == "active")
        planned = sum(1 for op in cap_ops if op["status"] == "planned_v007")
        lines.append(f"| [{cap}](#{cap.lower()}) | {len(cap_ops)} | {active} | {planned} |")
    lines.append("")

    for cap in ordered_caps:
        lines.extend([
            f"### {cap}",
            "",
            "| ID | Signature | Status | Since | VM | Cranelift | LLVM | Wasm | Positive | Negative |",
            "|---:|---|---|---|---|---|---|---|---|---|",
        ])
        for op in sorted(by_cap[cap], key=lambda item: int(item["id"])):
            backends = op["backends"]
            pos = example_link(op.get("positive_example"))
            neg = example_link(op.get("negative_example"))
            lines.append(
                f"| {op['id']} | `{md_escape(op['signature'])}` | `{op['status']}` | `{op['since']}` | "
                + " | ".join(f"`{backends[b]}`" for b in BACKENDS)
                + f" | {pos} | {neg} |"
            )
        lines.extend(["", "#### ABI and Contract Semantics", ""])
        lines.extend([
            "| ID | Method | Receiver | C ABI Symbol | Borrow Mode | Partial I/O | Deadline Unit | Clock Domain | Cancellation | Linearity | Replay Rule | Unchecked Diag |",
            "|---:|---|---|---|---|---|---|---|---|---|---|---|",
        ])
        for op in sorted(by_cap[cap], key=lambda item: int(item["id"])):
            diag = md_code(op["unchecked_result_diagnostic"]) if op.get("unchecked_result_diagnostic") else "—"
            lines.append(
                f"| {op['id']} | {md_code(op['method'])} | {md_code(op['receiver'])} | "
                f"{md_code(op['c_abi_symbol'])} | {md_code(op['borrow_mode'])} | "
                f"{md_code(op['partial_io'])} | {md_code(op['deadline_unit'])} | "
                f"{md_code(op['clock_domain'])} | {md_code(op['cancellation'])} | "
                f"{md_code(op['close_rollback_linearity'])} | {md_code(op['replay_rule'])} | {diag} |"
            )
        c_sigs = [op for op in sorted(by_cap[cap], key=lambda item: int(item["id"])) if op.get("c_abi_sig")]
        if c_sigs:
            lines.extend(["", "Explicit C ABI signatures:", ""])
            for op in c_sigs:
                lines.append(f"- Op {op['id']} (`{op['c_abi_symbol']}`): `{op['c_abi_sig']}`")
        lines.append("")
    return lines


def render_builtins(builtins: list[dict[str, object]]) -> list[str]:
    if not builtins:
        return []
    by_recv: dict[str, list[dict[str, object]]] = defaultdict(list)
    for item in builtins:
        receivers = item.get("receivers") or [item["receiver"]]
        for recv in receivers:
            expanded = dict(item)
            expanded["receiver"] = str(recv)
            expanded["signature"] = str(item["signature"]).replace("{R}", str(recv))
            by_recv[str(recv)].append(expanded)
    total = sum(len(v) for v in by_recv.values())
    lines = [
        "## Built-in Types, Methods, and Functions",
        "",
        f"Total built-in entries: **{total}** across **{len(by_recv)}** types/namespaces.",
        "",
    ]
    for recv in sorted(by_recv):
        lines.extend([
            f"### {recv}",
            "",
            "| Signature | Kind | Targets | Summary |",
            "|---|---|---|---|",
        ])
        for item in sorted(by_recv[recv], key=lambda x: (str(x["method"]), str(x["kind"]))):
            targets = ", ".join(f"`{t}`" for t in item["targets"])
            doc = md_escape(item.get("doc", ""))
            lines.append(
                f"| `{md_escape(item['signature'])}` | `{item['kind']}` | {targets} | {doc} |"
            )
        lines.append("")
    return lines


def render_doc(data: dict[str, object]) -> str:
    contract = data["contract"]
    lines = [
        "# Slime v0.0.7 API Reference",
        "",
        "<!-- GENERATED FROM contracts/v007_ops.toml by tools/gen_v007_api_docs.py. Do not edit by hand. -->",
        "",
        "> **Generated reference.** Every ID, handle contract, type, signature, error discriminant,",
        "> backend support status, and example link below is generated directly from",
        "> [`contracts/v007_ops.toml`](../contracts/v007_ops.toml). Run",
        "> `python3 -B tools/gen_v007_api_docs.py --check` to verify zero drift.",
        "",
        "This catalog retains the v0.0.7 IDs and includes additions through 0.0.8. An `active`",
        "operation is available on the indicated backends. A `planned_v007` operation has a",
        "reserved contract. For file, TCP and SQLite access, see [runtime grants](spec/04-capabilities-and-worlds.md#runtime-grants)",
        "and the [executable contract test](../crates/slime-cli/tests/contracts_v007_sync.rs).",
        "Run `cargo test --locked -p slime-cli --test contracts_v007_sync active_file_tcp_and_database_operations_run_with_real_grants`",
        "to exercise the [Slime program](../crates/slime-cli/tests/fixtures/granted_ops.slime)",
        "on VM, JIT and native. The test needs loopback TCP and the native toolchain.",
        "",
        "## Contract Invariants",
        "",
        "| Field | Value |",
        "|---|---|",
    ]
    for key, val in contract.items():
        rendered = ", ".join(str(x) for x in val) if isinstance(val, list) else str(val)
        lines.append(f"| {md_code(key)} | {md_code(rendered) if rendered else '*(empty)*'} |")
    lines.append("")

    lines.extend(render_kv_table("Capability Kinds", data["cap_kinds"], "Capability", "ID"))
    lines.extend(render_kv_table("Run Event Kinds", data["run_event_kinds"], "Event Kind", "ID"))
    lines.extend(render_kv_table("Trap Codes", data["trap_codes"], "Trap Code", "ID"))
    lines.extend(render_handles(data["handles"]))
    lines.extend(render_types(data["types"]))
    lines.extend(render_kv_table("IoError Discriminants", data["io_errors"], "Variant", "Discriminant"))
    lines.extend(render_kv_table("DbError Discriminants", data["db_errors"], "Variant", "Discriminant"))
    lines.extend(render_ops(data["ops"]))
    lines.extend(render_builtins(data.get("builtins", [])))
    return "\n".join(lines)


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate or check docs/v0.0.7-api-reference.md")
    parser.add_argument("--check", action="store_true", help="Fail if generated output differs from disk")
    args = parser.parse_args()

    data = tomllib.loads(CONTRACT_PATH.read_text(encoding="utf-8"))
    expected = render_doc(data)

    if args.check:
        if not OUT_PATH.is_file():
            sys.stderr.write(f"ERROR: missing {OUT_PATH.relative_to(ROOT)}; run tools/gen_v007_api_docs.py\n")
            return 1
        actual = OUT_PATH.read_text(encoding="utf-8")
        if actual != expected:
            diff = difflib.unified_diff(
                actual.splitlines(keepends=True),
                expected.splitlines(keepends=True),
                fromfile=str(OUT_PATH.relative_to(ROOT)),
                tofile="generated",
            )
            sys.stderr.writelines(diff)
            sys.stderr.write("\nERROR: docs/v0.0.7-api-reference.md is out of date; rerun tools/gen_v007_api_docs.py\n")
            return 1
        print(f"OK: {OUT_PATH.relative_to(ROOT)} matches {CONTRACT_PATH.relative_to(ROOT)}")
        return 0

    OUT_PATH.write_text(expected, encoding="utf-8")
    print(f"Wrote {OUT_PATH.relative_to(ROOT)} ({len(data['ops'])} ops)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
