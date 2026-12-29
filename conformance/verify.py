#!/usr/bin/env python3
"""Validate and run the Slime conformance table.

Every row is a language feature or library operation. Every backend column
holds one runnable program marked either `works` or `refused:E<code>`.

Default mode validates the table, the generated documentation and then runs
every cell on every backend, failing on the first disagreement between the
declared status and the observed compiler behavior.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import os
import re
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
TABLE_PATH = HERE / "table.toml"
CONTRACT_PATH = ROOT / "contracts" / "v007_ops.toml"
SPEC_DIR = ROOT / "docs" / "spec"
BACKENDS = ("vm", "jit", "native", "wasm")
STATUS_RE = re.compile(r"^(works|refused:(E[A-Z0-9_]+|TRAP_[A-Z0-9_]+))$")
CODE_RE = re.compile(r"\b(E\d{4}|E_[A-Z0-9_]+)\b")
TRAP_RE = re.compile(r"trap(?:ped)?(?:\s*\(?\s*code\s*(\d+))?|trap code (\d+)", re.I)


# ---------------------------------------------------------------------------
# Spec rules: every Markdown heading in docs/spec is a rule with a stable id.

def spec_rules() -> dict[str, str]:
    rules: dict[str, str] = {}
    fence = False
    for path in sorted(SPEC_DIR.glob("*.md")):
        stem = path.name[:2]
        text = path.read_text().splitlines()
        seen: dict[str, int] = {}
        for line in text:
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
            if num:
                slug = num.group(1)
            else:
                slug = re.sub(r"[^a-z0-9]+", "-", title.lower()).strip("-")
                # Drop markdown formatting/backticks already gone through regex.
                if not slug:
                    continue
            key = f"{stem}#{slug}"
            if key in rules:
                seen[key] = seen.get(key, 0) + 1
                key = f"{key}-{seen[key]}"
            rules[key] = title
    return rules


def load_table() -> dict:
    return tomllib.loads(TABLE_PATH.read_text())


def load_contract() -> dict:
    return tomllib.loads(CONTRACT_PATH.read_text())


def library_key(entry: dict) -> str:
    if entry.get("kind") == "op":
        return f"op.{entry['id']}"
    return f"builtin.{entry['receiver']}.{entry['method']}.{entry['kind']}"


def expanded_builtins(contract: dict) -> list[dict]:
    """Expand `{R}` builtin templates once per concrete receiver."""
    out: list[dict] = []
    for item in contract.get("builtins", []):
        for recv in (item.get("receivers") or [item.get("receiver")]):
            entry = dict(item)
            entry["receiver"] = recv
            for field in ("signature", "returns", "example"):
                if isinstance(entry.get(field), str):
                    entry[field] = entry[field].replace("{R}", recv)
            entry["params"] = [p.replace("{R}", recv) for p in entry.get("params", [])]
            out.append(entry)
    return out


def validate(check_docs: bool = True) -> list[str]:
    """Return validation errors (empty means valid)."""
    errors: list[str] = []
    rules = spec_rules()
    table = load_table()
    if table.get("schema") != "slime-conformance-table/1":
        errors.append("schema must be slime-conformance-table/1")
    if tuple(table.get("backends", ())) != BACKENDS:
        errors.append(f"backends must be {list(BACKENDS)}")
    rows = table.get("rows", [])
    ids: set[str] = set()
    covered: set[str] = set()
    for row in rows:
        rid = row.get("id", "")
        if not rid or rid in ids:
            errors.append(f"duplicate or empty row id: {rid!r}")
        ids.add(rid)
        if row.get("kind") not in ("feature", "library"):
            errors.append(f"{rid}: kind must be feature or library")
        for spec in row.get("spec", []):
            if spec not in rules:
                errors.append(f"{rid}: unknown spec rule {spec}")
            covered.add(spec)
        cells = row.get("cells", {})
        if set(cells) != set(BACKENDS):
            errors.append(f"{rid}: cells must have exactly {list(BACKENDS)}")
        for backend, cell in cells.items():
            if set(cell) != {"program", "status"}:
                errors.append(f"{rid}.{backend}: cell allows only program and status")
            status = cell.get("status", "")
            if not STATUS_RE.match(status):
                errors.append(f"{rid}.{backend}: invalid status {status!r}")
            program = cell.get("program", "")
            if not program.startswith("conformance/cases/"):
                errors.append(f"{rid}.{backend}: program must be under conformance/cases/")
            if not (ROOT / program).is_file():
                errors.append(f"{rid}.{backend}: missing program {program}")
    missing_rules = sorted(set(rules) - covered)
    if missing_rules:
        errors.append(
            "spec rules without a row: " + ", ".join(missing_rules[:20])
            + (f" (+{len(missing_rules) - 20})" if len(missing_rules) > 20 else "")
        )
    # Contract library coverage: one row per op and builtin.
    contract = load_contract()
    expected_keys: set[str] = set()
    for op in contract.get("ops", []):
        expected_keys.add(library_key({"kind": "op", **op}))
    for b in expanded_builtins(contract):
        expected_keys.add(library_key({"kind": "builtin", **b}))
    library_rows: dict[str, dict] = {}
    for row in rows:
        if row.get("kind") == "library":
            key = row.get("contract_key")
            if not key:
                errors.append(f"{row.get('id')}: library row missing contract_key")
                continue
            if key in library_rows:
                errors.append(f"{row.get('id')}: duplicate contract_key {key}")
            library_rows[key] = row
    missing_ops = sorted(expected_keys - set(library_rows))
    extra_ops = sorted(set(library_rows) - expected_keys)
    if missing_ops:
        errors.append(
            "library operations without rows: " + ", ".join(missing_ops[:10])
            + (f" (+{len(missing_ops) - 10})" if len(missing_ops) > 10 else "")
        )
    if extra_ops:
        errors.append("rows without contract operation: " + ", ".join(extra_ops[:10]))
    # Gaps must point to an existing refused cell and name an owner.
    for gap in table.get("gaps", []):
        rid, backend = gap.get("row"), gap.get("backend")
        if not gap.get("owner"):
            errors.append(f"gap {rid}.{backend}: missing owner")
        row = next((r for r in rows if r.get("id") == rid), None)
        if row is None or backend not in row.get("cells", {}):
            errors.append(f"gap {rid}.{backend}: unknown cell")
        elif not row["cells"][backend]["status"].startswith("refused:"):
            errors.append(f"gap {rid}.{backend}: cell is not refused")
    if check_docs:
        if (HERE / "TABLE.md").exists():
            expected = render_docs(table, rules)
            if (HERE / "TABLE.md").read_text() != expected:
                errors.append("TABLE.md is stale; run verify.py --write-docs")
        if (HERE / "SPEC_RULES.md").exists():
            expected = render_spec_docs(table, rules)
            if (HERE / "SPEC_RULES.md").read_text() != expected:
                errors.append("SPEC_RULES.md is stale; run verify.py --write-docs")
    return errors


def render_docs(table: dict, rules: dict[str, str]) -> str:
    rows = table.get("rows", [])
    feature = [r for r in rows if r.get("kind") == "feature"]
    library = [r for r in rows if r.get("kind") == "library"]
    works = sum(1 for r in rows for b in BACKENDS if r["cells"][b]["status"] == "works")
    refused = sum(1 for r in rows for b in BACKENDS if r["cells"][b]["status"] != "works")
    out = [
        "# Slime conformance table",
        "",
        "Generated from `conformance/table.toml` by `conformance/verify.py --write-docs`.",
        "Do not edit by hand. Each cell names a runnable program under",
        "`conformance/cases/` and is either `works` or `refused:<error code>`",
        "(`E<code>` compiler diagnostic or `TRAP_<n>` standardized runtime trap code).",
        "",
        f"- Rows: {len(rows)} ({len(feature)} features, {len(library)} library operations)",
        f"- Cells: {len(rows) * len(BACKENDS)} ({works} works, {refused} refused)",
        f"- Backends: {', '.join(BACKENDS)}",
        f"- Spec rules linked: {len(rules)}",
        f"- Recorded gaps: {len(table.get('gaps', []))}",
        "",
    ]

    def emit_section(title: str, items: list[dict], note: str) -> None:
        out.extend([f"## {title}", "", note, ""])
        for row in items:
            spec = ", ".join(f"`{s}`" for s in row.get("spec", []))
            out.append(f"### `{row['id']}` — {row.get('name', '')}")
            out.append("")
            desc = row.get("description", "").strip()
            if desc:
                out.append(desc)
                out.append("")
            out.append(f"Spec: {spec}.")
            extra = row.get("contract_ref")
            if extra:
                out.append(f"Contract: `{extra}`.")
            out.append("")
            out.append("| Backend | Status | Program |")
            out.append("| --- | --- | --- |")
            for b in BACKENDS:
                cell = row["cells"][b]
                out.append(
                    f"| {b} | `{cell['status']}` | `{cell['program']}` |"
                )
            out.append("")

    emit_section(
        "Language features",
        feature,
        "Each row is one language feature. Every cell runs the listed program on that backend.",
    )
    emit_section(
        "Library operations",
        library,
        "Each row is one operation from `contracts/v007_ops.toml` (capability or handle operation, or built-in method/free function).",
    )
    gaps = table.get("gaps", [])
    out.extend(["## Recorded gaps", ""])
    if not gaps:
        out.append("None.")
    else:
        out.append("Cells where `slime check` passes but building or running the program fails.")
        out.append("")
        out.append("| Row | Backend | Observed | Owner | Reason |")
        out.append("| --- | --- | --- | --- | --- |")
        for gap in gaps:
            out.append(
                f"| `{gap['row']}` | {gap['backend']} | `{gap.get('observed', '')}` | {gap['owner']} | {gap.get('reason', '')} |"
            )
    out.append("")
    return "\n".join(out)


def render_spec_docs(table: dict, rules: dict[str, str]) -> str:
    by_rule: dict[str, list[str]] = {rule: [] for rule in rules}
    for row in table.get("rows", []):
        for spec in row.get("spec", []):
            by_rule.setdefault(spec, []).append(row["id"])
    out = [
        "# Spec rule coverage",
        "",
        "Generated from `conformance/table.toml` and `docs/spec/*.md` by",
        "`conformance/verify.py --write-docs`. Every spec rule must link to at",
        "least one conformance row.",
        "",
        "| Rule | Title | Rows |",
        "| --- | --- | --- |",
    ]
    for rule, title in sorted(rules.items()):
        rows = by_rule.get(rule, [])
        out.append(
            f"| `{rule}` | {title.replace('|', '\\|')} | "
            + (", ".join(f"`{r}`" for r in rows) if rows else "**MISSING**")
            + " |"
        )
    out.append("")
    return "\n".join(out)


def find_code(text: str) -> str | None:
    m = CODE_RE.search(text)
    return m.group(1) if m else None


def run_cmd(args: list[str], cwd: Path, env: dict[str, str], timeout: int = 120) -> subprocess.CompletedProcess:
    return subprocess.run(
        args, cwd=cwd, env=env, text=True, capture_output=True, timeout=timeout
    )


def observe(slime: str, program: str, backend: str, work: Path) -> tuple[str, str, str]:
    """Return (status, stage, detail). stage is works, check, build or run."""
    src = str(ROOT / program)
    env = os.environ.copy()
    env["SLIME_DESKTOP_HEADLESS"] = "1"
    env.pop("SLIME_ENFORCE_TIMING", None)
    check = run_cmd([slime, "check", src], ROOT, env, 60)
    if check.returncode != 0:
        code = find_code(check.stderr + "\n" + check.stdout)
        if not code:
            return "refused:E0000", "check", f"check failed without code:\n{check.stderr[-1500:]}"
        return f"refused:{code}", "check", f"check:{code}"

    if backend in ("vm", "jit"):
        fs_dir = work / "fs"
        fs_dir.mkdir(exist_ok=True)
        args = [
            slime, "run", src, "--backend", backend, "--no-record",
            "--grant-fs", str(fs_dir), "--grant-db", ":memory:",
            "--grant-net", "loopback",
        ]
        proc = run_cmd(args, work, env, 120)
        if proc.returncode == 0:
            return "works", "works", ""
        out = proc.stderr + "\n" + proc.stdout
        code = find_code(out)
        if code:
            return f"refused:{code}", "run", f"{backend}:{code}"
        if "requires a shared library path for Cranelift JIT" in out:
            return "refused:E_JIT_SHARED_LIBRARY", "build", "jit:shared-library"
        m = (re.search(r"trap[^\n]*?\((\d+)\)", out)
             or re.search(r"trap code (\d+)", out)
             or re.search(r"trap(?:ped)?\s+(\d+)", out))
        if m:
            return f"refused:TRAP_{m.group(1)}", "run", f"{backend} trap {m.group(1)}"
        return "refused:TRAP_RUNTIME", "run", f"{backend} exit {proc.returncode}:\n{out[-1500:]}"

    if backend == "native":
        fs_dir = work / "fs"
        fs_dir.mkdir(exist_ok=True)
        args = [
            slime, "run", src, "--backend", "native", "--no-record",
            "--grant-fs", str(fs_dir), "--grant-db", ":memory:",
            "--grant-net", "loopback",
        ]
        proc = run_cmd(args, work, env, 240)
        if proc.returncode == 0:
            return "works", "works", ""
        out = proc.stderr + "\n" + proc.stdout
        code = find_code(out)
        if code:
            return f"refused:{code}", "run", f"native:{code}"
        m = (re.search(r"trap[^\n]*?\((\d+)\)", out)
             or re.search(r"trap code (\d+)", out)
             or re.search(r"trap(?:ped)?\s+(\d+)", out))
        if m:
            return f"refused:TRAP_{m.group(1)}", "run", f"native trap {m.group(1)}"
        return "refused:TRAP_RUNTIME", "run", f"native exit {proc.returncode}:\n{out[-1500:]}"

    if backend == "wasm":
        out = work / "wasm-out"
        args = [slime, "build", src, "--target", "web", "--release", "--out", str(out)]
        proc = run_cmd(args, work, env, 240)
        if proc.returncode != 0:
            err = proc.stderr + "\n" + proc.stdout
            code = find_code(err)
            if not code:
                return "refused:E0000", "build", f"wasm build failed without code:\n{err[-1500:]}"
            return f"refused:{code}", "build", f"wasm-build:{code}"
        wasms = sorted(out.glob("*.wasm"))
        if not wasms:
            return "refused:E0000", "build", f"wasm build produced no .wasm:\n{proc.stdout[-800:]}"
        runner = str(HERE / "wasm_runner.mjs")
        proc = run_cmd(["node", runner, str(wasms[0]), "main"], out, env, 120)
        if proc.returncode == 0:
            return "works", "works", ""
        err = proc.stderr + "\n" + proc.stdout
        code = find_code(err)
        if code:
            return f"refused:{code}", "run", f"wasm:{code}"
        m = re.search(r"trap code (\d+)", err)
        if m:
            return f"refused:TRAP_{m.group(1)}", "run", f"wasm trap {m.group(1)}"
        return "refused:TRAP_RUNTIME", "run", f"wasm run exit {proc.returncode}:\n{err[-1500:]}"

    return "refused:E0000", "check", f"unknown backend {backend}"

def toml_str(s: str) -> str:
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"') + '"'


def write_table(table: dict) -> None:
    lines = [
        '# Slime conformance table. One row per language feature and library',
        '# operation; one column per backend. Each cell names a runnable program',
        '# and is marked only works or refused:<error code>.',
        '# Regenerate docs with: python3 conformance/verify.py --write-docs',
        f'schema = {toml_str(table["schema"])}',
        "backends = [" + ", ".join(toml_str(b) for b in table["backends"]) + "]",
        "",
    ]
    for row in table["rows"]:
        lines.append("[[rows]]")
        lines.append(f"id = {toml_str(row['id'])}")
        lines.append(f"kind = {toml_str(row['kind'])}")
        lines.append(f"name = {toml_str(row.get('name', ''))}")
        if row.get("contract_key"):
            lines.append(f"contract_key = {toml_str(row['contract_key'])}")
        if row.get("contract_ref"):
            lines.append(f"contract_ref = {toml_str(row['contract_ref'])}")
        lines.append("spec = [" + ", ".join(toml_str(s) for s in row.get("spec", [])) + "]")
        if row.get("description"):
            lines.append(f"description = {toml_str(row['description'])}")
        for b in BACKENDS:
            cell = row["cells"][b]
            lines.append(f"[rows.cells.{b}]")
            lines.append(f"program = {toml_str(cell['program'])}")
            lines.append(f"status = {toml_str(cell['status'])}")
        lines.append("")
    if table.get("gaps"):
        lines.append("# Cells where check passes but build or execution fails, with an owner.")
        for gap in table["gaps"]:
            lines.append("[[gaps]]")
            for k in ("row", "backend", "observed", "owner", "reason"):
                if gap.get(k) is not None:
                    lines.append(f"{k} = {toml_str(gap[k])}")
            lines.append("")
    TABLE_PATH.write_text("\n".join(lines))


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--slime", default=str(ROOT / "target" / "release" / "slime"),
                    help="path to slime CLI")
    ap.add_argument("--jobs", type=int, default=min(8, os.cpu_count() or 4))
    ap.add_argument("--update", action="store_true",
                    help="record observed statuses and gaps into table.toml")
    ap.add_argument("--write-docs", action="store_true",
                    help="regenerate TABLE.md and SPEC_RULES.md and exit")
    ap.add_argument("--row", action="append", default=[],
                    help="restrict execution to matching row ids (repeatable substring)")
    ap.add_argument("--kind", choices=["feature", "library"], help="restrict to a kind")
    ap.add_argument("--validate-only", action="store_true")
    args = ap.parse_args()

    if args.write_docs:
        errors = validate(check_docs=False)
        if errors:
            for e in errors:
                print("INVALID:", e)
            return 1
        table = load_table()
        rules = spec_rules()
        (HERE / "TABLE.md").write_text(render_docs(table, rules))
        (HERE / "SPEC_RULES.md").write_text(render_spec_docs(table, rules))
        print("wrote TABLE.md and SPEC_RULES.md")
        return 0
    errors = validate()
    if args.validate_only:
        for e in errors:
            print("INVALID:", e)
        print(f"validate: {len(errors)} error(s)")
        return 1 if errors else 0

    table = load_table()
    rules = spec_rules()
    slime = str(Path(args.slime).resolve())
    if not Path(slime).is_file():
        print(f"missing slime binary: {slime}", file=sys.stderr)
        return 2

    selected = []
    for row in table["rows"]:
        if args.kind and row["kind"] != args.kind:
            continue
        if args.row and not any(pat in row["id"] for pat in args.row):
            continue
        for b in BACKENDS:
            selected.append((row, b))

    results: dict[tuple[str, str], tuple[str, str]] = {}
    tmp_root = Path(tempfile.mkdtemp(prefix="slime-conformance-"))
    try:
        def job(item):
            row, backend = item
            work = tmp_root / re.sub(r"[^A-Za-z0-9_.-]", "_", f"{row['id']}.{backend}")
            work.mkdir(parents=True, exist_ok=True)
            try:
                status, stage, detail = observe(slime, row["cells"][backend]["program"], backend, work)
            except subprocess.TimeoutExpired:
                status, stage, detail = "refused:TRAP_TIMEOUT", "run", "timeout"
            return row, backend, status, stage, detail

        with concurrent.futures.ThreadPoolExecutor(max_workers=args.jobs) as pool:
            for row, backend, status, stage, detail in pool.map(job, selected):
                results[(row["id"], backend)] = (status, stage, detail)
    finally:
        shutil.rmtree(tmp_root, ignore_errors=True)

    mismatches = 0
    counts: dict[str, int] = {}
    gaps: list[dict] = []
    check_passed_failures: list[dict] = []
    for row, backend in selected:
        status, stage, detail = results[(row["id"], backend)]
        counts[status] = counts.get(status, 0) + 1
        declared = row["cells"][backend]["status"]
        if args.update:
            row["cells"][backend]["status"] = status
        elif status != declared:
            mismatches += 1
            print(
                f"MISMATCH {row['id']} [{backend}]: declared {declared}, observed {status} (stage {stage})"
                + (f": {detail.splitlines()[0]}" if detail else "")
            )
        if args.update and status != "works":
            if stage in ("build", "run") and (not status.startswith("refused:TRAP_") or status == "refused:TRAP_6"):
                check_passed_failures.append({
                    "row": row["id"], "backend": backend, "observed": status,
                    "reason": f"check passed; {stage} failed",
                })

    if args.update:
        # Record every cell that passes check and then fails to build or run.
        existing = {(g["row"], g["backend"]): g for g in table.get("gaps", [])}
        new_gaps = []
        for failure in check_passed_failures:
            key = (failure["row"], failure["backend"])
            prev = existing.pop(key, {})
            new_gaps.append({
                "row": failure["row"], "backend": failure["backend"],
                "observed": failure["observed"],
                "owner": prev.get("owner", "V01"),
                "reason": prev.get("reason", failure["reason"]),
            })
        # Preserve manually recorded gaps for unselected cells and any extra gaps.
        for gap in table.get("gaps", []):
            key = (gap["row"], gap["backend"])
            if key not in {(n["row"], n["backend"]) for n in new_gaps}:
                row = next((r for r in table["rows"] if r["id"] == gap["row"]), None)
                if row and gap["backend"] in row["cells"] and row["cells"][gap["backend"]]["status"].startswith("refused:"):
                    if key in existing:
                        new_gaps.append(gap)
        table["gaps"] = new_gaps
        write_table(table)
        (HERE / "TABLE.md").write_text(render_docs(table, rules))
        (HERE / "SPEC_RULES.md").write_text(render_spec_docs(table, rules))
        print(f"updated table: {len(selected)} cells, {len(new_gaps)} gap(s)")
        for status in sorted(counts):
            print(f"  {status}: {counts[status]}")
        for failure in check_passed_failures:
            print(f"  GAP {failure['row']} [{failure['backend']}]: {failure['observed']}")
        return 0

    # Normal verification mode.
    print(f"Ran {len(selected)} cells across {len(BACKENDS)} backends.")
    for status in sorted(counts):
        print(f"  {status}: {counts[status]}")
    if errors:
        for e in errors:
            print("INVALID:", e)
    if mismatches or errors:
        return 1
    print("Conformance table verified.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
