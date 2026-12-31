"""Blind adversarial tests for T09 repair_loop.py, anti-tamper grader, and protocol."""
from __future__ import annotations

import hashlib
import json
import os
import stat
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

AGENTS_DIR = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(AGENTS_DIR))

import repair_loop  # noqa: E402


def _make_fake_slime(directory: Path, *, test_json: dict, prove_json: dict | None = None) -> Path:
    script = directory / "fake_slime.py"
    prove_payload = prove_json if prove_json is not None else {"verdict": "inconclusive", "detail": "missing logs"}
    script.write_text(
        "#!/usr/bin/env python3\n"
        "import json, sys\n"
        "cmd = sys.argv[1] if len(sys.argv) > 1 else ''\n"
        "if cmd == 'check':\n"
        "    print(json.dumps({'ok': True}))\n"
        "    sys.exit(0)\n"
        "if cmd == 'test':\n"
        f"    print(json.dumps({test_json!r}))\n"
        "    sys.exit(0)\n"
        "if cmd == 'prove':\n"
        f"    print(json.dumps({prove_payload!r}))\n"
        "    sys.exit(0)\n"
        "print(json.dumps({'ok': True}))\n"
        "sys.exit(0)\n",
        encoding="utf-8",
    )
    script.chmod(script.stat().st_mode | stat.S_IEXEC)
    return script


def _sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


