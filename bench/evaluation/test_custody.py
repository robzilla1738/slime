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


def valid_measurements(tasks):
    return {
        task["id"]: {"time_ms": 10, "memory_bytes": 1024, "max_size_bytes": 128}
        for task in tasks
    }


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
        measurements = valid_measurements(tasks)
        attempt = {"attempt_id": "attempt-1", "outputs": correct_outputs,
                   "measurements": measurements}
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
        wrong = {"attempt_id": "attempt-2", "outputs": planted,
                 "measurements": measurements}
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


def test_exam_schema_is_enforced():
    register = scorer.verify_register(ROOT)
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        workspace = tmp / "workspace"
        workspace.mkdir()
        manifest_path, hidden, _ = make_synthetic_exam(tmp)
        wrong_schema_path = tmp / "wrong-schema-manifest.json"
        wrong_schema = json.loads(manifest_path.read_text())
        wrong_schema["schema"] = "not-slime-exam"
        wrong_schema_path.write_text(json.dumps(wrong_schema, indent=2))
        bad_binding = tmp / "bad-schema-binding.json"
        require_raises(custody.CustodyError, "INVALID_EXAM_MANIFEST",
                       lambda: custody.bind_exam(
                           register, ROOT, wrong_schema_path, hidden,
                           [ROOT, workspace], custodian="independent-reviewer",
                           out_binding_path=bad_binding,
                           frozen_at="2026-12-29T00:00:00Z"))
        assert not bad_binding.exists(), "wrong-schema exam wrote a binding"


def test_exam_missing_and_over_limit_measurements_fail_closed():
    register = scorer.verify_register(ROOT)
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        workspace = tmp / "workspace"
        workspace.mkdir()
        manifest_path, hidden, tasks = make_synthetic_exam(tmp)
        binding_path = tmp / "exam-binding.json"
        custody.bind_exam(register, ROOT, manifest_path, hidden, [ROOT, workspace],
                          custodian="independent-reviewer",
                          out_binding_path=binding_path,
                          frozen_at="2026-12-29T00:00:00Z")
        correct_outputs = {task["id"]: f"answer {task['id']}\n" for task in tasks}
        measurements = valid_measurements(tasks)

        # Missing measurements fail closed; there is no output-only acceptance.
        no_measurements = {"attempt_id": "attempt-3", "outputs": correct_outputs}
        result = custody.score_exam_attempt(
            binding_path, register, ROOT, manifest_path, hidden,
            [ROOT, workspace], no_measurements)
        assert result["accepted"] is False, result
        assert result["score"] == 0, result
        assert len(result["failed_tasks"]) == 200, result
        assert {f["reason"] for f in result["failed_tasks"]} == {"missing_measurement"}

        # Every metric above its frozen limit fails closed.
        over_limit = {
            task_id: {"time_ms": 999999, "memory_bytes": 999999999, "max_size_bytes": 999999}
            for task_id in correct_outputs
        }
        too_slow = {"attempt_id": "attempt-4", "outputs": correct_outputs,
                    "measurements": over_limit}
        result = custody.score_exam_attempt(
            binding_path, register, ROOT, manifest_path, hidden,
            [ROOT, workspace], too_slow)
        assert result["accepted"] is False, result
        assert result["score"] == 0, result
        assert {f["reason"] for f in result["failed_tasks"]} == {"limit_exceeded"}

        # One task over one frozen limit fails that task only.
        one_over = {task_id: dict(metrics) for task_id, metrics in measurements.items()}
        one_over["task-007"]["time_ms"] = 1001
        mostly_ok = {"attempt_id": "attempt-5", "outputs": correct_outputs,
                     "measurements": one_over}
        result = custody.score_exam_attempt(
            binding_path, register, ROOT, manifest_path, hidden,
            [ROOT, workspace], mostly_ok)
        assert result["accepted"] is False, result
        assert result["score"] == 199, result
        assert result["failed_tasks"] == [
            {"task_id": "task-007", "reason": "limit_exceeded"}
        ], result


def test_exam_only_documented_measurement_shape_is_accepted():
    register = scorer.verify_register(ROOT)
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        workspace = tmp / "workspace"
        workspace.mkdir()
        manifest_path, hidden, tasks = make_synthetic_exam(tmp)
        binding_path = tmp / "exam-binding.json"
        custody.bind_exam(register, ROOT, manifest_path, hidden, [ROOT, workspace],
                          custodian="independent-reviewer",
                          out_binding_path=binding_path,
                          frozen_at="2026-12-29T00:00:00Z")
        correct_outputs = {task["id"]: f"answer {task['id']}\n" for task in tasks}
        measurements = valid_measurements(tasks)

        # Documented positive control remains 200/200.
        good = {"attempt_id": "documented-good", "outputs": correct_outputs,
                "measurements": measurements}
        result = custody.score_exam_attempt(
            binding_path, register, ROOT, manifest_path, hidden,
            [ROOT, workspace], good)
        assert result["accepted"] is True and result["score"] == 200, result

        # Nested limits is not a measurement and must fail closed.
        nested_limits = {
            task_id: {"limits": {"time_ms": 1, "memory_bytes": 1, "max_size_bytes": 1}}
            for task_id in correct_outputs
        }
        nested = {"attempt_id": "nested-limits", "outputs": correct_outputs,
                  "measurements": nested_limits}
        result = custody.score_exam_attempt(
            binding_path, register, ROOT, manifest_path, hidden,
            [ROOT, workspace], nested)
        assert result["accepted"] is False and result["score"] == 0, result
        assert {f["reason"] for f in result["failed_tasks"]} == {"missing_measurement"}

        # Missing or empty top-level fields cannot fall back to nested limits.
        for index, record in enumerate([
            {"time_ms": 1, "limits": {"time_ms": 1, "memory_bytes": 1, "max_size_bytes": 1}},
            {"time_ms": "", "memory_bytes": None, "max_size_bytes": None,
             "limits": {"time_ms": 1, "memory_bytes": 1, "max_size_bytes": 1}},
            {"limits": {"time_ms": 1, "memory_bytes": 1, "max_size_bytes": 1},
             "time_ms": None, "memory_bytes": None, "max_size_bytes": None},
        ]):
            partial = {"attempt_id": f"partial-{index}", "outputs": correct_outputs,
                       "measurements": {task_id: record for task_id in correct_outputs}}
            result = custody.score_exam_attempt(
                binding_path, register, ROOT, manifest_path, hidden,
                [ROOT, workspace], partial)
            assert result["accepted"] is False and result["score"] == 0, result
            assert {f["reason"] for f in result["failed_tasks"]} == {"missing_measurement"}

        # Undocumented containers are not accepted.
        for container in ("metrics", "tasks", "results", "task_measurements"):
            alias = {"attempt_id": f"alias-{container}", "outputs": correct_outputs,
                     container: measurements}
            result = custody.score_exam_attempt(
                binding_path, register, ROOT, manifest_path, hidden,
                [ROOT, workspace], alias)
            assert result["accepted"] is False and result["score"] == 0, result
            assert {f["reason"] for f in result["failed_tasks"]} == {"missing_measurement"}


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
