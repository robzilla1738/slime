#!/usr/bin/env python3
"""Structural checks for the frozen 200-program Slime v0.1.0 final exam.

Checks the exact corpus shape, separation of public cases and hidden tests,
reference answer presence, per-task limits, and (when FREEZE.json exists) the
cryptographic content freeze.
"""
from __future__ import annotations

import json
import sys
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import freeze_lib
import challenge_data

ROOT = freeze_lib.ROOT
CATEGORIES = ("tools", "servers", "games", "kernels", "device_drivers", "apps", "data_jobs", "models")
REQUIRED_LIMITS = ("time_ms", "memory_mib", "binary_bytes", "source_bytes", "stdout_bytes")


def mismatches(case: dict, answer: dict) -> list[str]:
    defaults = {"stdout": "", "files": {}, "exit": 0}
    return [
        key for key, default in defaults.items()
        if answer.get(key, default) != case.get("expected_" + key, default)
    ]


def main() -> int:
    errors: list[str] = []
    tasks = []
    for p in sorted((ROOT / "tasks").glob("*.json")):
        try:
            tasks.append(json.loads(p.read_text(encoding="utf-8")))
        except Exception as exc:  # noqa: BLE001
            errors.append(f"bad task json {p.name}: {exc}")
    if len(tasks) != 200:
        errors.append(f"expected 200 tasks, found {len(tasks)}")
    ids = [str(t.get("id")) for t in tasks]
    fresh = challenge_data.frozen()
    if set(fresh) != set(ids):
        errors.append("independent corpus does not cover the exam")
    generated = challenge_data.corpus()
    if len(set(ids)) != len(ids):
        errors.append("duplicate task ids")
    if ids != [f"T{i:03d}" for i in range(1, 201)]:
        errors.append("task ids are not exactly T001..T200")
    cats = Counter(t.get("category") for t in tasks)
    for c in CATEGORIES:
        if cats.get(c) != 25:
            errors.append(f"category {c}: expected 25 tasks, found {cats.get(c, 0)}")
    if any(c not in CATEGORIES for c in cats):
        errors.append(f"unexpected category in {sorted(cats)}")
    rust = [t for t in tasks if t.get("rust_shape")]
    if len(rust) != 40:
        errors.append(f"expected 40 rust_shape tasks, found {len(rust)}")
    rust_by_cat = Counter(t.get("category") for t in rust)
    for c in CATEGORIES:
        if rust_by_cat.get(c) != 5:
            errors.append(f"rust_shape in {c}: expected 5, found {rust_by_cat.get(c, 0)}")
    for t in rust:
        if not str(t.get("rust_shape_note", "")).strip():
            errors.append(f"{t.get('id')}: rust_shape without note")
    hidden_files = sorted((ROOT / "hidden").glob("T*.json"))
    if len(hidden_files) != 200:
        errors.append(f"expected 200 hidden case files, found {len(hidden_files)}")
    refs = sorted(p for p in (ROOT / "reference").iterdir() if p.is_dir())
    if len(refs) != 200:
        errors.append(f"expected 200 reference answers, found {len(refs)}")
    for t in tasks:
        tid = str(t.get("id"))
        for key in ("slug", "title", "category", "prompt", "capabilities", "limits", "entry"):
            if key not in t or t[key] in ("", None, []):
                errors.append(f"{tid}: missing {key}")
        lim = t.get("limits") or {}
        for k in REQUIRED_LIMITS:
            if not isinstance(lim.get(k), int) or lim[k] <= 0:
                errors.append(f"{tid}: bad/missing limit {k}")
        if len(t.get("public_cases") or []) < 2:
            errors.append(f"{tid}: fewer than 2 public cases")
        hp = ROOT / "hidden" / f"{tid}.json"
        if not hp.is_file():
            errors.append(f"{tid}: missing hidden test file")
        else:
            h = json.loads(hp.read_text(encoding="utf-8"))
            if h.get("task_id") != tid:
                errors.append(f"{tid}: hidden task_id mismatch")
            if len(h.get("cases") or []) < 3:
                errors.append(f"{tid}: fewer than 3 hidden cases")
            hidden_inputs = {str(c.get("stdin", "")) for c in h.get("cases", [])}
            public_inputs = {str(c.get("stdin", "")) for c in t.get("public_cases", [])}
            extra = fresh.get(tid, [])
            inputs = {c["stdin"] for c in extra}
            if len(inputs) != len(extra) or len(inputs) < 3 or inputs & (hidden_inputs | public_inputs):
                errors.append(f"{tid}: need at least three distinct new inputs")
            if extra != generated.get(tid):
                errors.append(f"{tid}: frozen independent cases differ from their oracle")
            for case in extra:
                if len(case["expected_stdout"].encode()) > lim["stdout_bytes"]:
                    errors.append(f"{tid}: independent output exceeds the task limit")
            # Hidden inputs may be empty too; require at least one distinct nonempty hidden input per task.
            if not any(x.strip() and x not in public_inputs for x in hidden_inputs):
                errors.append(f"{tid}: hidden inputs are not distinct from public inputs")
            # Public task metadata must not embed hidden expected answers.
            task_text = json.dumps(t)
            for c in h.get("cases", []):
                exp = str(c.get("expected_stdout", ""))
                if len(exp) >= 8 and exp in task_text and exp not in {str(x.get("expected_stdout", "")) for x in t.get("public_cases", [])}:
                    errors.append(f"{tid}: hidden expected output leaked into public task metadata")
        ref = ROOT / "reference" / tid
        if not (ref / "slime.toml").is_file() or not (ref / "src" / "main.slime").is_file():
            errors.append(f"{tid}: reference answer incomplete")
        # A staged solver workspace must not expose hidden/reference files; stage.py is tested separately.
    oracle_path = ROOT / "hidden" / "oracles.py"
    if not oracle_path.is_file():
        errors.append("missing hidden/oracles.py independent oracle source")
    else:
        import importlib.util
        spec = importlib.util.spec_from_file_location("exam_hidden_oracles", oracle_path)
        try:
            mod = importlib.util.module_from_spec(spec)
            assert spec.loader is not None
            spec.loader.exec_module(mod)
            if set(mod.ORACLES) != set(ids):
                errors.append("hidden/oracles.py does not cover exactly the 200 task ids")
            # Confirm the independent oracles reproduce every hidden expected output.
            for t in tasks:
                tid = str(t.get("id"))
                fn = getattr(mod, "ORACLES").get(tid)
                hp = ROOT / "hidden" / f"{tid}.json"
                if fn is None or not hp.is_file():
                    continue
                h = json.loads(hp.read_text(encoding="utf-8"))
                for case in h.get("cases", []):
                    got = fn({
                        "stdin": case.get("stdin", ""),
                        "files": case.get("files"),
                        "env": case.get("env"),
                    })
                    if isinstance(got, str):
                        got = {"stdout": got}
                    for field in mismatches(case, got):
                        errors.append(f"{tid}: original oracle mismatch on {case.get('name')} {field}")
        except Exception as exc:  # noqa: BLE001
            errors.append(f"hidden/oracles.py failed to load/reproduce hidden outputs: {exc}")
    frozen = ROOT / freeze_lib.MANIFEST_NAME
    if frozen.is_file():
        ok, ferrs = freeze_lib.verify(ROOT)
        if not ok:
            errors.extend(f"freeze: {e}" for e in ferrs)
        else:
            print("freeze: verified")
    else:
        print("freeze: FREEZE.json not generated yet")
    if errors:
        for e in errors:
            print(f"FAIL: {e}", file=sys.stderr)
        print(f"FAILED with {len(errors)} structural error(s)")
        return 1
    print("OK: 200 tasks, 8 categories x 25, 40 rust_shape, 200 hidden sets, 200 reference answers")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
