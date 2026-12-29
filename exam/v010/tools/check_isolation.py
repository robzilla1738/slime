#!/usr/bin/env python3
"""Verify staged implementation workspaces contain only public material.

For every one of the 200 tasks, stage a fresh solver workspace in a temporary
directory and assert that:
  * no hidden test, oracle, reference answer or freeze manifest exists there,
  * no hidden-only input string appears in the staged files,
  * TASK.md and slime.toml exist and the staged directory contains only public files.
"""
from __future__ import annotations

import json
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import freeze_lib
import challenge_data
import stage as stage_mod

ROOT = freeze_lib.ROOT


def leaks(cases: list[dict], public: set[str], staged: str) -> list[int]:
    """A substring already disclosed in the public contract is not hidden-only."""
    return [
        index for index, case in enumerate(cases)
        if (value := case.get("stdin", "")).strip()
        and value in staged
        and not any(value in field for field in public)
    ]


def main() -> int:
    tasks = [json.loads(p.read_text(encoding="utf-8")) for p in sorted((ROOT / "tasks").glob("*.json"))]
    failures = []
    staged_files_union = set()
    for task in tasks:
        tid = task["id"]
        hidden = json.loads((ROOT / "hidden" / f"{tid}.json").read_text(encoding="utf-8"))
        public_fields = {task["prompt"], *(str(value) for value in task["limits"].values())}
        for case in task["public_cases"]:
            public_fields.update((case["stdin"], case["expected_stdout"], case["name"] + "\n"))
        with tempfile.TemporaryDirectory(prefix=f"slime_exam_stage_{tid}_") as td:
            out = Path(td) / tid
            stage_mod.stage_one(tid, out)
            files = sorted(p.relative_to(out).as_posix() for p in out.rglob("*") if p.is_file())
            expected_files = ["TASK.md", "slime.toml", "src/.keep"]
            if files != expected_files:
                failures.append(f"{tid}: staged file set {files} != {expected_files}")
            for name in files:
                staged_files_union.add(name)
                if any(tok in name.lower() for tok in ("hidden", "oracle", "reference", "freeze")):
                    failures.append(f"{tid}: forbidden staged file {name}")
            if (out / "TASK.md").read_bytes().decode("utf-8") != stage_mod.render_task(task):
                failures.append(f"{tid}: staged TASK.md differs from public task metadata")
            if (out / "slime.toml").read_bytes() != stage_mod.MANIFEST.encode():
                failures.append(f"{tid}: unexpected package manifest")
            if (out / "src/.keep").read_bytes() != stage_mod.PLACEHOLDER.encode():
                failures.append(f"{tid}: unexpected placeholder contents")
            blob = "\n".join(
                p.read_bytes().decode("utf-8", errors="replace") for p in out.rglob("*") if p.is_file()
            )
            if "hidden/" in blob or "reference/" in blob or "FREEZE" in blob:
                failures.append(f"{tid}: staged workspace mentions hidden/reference/freeze")
            private = hidden["cases"] + challenge_data.frozen()[tid]
            if leaks(private, public_fields, blob):
                failures.append(f"{tid}: hidden input in staged workspace")
    if failures:
        for f in failures:
            print(f"FAIL: {f}", file=sys.stderr)
        return 1
    print(f"ISOLATION OK: staged 200 workspaces; top-level entries={sorted(staged_files_union)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
