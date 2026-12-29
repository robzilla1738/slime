#!/usr/bin/env python3
"""Stage an implementation workspace for one exam task.

Only the public prompt, limits, public cases and package manifest are copied.
Hidden tests, reference answers, freeze metadata and authoring tools are never
part of the staged workspace; try `stage.py --task T001 --out DIR` and inspect.
"""
from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import freeze_lib

EXAM_ROOT = freeze_lib.ROOT
TASKS_DIR = EXAM_ROOT / "tasks"
MANIFEST = (
    '[package]\nname = "answer"\nversion = "0.1.0"\n'
    'edition = "0.5"\nentry = "src/main.slime"\n'
)
PLACEHOLDER = "Write your Slime program here as src/main.slime.\n"


def render_task(task: dict) -> str:
    lines = []
    lines.append(f"# {task['id']} · {task['title']}\n")
    lines.append(f"- Category: `{task['category']}`")
    if task.get("rust_shape"):
        lines.append(f"- Rust shape: {task.get('rust_shape_note', 'common Rust program shape')}")
    lines.append("- Language: Slime (edition 0.5)")
    lines.append(f"- Deliverable: a Slime package at this workspace root with `slime.toml` and `{task.get('entry', 'src/main.slime')}`")
    lines.append(f"- Capabilities: {', '.join(task.get('capabilities') or ['Stdio'])}")
    lines.append("")
    lines.append("## Task\n")
    lines.append(task["prompt"].strip() + "\n")
    lines.append("## Limits\n")
    lim = task["limits"]
    lines.append("| Limit | Value |")
    lines.append("| --- | ---: |")
    for key in ("time_ms", "memory_mib", "binary_bytes", "source_bytes", "stdout_bytes"):
        if key in lim:
            lines.append(f"| {key} | {lim[key]} |")
    lines.append("")
    lines.append("## Public cases\n")
    lines.append("These cases are public examples. Hidden evaluation uses additional inputs with the same contract and limits.")
    lines.append("")
    for idx, case in enumerate(task.get("public_cases") or []):
        name = case.get("name") or f"public-{idx + 1}"
        lines.append(f"### {name}\n")
        if case.get("env"):
            lines.append("Environment:\n```json\n" + json.dumps(case["env"], indent=2, sort_keys=True) + "\n```\n")
        if case.get("files"):
            lines.append("Granted files:\n```json\n" + json.dumps(case["files"], indent=2, sort_keys=True) + "\n```\n")
        lines.append("Stdin:\n```text\n" + str(case.get("stdin", "")) + "```\n")
        lines.append("Expected stdout:\n```text\n" + str(case.get("expected_stdout", "")) + "```\n")
        if "expected_exit" in case and int(case["expected_exit"]) != 0:
            lines.append(f"Expected exit code: {case['expected_exit']}\n")
        if case.get("expected_files"):
            lines.append("Expected files after run:\n```json\n" + json.dumps(case["expected_files"], indent=2, sort_keys=True) + "\n```\n")
    return "\n".join(lines)


def stage_one(task_id: str, out_dir: Path) -> None:
    matches = [p for p in sorted(TASKS_DIR.glob("*.json")) if p.stem == task_id or p.stem.startswith(task_id + "_")]
    if not matches:
        # Also accept exact id embedded in task json.
        for p in sorted(TASKS_DIR.glob("*.json")):
            if str(json.loads(p.read_text(encoding="utf-8")).get("id")) == task_id:
                matches = [p]
                break
    if not matches:
        raise SystemExit(f"unknown task {task_id}")
    task_path = matches[0]
    task = json.loads(task_path.read_text(encoding="utf-8"))
    out_dir.mkdir(parents=True)
    (out_dir / "TASK.md").write_text(render_task(task), encoding="utf-8")
    (out_dir / "slime.toml").write_text(MANIFEST, encoding="utf-8")
    (out_dir / "src").mkdir()
    (out_dir / "src" / ".keep").write_text(PLACEHOLDER, encoding="utf-8")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--task", required=True)
    parser.add_argument("--out", required=True)
    args = parser.parse_args()
    try:
        stage_one(args.task, Path(args.out))
    except FileExistsError:
        parser.error("stage into a new directory")
    print(f"staged {args.task} -> {args.out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
