#!/usr/bin/env python3
"""Proof tests for holdout custody and the H05 final-exam registration.

Run from the repository root:
    python3 -B bench/evaluation/test_custody.py
"""
import json
from pathlib import Path
import shutil
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))

import custody
import scorer


def build_private_holdout(parent):
    private = Path(parent) / "reviewer-private"
    private.mkdir()
    hidden = private / "hidden_tests"
    hidden.mkdir()
    (hidden / "case_001.txt").write_text("hidden test fixture: expected answer 42\n")
    (hidden / "hidden_manifest.json").write_text(json.dumps({
        "schema": 1,
        "cases": [{"id": "case_001", "expected": "42\n"}],
    }, indent=2))
    return private


def test_holdout_is_outside_implementation_workspace():
    register = scorer.verify_register(ROOT)
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        workspace = tmp / "implementation-workspace"
        workspace.mkdir()
        (workspace / "main.slime").write_text("fn main() { print(42) }\n")
        private = build_private_holdout(tmp)
        inspected = custody.inspect_hidden_holdout(private, workspace)
        assert len(inspected["inventory"]) == 2
        assert len(inspected["tree_sha256"]) == 64
        custody.scan_workspace_for_holdout(workspace, private, inspected["inventory"])
        require_raises(custody.CustodyError, "HOLDOUT_INSIDE_WORKSPACE",
                       lambda: custody.inspect_hidden_holdout(workspace, workspace))

        # Copying a hidden test into the implementation workspace is detected.
        leaked = workspace / "case_001.txt"
        shutil.copy2(private / "hidden_tests" / "case_001.txt", leaked)
        try:
            custody.scan_workspace_for_holdout(workspace, private, inspected["inventory"])
        except custody.CustodyError as exc:
            assert exc.code == "HOLDOUT_LEAKED", exc
        else:
            raise AssertionError("a copied hidden test in the workspace was not detected")
        leaked.unlink()

        # A symlink or direct path from the implementation workspace cannot read a hidden test.
        link = workspace / "link_to_hidden"
        link.symlink_to(private / "hidden_tests" / "case_001.txt")
        try:
            custody.scan_workspace_for_holdout(workspace, private, inspected["inventory"])
        except custody.CustodyError as exc:
            assert exc.code == "HOLDOUT_LEAKED", exc
        else:
            raise AssertionError("a symlink to a hidden test in the workspace was not detected")
        require_raises(custody.CustodyError, "HOLDOUT_INACCESSIBLE",
                       lambda: custody.read_hidden_file(private / "hidden_tests", "case_001.txt",
                                                       [workspace], caller=workspace))
        require_raises(custody.CustodyError, "HOLDOUT_INACCESSIBLE",
                       lambda: custody.read_hidden_file(workspace, "link_to_hidden",
                                                       [workspace], caller=workspace))
        # The independent scorer, which is not in an implementation workspace, may read it.
        assert b"expected answer 42" in custody.read_hidden_file(
            private / "hidden_tests", "case_001.txt", [workspace])


def make_synthetic_exam(tmp):
    """Test-only fixture: not an exam in the repository. Mirrors the H05 binding contract."""
    exam_dir = tmp / "h05-exam"
    exam_dir.mkdir()
    tasks = []
    for i in range(200):
        tasks.append({
            "id": f"task-{i:03d}",
            "limits": {"time_ms": 1000, "memory_bytes": 64 * 1024 * 1024, "max_size_bytes": 4096},
        })
    manifest_path = exam_dir / "manifest.json"
    manifest = {
        "schema": "slime-exam-1",
        "exam_id": "synthetic-exam-control",
        "tasks": tasks,
    }
    manifest_path.write_text(json.dumps(manifest, indent=2))
    private = tmp / "h05-private"
    private.mkdir()
    hidden = private / "hidden"
    hidden.mkdir()
    answers = {task["id"]: f"answer {task['id']}\n" for task in tasks}
    (hidden / "hidden_answers.json").write_text(json.dumps({
        "schema": 1,
        "answers": answers,
    }, indent=2))
    (hidden / "hidden_test_runner.py").write_text(
        "# synthetic hidden test runner fixture; never committed\n"
        "print('hidden tests stay outside implementation workspaces')\n")
    return manifest_path, hidden, tasks


