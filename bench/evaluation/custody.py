#!/usr/bin/env python3
"""Holdout custody and Slime final-exam registration for the v0.1.0 register.

Hidden tests and held-out inputs stay outside every implementation workspace.
The register stores only commitments and digests, never hidden tests.  The
final exam comes from H05; this module binds its frozen manifest hash into the
register and scores answers against the hidden expected answers kept by the
independent custodian.
"""
import hashlib
import json
import os
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))

import scorer


class CustodyError(ValueError):
    def __init__(self, code, message):
        super().__init__(f"[{code}] {message}")
        self.code = code


def require(condition, code, message):
    if not condition:
        raise CustodyError(code, message)


def sha256_file(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def _flatten_workspaces(workspaces):
    out = []
    for item in workspaces:
        if isinstance(item, (list, tuple, set)):
            out.extend(_flatten_workspaces(item))
        else:
            out.append(Path(item))
    return out


def _resolve_workspaces(workspaces):
    resolved = []
    for path in _flatten_workspaces(workspaces):
        resolved.append(path.resolve(strict=True))
    return resolved


def _is_within(root, child):
    root = Path(root)
    child = Path(child)
    return child == root or root in child.parents


def hash_directory(root):
    """Inventory regular files under a private holdout directory and hash it."""
    root = Path(root)
    require(root.is_dir(), "HOLDOUT_MISSING", f"holdout directory does not exist: {root.name}")
    root = root.resolve(strict=True)
    inventory = {}
    for current, dirs, files in os.walk(root, followlinks=False):
        current_path = Path(current)
        for name in list(dirs):
            entry = current_path / name
            require(not entry.is_symlink(), "HOLDOUT_SYMLINK",
                    f"holdout directory contains symlink {entry.relative_to(root)}")
        for name in sorted(files):
            entry = current_path / name
            require(not entry.is_symlink() and entry.is_file(), "HOLDOUT_SYMLINK",
                    f"holdout file is not regular: {entry.relative_to(root)}")
            relative = entry.relative_to(root).as_posix()
            inventory[relative] = sha256_file(entry)
    require(bool(inventory), "HOLDOUT_EMPTY", "holdout directory has no files")
    return {
        "root": root,
        "inventory": dict(sorted(inventory.items())),
        "tree_sha256": scorer.canonical_sha256(dict(sorted(inventory.items()))),
    }


def inspect_hidden_holdout(private_dir, *workspaces):
    """Verify hidden material is outside every implementation workspace."""
    root = Path(private_dir).resolve(strict=True)
    ws = _resolve_workspaces(workspaces)
    for workspace in ws:
        require(not _is_within(workspace, root) and not _is_within(root, workspace),
                "HOLDOUT_INSIDE_WORKSPACE",
                "hidden holdout overlaps an implementation workspace")
    hashed = hash_directory(root)
    return {
        "inventory": hashed["inventory"],
        "tree_sha256": hashed["tree_sha256"],
    }


def scan_workspace_for_holdout(workspace, private_root, inventory=None):
    """Detect copied, linked or otherwise exposed hidden holdout files."""
    workspace = Path(workspace).resolve(strict=True)
    private_root = Path(private_root).resolve(strict=True)
    if inventory is None:
        inventory = hash_directory(private_root)["inventory"]
    hidden_hashes = set(inventory.values())
    require(not (_is_within(workspace, private_root) or _is_within(private_root, workspace)),
            "HOLDOUT_INSIDE_WORKSPACE", "workspace overlaps the hidden holdout")
    for current, dirs, files in os.walk(workspace, followlinks=False):
        current_path = Path(current)
        for name in list(dirs) + files:
            entry = current_path / name
            if entry.is_symlink():
                target = entry.resolve()
                if _is_within(private_root, target) or _is_within(target, private_root):
                    raise CustodyError("HOLDOUT_LEAKED",
                                       f"workspace symlink reaches hidden holdout: {entry.relative_to(workspace)}")
                continue
            if entry.is_file():
                require(sha256_file(entry) not in hidden_hashes, "HOLDOUT_LEAKED",
                        f"hidden holdout content found in workspace: {entry.relative_to(workspace)}")
    return {"verdict": "clean"}


def read_hidden_file(private_root, relative, workspaces, *, caller=None):
    """Read hidden material only for the independent evaluator, never a workspace."""
    ws = _resolve_workspaces(workspaces)
    if caller is not None:
        caller_path = Path(caller).resolve(strict=True)
        for workspace in ws:
            require(not _is_within(workspace, caller_path) and not _is_within(caller_path, workspace),
                    "HOLDOUT_INACCESSIBLE",
                    "an implementation workspace cannot read hidden tests")
    private_root = Path(private_root).resolve(strict=True)
    for workspace in ws:
        require(not _is_within(workspace, private_root) and not _is_within(private_root, workspace),
                "HOLDOUT_INSIDE_WORKSPACE", "hidden material is inside an implementation workspace")
    relative = Path(relative)
    require(not relative.is_absolute() and relative.parts
            and all(part not in ("", ".", "..") for part in relative.parts),
            "INVALID_PATH", "unsafe hidden file path")
    candidate = private_root / relative
    require(candidate.is_file() and not candidate.is_symlink(), "HOLDOUT_MISSING",
            f"hidden file missing: {relative.as_posix()}")
    resolved = candidate.resolve()
    require(_is_within(private_root, resolved) and resolved != private_root,
            "INVALID_PATH", "hidden path escapes the private root")
    return resolved.read_bytes()


def _workspace_list(repo_root, workspaces):
    return [repo_root] + _flatten_workspaces(workspaces)


def _validate_exam_manifest(register, manifest_path):
    manifest = scorer.load_json_file(manifest_path, "EXAM_MANIFEST_MISSING")
    rules = register["exam_registration"]["rules"]
    expected_tasks = rules.get("task_count")
    require(isinstance(expected_tasks, int) and expected_tasks > 0,
            "INVALID_REGISTER", "exam rules need a frozen task count")
    require(isinstance(manifest, dict) and manifest.get("schema") == "slime-exam-1",
            "INVALID_EXAM_MANIFEST",
            'exam manifest schema must be "slime-exam-1"')
    require(isinstance(manifest.get("exam_id"), str) and manifest["exam_id"],
            "INVALID_EXAM_MANIFEST", "exam manifest needs exam_id")
    tasks = manifest.get("tasks")
    require(isinstance(tasks, list) and len(tasks) == expected_tasks,
            "INVALID_EXAM_MANIFEST",
            f"exam manifest must contain {expected_tasks} tasks")
    seen = set()
    for task in tasks:
        require(isinstance(task, dict) and isinstance(task.get("id"), str) and task["id"]
                and task["id"] not in seen, "INVALID_EXAM_MANIFEST",
                "task IDs must be unique nonempty strings")
        seen.add(task["id"])
        limits = task.get("limits")
        require(isinstance(limits, dict), "INVALID_EXAM_MANIFEST",
                f"task {task['id']} lacks frozen limits")
        for key in ("time_ms", "memory_bytes", "max_size_bytes"):
            value = limits.get(key)
            require(scorer.is_number(value) and value > 0, "INVALID_EXAM_MANIFEST",
                    f"task {task['id']} needs positive {key}")
    return manifest


def _hidden_answers(private_root, manifest, workspaces):
    raw = read_hidden_file(private_root, "hidden_answers.json", workspaces)
    try:
        data = json.loads(raw, object_pairs_hook=scorer._unique_pairs)
    except ValueError as exc:
        raise CustodyError("INVALID_HIDDEN_ANSWERS", str(exc)) from exc
    require(isinstance(data, dict) and data.get("schema") == 1
            and isinstance(data.get("answers"), dict), "INVALID_HIDDEN_ANSWERS",
            "hidden_answers.json needs schema 1 and an answers mapping")
    task_ids = {task["id"] for task in manifest["tasks"]}
    answers = data["answers"]
    require(set(answers) == task_ids, "INVALID_HIDDEN_ANSWERS",
            "hidden answers must cover exactly the frozen tasks")
    for key, value in answers.items():
        require(isinstance(value, str), "INVALID_HIDDEN_ANSWERS",
                f"hidden answer for {key} must be text")
    return answers


def bind_exam(register, repo_root, manifest_path, hidden_dir, workspaces, *,
              custodian, out_binding_path, frozen_at):
    """Bind H05's frozen exam manifest and hidden answer hash into the register."""
    scorer.verify_register_data(register, repo_root)
    exam = register["exam_registration"]
    rules = exam["rules"]
    require(exam.get("rules_frozen_before_scoring") is True
            and exam.get("rules_sha256") == scorer.canonical_sha256(rules),
            "RULES_CHANGED", "exam rules were not frozen before binding")
    authors = register["review"]["implementation_authors"]
    require(isinstance(custodian, str) and custodian and custodian not in authors,
            "REVIEWER_NOT_INDEPENDENT",
            "hidden test custodian must be independent of implementation authors")
    require(isinstance(frozen_at, str) and frozen_at, "INVALID_BINDING",
            "binding needs a frozen_at timestamp")
    manifest_path = Path(manifest_path).resolve(strict=True)
    manifest = _validate_exam_manifest(register, manifest_path)
    ws = _workspace_list(repo_root, workspaces)
    inspected = inspect_hidden_holdout(hidden_dir, ws)
    answers = _hidden_answers(hidden_dir, manifest, ws)
    require(bool(answers), "INVALID_HIDDEN_ANSWERS", "hidden answers are empty")

    binding = {
        "schema": 1,
        "binding_id": "slime-final-exam-v010",
        "owner_order": "H05",
        "register_id": register["register_id"],
        "register_sha256": scorer.canonical_sha256(register),
        "exam_id": manifest["exam_id"],
        "exam_manifest_sha256": sha256_file(manifest_path),
        "rules_sha256": exam["rules_sha256"],
        "task_count": len(manifest["tasks"]),
        "hidden_tree_sha256": inspected["tree_sha256"],
        "hidden_file_count": len(inspected["inventory"]),
        "hidden_tests_custodian": custodian,
        "hidden_custody": "outside every implementation workspace and repository checkout",
        "rules_frozen_before_scoring": True,
        "frozen_at": frozen_at,
    }
    out = Path(out_binding_path)
    if out.exists():
        existing = scorer.load_json_file(out, "INVALID_BINDING")
        if scorer.canonical_sha256(existing) != scorer.canonical_sha256(binding):
            raise CustodyError("EXAM_ALREADY_BOUND",
                               "a frozen exam hash cannot be replaced")
        return existing
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(json.dumps(binding, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return binding


def verify_exam_binding(binding_path, register, repo_root, manifest_path, hidden_dir,
                        workspaces):
    """Verify the frozen exam/hidden digests and workspace separation."""
    if binding_path is None or not Path(binding_path).is_file():
        raise CustodyError("EXAM_NOT_FROZEN",
                           "the H05 exam hash has not joined the register yet")
    scorer.verify_register_data(register, repo_root)
    binding = scorer.load_json_file(binding_path, "INVALID_BINDING")
    exam = register["exam_registration"]
    require(binding.get("schema") == 1 and binding.get("owner_order") == "H05"
            and binding.get("register_id") == register["register_id"]
            and binding.get("register_sha256") == scorer.canonical_sha256(register),
            "STALE_BINDING", "exam binding belongs to another register")
    require(binding.get("rules_sha256") == exam["rules_sha256"]
            and binding.get("rules_frozen_before_scoring") is True,
            "RULES_CHANGED", "exam rules changed after freezing")
    require(binding.get("hidden_tests_custodian")
            and binding["hidden_tests_custodian"] not in register["review"]["implementation_authors"],
            "REVIEWER_NOT_INDEPENDENT", "hidden test custodian is not independent")
    manifest_path = Path(manifest_path).resolve(strict=True)
    require(binding.get("exam_manifest_sha256") == sha256_file(manifest_path),
            "EXAM_MANIFEST_CHANGED", "H05 exam manifest hash differs from the register binding")
    manifest = _validate_exam_manifest(register, manifest_path)
    require(binding.get("exam_id") == manifest["exam_id"]
            and binding.get("task_count") == len(manifest["tasks"]),
            "EXAM_MANIFEST_CHANGED", "bound exam identity differs")
    ws = _workspace_list(repo_root, workspaces)
    inspected = inspect_hidden_holdout(hidden_dir, ws)
    require(binding.get("hidden_tree_sha256") == inspected["tree_sha256"],
            "HOLDOUT_CHANGED", "hidden test tree differs from the registered hash")
    require(binding.get("hidden_file_count") == len(inspected["inventory"]),
            "HOLDOUT_CHANGED", "hidden test inventory size differs")
    _hidden_answers(hidden_dir, manifest, ws)
    return binding, manifest


def _measurement_record(attempt, task_id):
    """Find a per-task measurement record; no whole-attempt fallback is allowed."""
    for container_key in ("measurements", "task_measurements", "metrics"):
        container = attempt.get(container_key)
        if isinstance(container, dict) and isinstance(container.get(task_id), dict):
            return container[task_id]
        if isinstance(container, list):
            for entry in container:
                if (isinstance(entry, dict)
                        and entry.get("task_id", entry.get("id")) == task_id):
                    return entry
    for container_key in ("tasks", "results"):
        container = attempt.get(container_key)
        if isinstance(container, dict) and isinstance(container.get(task_id), dict):
            return container[task_id]
        if isinstance(container, list):
            for entry in container:
                if (isinstance(entry, dict)
                        and entry.get("task_id", entry.get("id")) == task_id):
                    return entry
    outputs = attempt.get("outputs")
    if isinstance(outputs, dict) and isinstance(outputs.get(task_id), dict):
        return outputs[task_id]
    return None


def _measurement_values(record):
    if not isinstance(record, dict):
        return None
    if not all(key in record for key in ("time_ms", "memory_bytes", "max_size_bytes")):
        nested = record.get("limits")
        if isinstance(nested, dict):
            record = nested
    values = {}
    for key in ("time_ms", "memory_bytes", "max_size_bytes"):
        value = record.get(key)
        if not scorer.is_number(value) or value < 0:
            return None
        values[key] = value
    return values


def score_exam_attempt(binding_path, register, repo_root, manifest_path, hidden_dir,
                       workspaces, attempt):
    """Score an answer bundle against hidden answers and frozen per-task limits."""
    binding, manifest = verify_exam_binding(
        binding_path, register, repo_root, manifest_path, hidden_dir, workspaces)
    ws = _workspace_list(repo_root, workspaces)
    answers = _hidden_answers(hidden_dir, manifest, ws)
    require(isinstance(attempt, dict) and isinstance(attempt.get("attempt_id"), str)
            and attempt["attempt_id"], "INVALID_ATTEMPT", "attempt needs attempt_id")
    outputs = attempt.get("outputs")
    require(isinstance(outputs, dict), "INVALID_ATTEMPT", "attempt needs an outputs mapping")
    failed = []
    passed = 0
    for task in manifest["tasks"]:
        task_id = task["id"]
        observed = outputs.get(task_id)
        if not isinstance(observed, str):
            failed.append({"task_id": task_id, "reason": "missing_answer"})
            continue
        if observed != answers[task_id]:
            failed.append({"task_id": task_id, "reason": "wrong_answer"})
            continue
        values = _measurement_values(_measurement_record(attempt, task_id))
        if values is None:
            failed.append({"task_id": task_id, "reason": "missing_measurement"})
            continue
        limits = task["limits"]
        if any(values[key] > limits[key]
               for key in ("time_ms", "memory_bytes", "max_size_bytes")):
            failed.append({"task_id": task_id, "reason": "limit_exceeded"})
            continue
        passed += 1
    total = len(manifest["tasks"])
    return {
        "attempt_id": attempt["attempt_id"],
        "exam_id": manifest["exam_id"],
        "exam_manifest_sha256": binding["exam_manifest_sha256"],
        "score": passed,
        "total": total,
        "failed_tasks": failed,
        "accepted": passed == total and not failed,
    }


if __name__ == "__main__":
    print("Use test_custody.py or import custody from the independent evaluator.")
