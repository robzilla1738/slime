"""The public examples alone are never a passing final exam."""

import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import check_exam
import check_isolation
import freeze_lib
import score
import stage
sys.path.insert(0, str(freeze_lib.ROOT))
from hidden import oracles


class OutputProtocolTests(unittest.TestCase):
    @patch.object(score, "run_cmd")
    def test_silent_unit_uses_the_stdout_field(self, run):
        run.return_value = {"returncode": 0, "stdout": '{"stdout":"","value":"()"}\n'}
        result = score.run_interpreted(["slime", "run"])
        run.assert_called_once_with(["slime", "run", "--json"])
        self.assertEqual(result["stdout"], "")
        self.assertEqual(result["stdout_bytes"], 0)

    @patch.object(score, "run_cmd")
    def test_exclusive_byte_stream_is_never_decoded_as_a_json_envelope(self, run):
        payload = '{"stdout":"other"}\n'
        run.side_effect = [
            {
                "returncode": 1,
                "stdout": "",
                "stderr": "error: Stdio.write_bytes needs exclusive access to stdout. Remove --json\n",
            },
            {"returncode": 0, "stdout": payload, "stdout_bytes": len(payload)},
        ]
        result = score.run_interpreted(["slime", "run"])
        run.assert_called_with(["slime", "run"])
        self.assertEqual(result["stdout"], payload)

    @patch.object(score, "run_cmd")
    def test_program_failures_never_retry(self, run):
        run.return_value = {"returncode": 1, "stderr": "trap", "stdout": ""}
        result = score.run_interpreted(["slime", "run"])
        self.assertEqual(result["returncode"], 1)
        run.assert_called_once()

    @patch.object(score, "run_cmd")
    def test_missing_envelope_is_a_failure(self, run):
        run.return_value = {"returncode": 0, "stdout": "looks correct\n", "stderr": ""}
        result = score.run_interpreted(["slime", "run"])
        self.assertNotEqual(result["returncode"], 0)


def exam_cases(task_id):
    task = json.loads(next(score.TASKS_DIR.glob(f"{task_id}_*.json")).read_text())
    return score.load_case_list(task_id, task)


class ContractTests(unittest.TestCase):
    def test_keys_ordered_before_adding_delimiter(self):
        for task_id in ("T012", "T093"):
            for case in exam_cases(task_id):
                lines = case["expected_stdout"].splitlines()
                keys = [s.partition("=")[0] for s in lines if "=" in s]
                self.assertEqual(keys, sorted(set(keys)), (task_id, case["name"]))

    def test_checkers_moves_change_rank_and_file(self):
        for case in exam_cases("T071"):
            piece, square = case["stdin"].split()
            if piece not in ("r", "R", "b", "B"):
                continue
            file, rank = square
            moves = []
            for x in "abcdefgh":
                for y in "12345678":
                    if abs(ord(x) - ord(file)) != 1 or abs(int(y) - int(rank)) != 1:
                        continue
                    if piece.isupper() or (piece == "r") == (y < rank):
                        moves.append(x + y)
            with self.subTest(case=case["name"]):
                self.assertEqual(case["expected_stdout"], (" ".join(moves) or "none") + "\n")

    def test_failed_flash_write_consumes_enable(self):
        for invalid in ("8 1", "0 256", "-1 1", "2 -1"):
            case = {"stdin": f"WREN\nWRITE {invalid}\nWRITE 2 3\n"}
            expected = "ok\nerr\nerr\nmem=0,0,0,0,0,0,0,0\n"
            self.assertEqual(oracles.o_T104(case), expected)
            for sample in exam_cases("T104"):
                if sample["stdin"] == case["stdin"]:
                    self.assertEqual(sample["expected_stdout"], expected)

    def test_non_utf8_output_does_not_match_a_replacement_character(self):
        cmd = [sys.executable, "-c", "import sys; sys.stdout.buffer.write(bytes([255]))"]
        result = score.run_cmd(cmd)
        self.assertEqual(result["returncode"], 0)
        self.assertNotEqual(result["stdout"], "\ufffd")
        self.assertEqual(result["stdout"].encode("utf-8", "surrogateescape"), bytes([255]))