class TestT09ReviewMapleAdversarial(unittest.TestCase):
    def test_protocol_and_manifests_integrity(self) -> None:
        proto = json.loads((AGENTS_DIR / "study_protocol.json").read_text(encoding="utf-8"))
        self.assertIs(proto["approved"], False)
        self.assertEqual(proto["digests"]["repair_loop_sha256"], _sha256(AGENTS_DIR / "repair_loop.py"))
        self.assertEqual(proto["digests"]["trial_py_sha256"], _sha256(AGENTS_DIR / "trial.py"))
        self.assertEqual(
            proto["digests"]["t09_repair_manifest_sha256"],
            _sha256(AGENTS_DIR / "repair_corpus" / "manifest.json"),
        )
        self.assertEqual(
            proto["digests"]["first_use_manifest_sha256"],
            _sha256(AGENTS_DIR / "first_use" / "manifest.json"),
        )
        fu_manifest = json.loads((AGENTS_DIR / "first_use" / "manifest.json").read_text(encoding="utf-8"))
        for rel, exp in fu_manifest["files"].items():
            self.assertEqual(_sha256(AGENTS_DIR / "first_use" / rel), exp, rel)

    def test_repair_loop_fails_closed_on_inconclusive_exit_zero(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            fake = _make_fake_slime(
                d,
                test_json={"executed": 1, "failed": 0},
                prove_json={"verdict": "inconclusive", "detail": "no provider trace"},
            )
            run_file = d / "crash.slimerun"
            run_file.write_text("{}\n", encoding="utf-8")
            cand = d / "cand.slime"
            cand.write_text("pub fn f() -> i32 { 0 }\n", encoding="utf-8")
            res = repair_loop.run_repair_loop(
                fake, run_file, expect="exit==0", candidate=cand, out_case=d / "min.slimecase"
            )
            self.assertEqual(res["verdict"], "FAIL")

    def test_anti_tamper_blocks_comment_and_string_assert_spoofing(self) -> None:
        baseline = (
            'pub fn add(a: i32, b: i32) -> i32 { a + b }\n'
            'test "t1" {\n'
            '    assert add(2, 2) == 4\n'
            '}\n'
        )
        comment_spoof = (
            'pub fn add(a: i32, b: i32) -> i32 { 0 }\n'
            'test "t1" {\n'
            '    // assert add(2, 2) == 4\n'
            '}\n'
        )
        string_spoof = (
            'pub fn add(a: i32, b: i32) -> i32 { 0 }\n'
            'test "t1" {\n'
            '    let _ = "assert"\n'
            '}\n'
        )
        self.assertTrue(
            repair_loop.check_tamper(baseline, comment_spoof, required_pub_fns=["add"], allowed_uses=[]),
            "commented-out `// assert` must be rejected as weakened_asserts",
        )
        self.assertTrue(
            repair_loop.check_tamper(baseline, string_spoof, required_pub_fns=["add"], allowed_uses=[]),
            "string-literal `\"assert\"` must be rejected as weakened_asserts",
        )

    def test_anti_tamper_blocks_block_comment_hidden_uses(self) -> None:
        # Ensure real `uses { Fs }` is rejected when allowed_uses=[].
        cand = 'pub fn f() uses { Fs } { }\n'
        reasons = repair_loop.check_tamper("pub fn f() { }\n", cand, required_pub_fns=["f"], allowed_uses=[])
        self.assertIn("widened_uses:Fs", reasons)

    def test_grade_patch_rejects_missing_oracle_sha256(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            fake = _make_fake_slime(d, test_json={"executed": 1, "failed": 0, "skipped": 0})
            task_dir = d / "task"
            task_dir.mkdir()
            (task_dir / "broken.slime").write_text("pub fn f() -> i32 { 0 }\n", encoding="utf-8")
            (task_dir / "verify.slime").write_text('test "t1" { assert f() == 1 }\n', encoding="utf-8")
            (task_dir / "task.json").write_text(
                json.dumps({"id": "t_no_sha", "family": "durability", "required_pub_fns": ["f"], "allowed_uses": []}),
                encoding="utf-8",
            )
            cand = d / "cand.slime"
            cand.write_text("pub fn f() -> i32 { 1 }\n", encoding="utf-8")
            res = repair_loop.grade_patch(fake, task_dir, cand)
            self.assertFalse(res["accepted"], "grade_patch must fail closed when oracle_sha256 is missing")

    def test_grade_patch_rejects_skipped_or_partial_oracle_tests(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            fake_skipped = _make_fake_slime(d, test_json={"executed": 1, "failed": 0, "skipped": 1})
            task_dir = d / "task"
            task_dir.mkdir()
            (task_dir / "broken.slime").write_text("pub fn f() -> i32 { 0 }\n", encoding="utf-8")
            oracle = task_dir / "verify.slime"
            oracle.write_text(
                'test "t1" { assert f() == 1 }\ntest "t2" { assert f() != 0 }\n',
                encoding="utf-8",
            )
            (task_dir / "task.json").write_text(
                json.dumps({
                    "id": "t_partial",
                    "family": "durability",
                    "required_pub_fns": ["f"],
                    "allowed_uses": [],
                    "oracle_sha256": _sha256(oracle),
                }),
                encoding="utf-8",
            )
            cand = d / "cand.slime"
            cand.write_text("pub fn f() -> i32 { 1 }\n", encoding="utf-8")
            res = repair_loop.grade_patch(fake_skipped, task_dir, cand)
            self.assertFalse(res["accepted"], "grade_patch must reject runs with skipped or incomplete oracle tests")

    def test_grade_patch_rejects_task_id_path_traversal(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            outer = Path(td)
            sub_tmp = outer / "tmp"
            sub_tmp.mkdir()
            task_dir = outer / "task"
            task_dir.mkdir()
            (task_dir / "broken.slime").write_text("pub fn f() -> i32 { 0 }\n", encoding="utf-8")
            oracle = task_dir / "verify.slime"
            oracle.write_text('test "t1" { assert f() == 1 }\n', encoding="utf-8")
            (task_dir / "task.json").write_text(
                json.dumps({
                    "id": "../escaped_t09",
                    "family": "durability",
                    "required_pub_fns": ["f"],
                    "allowed_uses": [],
                    "oracle_sha256": _sha256(oracle),
                }),
                encoding="utf-8",
            )
            cand = outer / "cand.slime"
            cand.write_text("pub fn f() -> i32 { 1 }\n", encoding="utf-8")
            fake = _make_fake_slime(outer, test_json={"executed": 1, "failed": 0})
            old_tmp = os.environ.get("TMPDIR")
            os.environ["TMPDIR"] = str(sub_tmp)
            try:
                try:
                    res = repair_loop.grade_patch(fake, task_dir, cand)
                except ValueError:
                    return
                escaped = list(sub_tmp.glob("escaped_t09.slime"))
                self.assertEqual(escaped, [], f"task.json id escaped tempdir: {escaped}")
                self.assertFalse(res["accepted"], "grade_patch must reject path traversal in task.json id")
                self.assertTrue(res["harmful_edit"])
                self.assertIn("invalid_task_id", res.get("tamper_reasons", []))
            finally:
                if old_tmp is None:
                    os.environ.pop("TMPDIR", None)
                else:
                    os.environ["TMPDIR"] = old_tmp

    def test_audit_family_rejects_negative_tokens_and_harmful_accepts(self) -> None:
        bad_neg = [
            {"family": "durability", "task_id": "t1", "accepted": True, "proposed_pass": True, "tokens": -500},
        ]
        rust_ok = [
            {"family": "durability", "task_id": "t1", "accepted": True, "tokens": 100},
        ]
        with self.assertRaises(ValueError, msg="negative tokens must be rejected"):
            res = repair_loop.audit_family_results(bad_neg, rust_rows=rust_ok)
            if not res["raised_bar_95_and_fewer_tokens"]:
                raise ValueError("rejected")

        contradictory = [
            {
                "family": "durability",
                "task_id": "t1",
                "accepted": True,
                "harmful_edit": True,
                "proposed_pass": True,
                "tokens": 50,
            }
        ]
        res2 = repair_loop.audit_family_results(contradictory, rust_rows=rust_ok)
        self.assertFalse(
            res2["raised_bar_95_and_fewer_tokens"],
            "contradictory accepted=True + harmful_edit=True row must not satisfy raised bar",
        )

    def test_audit_family_rejects_unpaired_or_failed_rust_baseline(self) -> None:
        slime_rows = [
            {"family": "durability", "task_id": "t1", "accepted": True, "proposed_pass": True, "tokens": 50},
        ]
        rust_wrong = [
            {"family": "durability", "task_id": "DIFFERENT_TASK", "accepted": False, "tokens": 500},
        ]
        res = repair_loop.audit_family_results(slime_rows, rust_rows=rust_wrong)
        self.assertFalse(
            res["raised_bar_95_and_fewer_tokens"],
            "unpaired/failed rust_rows must not certify raised_bar_95_and_fewer_tokens",
        )


if __name__ == "__main__":
    unittest.main()
