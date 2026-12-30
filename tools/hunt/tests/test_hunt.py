"""Unit and control tests for the hunt tools. Run from the repository root:

    python3 -B -m unittest discover -s tools/hunt/tests -v
"""

from __future__ import annotations

import os
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import common  # noqa: E402
import crash_sweep  # noqa: E402
import known  # noqa: E402
import parser_format_fuzz  # noqa: E402
import review_faults  # noqa: E402


class KnownFailuresTests(unittest.TestCase):
    def test_register_is_valid_and_covers_historical_and_ignored(self):
        data = known.load_register()
        self.assertGreaterEqual(len(data["failures"]), 25)
        self.assertGreaterEqual(len(data["expected_skips"]), 10)
        self.assertTrue(all(entry.get("owner") for entry in data["failures"]))

    def test_known_failure_and_expected_skip_match(self):
        data = known.load_register()
        sample = (f"test {data['failures'][0]['test']} ... FAILED\n"
                  f"test {data['expected_skips'][0]['test']} ... ignored\n")
        result = known.match_log(sample, data)
        self.assertTrue(result["ok"])
        self.assertEqual(len(result["failed"]), 1)
        self.assertEqual(len(result["ignored"]), 1)

    def test_untracked_failure_is_refused(self):
        data = known.load_register()
        result = known.match_log("test brand_new_defect ... FAILED\n", data)
        self.assertFalse(result["ok"])
        self.assertEqual(result["untracked_failures"], ["brand_new_defect"])

    def test_unreported_ignore_is_refused(self):
        data = known.load_register()
        result = known.match_log("test surprise_skip ... ignored\n", data)
        self.assertFalse(result["ok"])
        self.assertEqual(result["unreported_ignores"], ["surprise_skip"])

    def test_add_failure_requires_owner_and_test(self):
        data = known.load_register()
        with self.assertRaises(ValueError):
            known.add_failure(data, test="x", owner="", reason="r", source="s", test_file="t")
        entry = known.add_failure(data, test="new_case", owner="H09", reason="planted check",
                                  source="unit-test", test_file="crates/x/tests/new.rs")
        self.assertEqual(entry["owner"], "H09")
        result = known.match_log("test new_case ... FAILED\n", data)
        self.assertTrue(result["ok"])


class ShrinkAndCrashTests(unittest.TestCase):
    def test_shrink_text_minimizes_a_failing_line(self):
        text = "keep\nnoise one\nbad token\nnoise two\ntrailing\n"
        minimized, attempts = common.shrink_text(text, lambda candidate: "bad" in candidate)
        self.assertIn("bad", minimized)
        self.assertNotIn("noise one", minimized)
        self.assertLess(len(minimized), len(text))
        self.assertGreater(attempts, 0)

    def test_crash_predicates(self):
        ok = common.CommandResult(["x"], 1, "error", "", 0.1, False)
        panicked = common.CommandResult(["x"], 101, "", "thread 'main' panicked at src/x.rs", 0.1, False)
        signaled = common.CommandResult(["x"], -11, "", "", 0.1, False)
        timed_out = common.CommandResult(["x"], 124, "", "", 10.0, True)
        self.assertFalse(crash_sweep.is_crash(ok))
        self.assertTrue(parser_format_fuzz.not_crash(ok))
        self.assertTrue(crash_sweep.is_crash(panicked))
        self.assertTrue(crash_sweep.is_crash(signaled))
        self.assertTrue(crash_sweep.is_crash(timed_out))
        self.assertFalse(parser_format_fuzz.not_crash(panicked))

    def test_parser_fuzz_detects_planted_crash_and_shrinks(self):
        with tempfile.TemporaryDirectory() as tmp:
            tool = Path(tmp) / "fake-slime"
            tool.write_text(
                "#!/usr/bin/env python3\n"
                "import pathlib, sys\n"
                "args = sys.argv[1:]\n"
                "path = pathlib.Path(args[-1])\n"
                "text = path.read_text()\n"
                "if 'CRASH_TOKEN' in text:\n"
                "    print('thread main panicked at planted crash', file=sys.stderr)\n"
                "    sys.exit(101)\n"
                "if args[0] == 'fmt' and '--check' not in args:\n"
                "    path.write_text(text.strip() + '\\n')\n"
                "sys.exit(0 if args[0] == 'check' or args[0] == 'fmt' else 2)\n",
                encoding="utf-8",
            )
            tool.chmod(tool.stat().st_mode | stat.S_IXUSR)
            work = Path(tmp) / "work"
            work.mkdir()
            bad = "line one\nline two\nCRASH_TOKEN\nline four\n"
            result = parser_format_fuzz.evaluate_case(str(tool), bad, 5.0, work)
            self.assertFalse(result["ok"])
            self.assertEqual(result["kind"], "check-crash")
            minimized, _ = parser_format_fuzz.shrink_failure(str(tool), result["kind"], bad, 5.0, work)
            self.assertIn("CRASH_TOKEN", minimized)
            self.assertNotIn("line four", minimized)