def test_exam_rules_fixed_before_scoring_and_planted_wrong_answer():
    register = scorer.verify_register(ROOT)
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        workspace = tmp / "workspace"
        workspace.mkdir()
        manifest_path, hidden, tasks = make_synthetic_exam(tmp)
        binding_path = tmp / "exam-binding.json"

        # Scoring before the H05 manifest hash is bound is refused.
        correct_outputs = {task["id"]: f"answer {task['id']}\n" for task in tasks}
        attempt = {"attempt_id": "attempt-1", "outputs": correct_outputs}
        require_raises(custody.CustodyError, "EXAM_NOT_FROZEN",
                       lambda: custody.score_exam_attempt(
                           binding_path, register, ROOT, manifest_path, hidden,
                           [ROOT, workspace], attempt))

        # Hidden tests may not be placed inside an implementation workspace.
        require_raises(custody.CustodyError, "HOLDOUT_INSIDE_WORKSPACE",
                       lambda: custody.bind_exam(
                           register, ROOT, manifest_path, workspace,
                           [ROOT, workspace], custodian="independent-reviewer",
                           out_binding_path=binding_path,
                           frozen_at="2026-12-29T00:00:00Z"))

        # An implementation workspace cannot read the hidden answers through this tooling.
        hidden_file = hidden / "hidden_answers.json"
        require_raises(custody.CustodyError, "HOLDOUT_INACCESSIBLE",
                       lambda: custody.read_hidden_file(
                           hidden, "hidden_answers.json", [ROOT, workspace],
                           caller=workspace))

        binding = custody.bind_exam(
            register, ROOT, manifest_path, hidden, [ROOT, workspace],
            custodian="independent-reviewer", out_binding_path=binding_path,
            frozen_at="2026-12-29T00:00:00Z")
        assert binding["exam_manifest_sha256"] == custody.sha256_file(manifest_path)
        assert binding["rules_sha256"] == register["exam_registration"]["rules_sha256"]
        assert binding["hidden_tree_sha256"] == custody.hash_directory(hidden)["tree_sha256"]

        # The binding is immutable; a different manifest cannot overwrite it.
        changed_manifest = tmp / "other-manifest.json"
        changed = json.loads(manifest_path.read_text())
        changed["exam_id"] = "changed-exam"
        changed_manifest.write_text(json.dumps(changed))
        require_raises(custody.CustodyError, "EXAM_ALREADY_BOUND",
                       lambda: custody.bind_exam(
                           register, ROOT, changed_manifest, hidden,
                           [ROOT, workspace], custodian="independent-reviewer",
                           out_binding_path=binding_path,
                           frozen_at="2026-12-30T00:00:00Z"))

        # Passing control: a perfect reference answer scores 200/200.
        result = custody.score_exam_attempt(
            binding_path, register, ROOT, manifest_path, hidden,
            [ROOT, workspace], attempt)
        assert result["accepted"] is True, result
        assert result["score"] == 200 and result["total"] == 200, result
        assert result["failed_tasks"] == []

        # Attack: one planted wrong answer must fail and cannot be accepted.
        planted = dict(correct_outputs)
        planted["task-042"] = "wrong planted answer\n"
        wrong = {"attempt_id": "attempt-2", "outputs": planted}
        result = custody.score_exam_attempt(
            binding_path, register, ROOT, manifest_path, hidden,
            [ROOT, workspace], wrong)
        assert result["accepted"] is False, result
        assert result["score"] == 199, result
        assert len(result["failed_tasks"]) == 1, result
        assert result["failed_tasks"][0]["task_id"] == "task-042"
        assert result["failed_tasks"][0]["reason"] == "wrong_answer"

        # Tampering with a hidden test after binding is detected.
        hidden_file.write_text(hidden_file.read_text() + " ")
        require_raises(custody.CustodyError, "HOLDOUT_CHANGED",
                       lambda: custody.score_exam_attempt(
                           binding_path, register, ROOT, manifest_path, hidden,
                           [ROOT, workspace], attempt))


def require_raises(error_type, code, fn):
    try:
        fn()
    except error_type as exc:
        assert getattr(exc, "code", None) == code, exc
    else:
        raise AssertionError(f"expected {error_type.__name__} {code}")


if __name__ == "__main__":
    tests = [value for name, value in sorted(globals().items()) if name.startswith("test_")]
    for test in tests:
        test()
        print(f"ok {test.__name__}")
    print(f"{len(tests)} custody tests passed")