class ChallengeTest(unittest.TestCase):
    def test_native_rss_must_be_measured_and_within_limit(self):
        for peak in (None, 0, -1, 16385):
            self.assertFalse(score.valid_rss(peak, 16), peak)
        self.assertTrue(score.valid_rss(16384, 16))

    def test_reused_solver_workspace_cannot_carry_an_answer(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "T001"
            stage.stage_one("T001", out)
            old = out / "src/main.slime"
            old.write_text("previous attempt")
            with self.assertRaises(FileExistsError):
                stage.stage_one("T001", out)
            self.assertEqual(old.read_text(), "previous attempt")

    def test_task_selection_must_be_nonempty_and_unique(self):
        tasks = [{"id": "T001"}, {"id": "T002"}]
        self.assertEqual(score.select_tasks(tasks, None), tasks)
        self.assertEqual(score.select_tasks(tasks, "T002"), tasks[1:])
        for request in ("", "T001,", "T003", "T001,T001"):
            with self.assertRaises(ValueError):
                score.select_tasks(tasks, request)

    def test_private_payload_is_excluded_from_the_public_tree(self):
        self.assertFalse((freeze_lib.ROOT / "hidden/challenge").exists())
        self.assertTrue((freeze_lib.ROOT / "CHALLENGE.json").is_file())
        self.assertNotIn("SLIME_EXAM_PRIVATE", score.make_case_env({}))

    def test_scoring_requires_a_verified_challenge(self):
        with patch.dict(os.environ, {}, clear=True):
            with self.assertRaises(ValueError):
                freeze_lib.verify_challenge()
        with tempfile.TemporaryDirectory() as tmp:
            (Path(tmp) / "cases.json").write_text("{}")
            with patch.dict(os.environ, SLIME_EXAM_PRIVATE=tmp):
                with self.assertRaises(ValueError):
                    freeze_lib.verify_challenge()

    def test_public_control(self):
        task = json.loads(next(score.TASKS_DIR.glob("T001_*.json")).read_text())
        cases = score.load_case_list(task["id"], task)
        self.assertEqual([x["stdin"] for x in cases[:2]], [x["stdin"] for x in task["public_cases"]])

    def test_every_answer_is_checked_against_independent_cases(self):
        for path in sorted(score.TASKS_DIR.glob("*.json")):
            task = json.loads(path.read_text())
            cases = score.load_case_list(task["id"], task)
            fresh = [c for c in cases if c.get("author") == "larch"]
            self.assertGreaterEqual(len(fresh), 3, task["id"])
            self.assertTrue(all(c["visibility"] == "hidden" for c in fresh))
            self.assertEqual(len(fresh), len({c["stdin"] for c in fresh}))
            public = {c["stdin"] for c in task["public_cases"]}
            self.assertTrue(public.isdisjoint(c["stdin"] for c in fresh), task["id"])

    def test_exit_and_file_changes_fail_even_with_correct_stdout(self):
        expected = {"expected_stdout": "ok", "expected_exit": 2, "expected_files": {"note": "x"}}
        answer = {"stdout": "ok", "exit": 2, "files": {"note": "x"}}
        self.assertEqual(check_exam.mismatches(expected, answer), [])
        self.assertEqual(check_exam.mismatches(expected, dict(answer, exit=0)), ["exit"])
        self.assertEqual(check_exam.mismatches(expected, dict(answer, files={})), ["files"])

    def test_isolation_checks_material_outside_public_examples(self):
        cases = [{"stdin": "redacted\n"}, {"stdin": "public\n"}]
        self.assertEqual(check_isolation.leaks(cases, {"public\n"}, "public\n"), [])
        self.assertEqual(check_isolation.leaks(cases, {"public\n"}, "memo: redacted\n"), [0])


if __name__ == "__main__":
    unittest.main()