class ReviewFaultTests(unittest.TestCase):
    def _manifest(self, tmp: Path) -> dict:
        cases = []
        index = 1
        for kind in review_faults.KINDS:
            for number in range(review_faults.PER_KIND):
                cases.append({"id": f"case-{index:03d}", "kind": kind, "control": False,
                              "file": f"src/{kind}_{number}.rs", "description": f"{kind} {number}",
                              "branch": f"hunt-throwaway/case-{index:03d}", "commit": "0" * 40,
                              "packet_sha256": "0" * 64})
                index += 1
        for number in range(review_faults.CONTROLS):
            cases.append({"id": f"case-{index:03d}", "kind": "control", "control": True,
                          "file": f"src/control_{number}.rs", "description": "comment only",
                          "branch": f"hunt-throwaway/case-{index:03d}", "commit": "0" * 40,
                          "packet_sha256": "0" * 64})
            index += 1
        return {"schema": 1, "seed": 1, "base": "4" * 40,
                "counts": {"planted": 200, "controls": 20,
                           "kinds": {kind: review_faults.PER_KIND for kind in review_faults.KINDS}},
                "cases": cases, "batches": [], "lessons": review_faults.LESSONS}

    def test_score_and_guide_record_slipped_fault(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            manifest_path = tmp / "manifest.json"
            common.write_json(manifest_path, self._manifest(tmp))
            decisions = []
            for index in range(1, 221):
                kind_index = (index - 1) // 20
                if index == 221 - 20:
                    pass
                case_id = f"case-{index:03d}"
                decision = "return"
                if case_id == "case-001":
                    decision = "accept"
                elif case_id.startswith("case-2") and int(case_id.split("-")[1]) >= 201:
                    decision = "accept"
                decisions.append({"id": case_id, "decision": decision,
                                  "reason": "planted issue" if decision == "return" else "looks fine"})
            decision_path = tmp / "reviewer-01.json"
            common.write_json(decision_path, {"reviewer": "reviewer-01", "decisions": decisions})
            guide = tmp / "REVIEW-GUIDE.md"
            guide.write_text("# Review guide\n\n## Slipped-through faults\n", encoding="utf-8")
            args = type("Args", (), {"manifest": str(manifest_path), "decisions": [str(decision_path)],
                                     "guide": str(guide), "json_out": str(tmp / "score.json")})()
            rc = review_faults.score(args)
            self.assertEqual(rc, 0)
            score = common.read_json(tmp / "score.json")
            self.assertEqual(score["planted_slipped"], 1)
            self.assertEqual(score["planted_returned"], 199)
            self.assertTrue(score["meets_95_percent"])
            text = guide.read_text(encoding="utf-8")
            self.assertIn("- `case-001` (lost_case", text)
            review_faults.update_guide(guide, common.read_json(manifest_path), score)
            self.assertEqual(guide.read_text(encoding="utf-8").count("- `case-001`"), 1)
            for case_id in [f"case-{number:03d}" for number in range(2, 12)]:
                for row in decisions:
                    if row["id"] == case_id:
                        row["decision"] = "accept"
                        row["reason"] = "looks fine"
            common.write_json(decision_path, {"reviewer": "reviewer-01", "decisions": decisions})
            args.json_out = str(tmp / "score-low.json")
            rc = review_faults.score(args)
            self.assertEqual(rc, 2)
            self.assertFalse(common.read_json(tmp / "score-low.json")["meets_95_percent"])

    def test_reviewer_validation_rejects_self_review_and_missing_reason(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            bad_self = tmp / "self.json"
            common.write_json(bad_self, {"reviewer": "alder",
                                         "decisions": [{"id": "case-001", "decision": "return",
                                                        "reason": "x"}]})
            with self.assertRaises(ValueError):
                review_faults.load_decisions([bad_self])
            bad_reason = tmp / "reason.json"
            common.write_json(bad_reason, {"reviewer": "reviewer-02",
                                           "decisions": [{"id": "case-001", "decision": "return",
                                                          "reason": " "}]})
            with self.assertRaises(ValueError):
                review_faults.load_decisions([bad_reason])

    def test_isolation_verifier_passes_private_and_fails_remote(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            bare = tmp / "private" / "branches.git"
            bare.parent.mkdir()
            subprocess.run(["git", "init", "--bare", "-q", str(bare)], check=True)
            review_faults.write_pre_receive_hook(bare)
            tree = subprocess.run(["git", "-C", str(bare), "hash-object", "-w", "--stdin"],
                                  input=b"", capture_output=True, check=True).stdout.decode().strip()
            subprocess.run(["git", "-C", str(bare), "read-tree", "--empty"], check=True)
            tree = subprocess.run(["git", "-C", str(bare), "mktree"], input=b"", capture_output=True,
                                  check=True).stdout.decode().strip()
            env = {**os.environ, "GIT_AUTHOR_NAME": "x", "GIT_AUTHOR_EMAIL": "x@example.invalid",
                   "GIT_COMMITTER_NAME": "x", "GIT_COMMITTER_EMAIL": "x@example.invalid"}
            base = subprocess.run(["git", "-C", str(bare), "commit-tree", tree, "-m", "base"],
                                  capture_output=True, check=True, env=env).stdout.decode().strip()
            commit = subprocess.run(["git", "-C", str(bare), "commit-tree", tree, "-p", base, "-m", "case"],
                                    capture_output=True, check=True, env=env).stdout.decode().strip()
            subprocess.run(["git", "-C", str(bare), "update-ref", "refs/heads/base", base], check=True)
            subprocess.run(["git", "-C", str(bare), "update-ref",
                            "refs/heads/hunt-throwaway/case-001", commit], check=True)
            packets = tmp / "packets"
            packets.mkdir()
            manifest = self._manifest(tmp)
            for case in manifest["cases"]:
                packet = packets / f"{case['id']}.patch"
                packet.write_text(f"candidate {case['id']}\n", encoding="utf-8")
                case["packet_sha256"] = common.sha256_file(packet)
            manifest["base"] = base
            manifest["cases"] = manifest["cases"][:1]
            manifest["cases"][0]["commit"] = commit
            common.write_json(bare.parent / "manifest.json", manifest)
            args = type("Args", (), {"private_dir": str(bare.parent), "packets_dir": str(packets),
                                     "main_repo": None, "shared_remote": None})()
            self.assertEqual(review_faults.verify_isolation(args), 0)
            subprocess.run(["git", "-C", str(bare), "remote", "add", "origin", "https://example.invalid/x"],
                           check=True)
            self.assertEqual(review_faults.verify_isolation(args), 2)
            self.assertTrue((bare / "hooks" / "pre-receive").exists())


if __name__ == "__main__":
    unittest.main()
