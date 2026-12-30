"""Independent review tests for H15 hunt tooling edge cases."""

from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import common  # noqa: E402
import known  # noqa: E402
import parser_format_fuzz  # noqa: E402
import review_faults  # noqa: E402


def run_git(*args: str, cwd: Path | None = None, env: dict[str, str] | None = None):
    argv = ["git", *(["-C", str(cwd)] if cwd is not None else []), *args]
    return subprocess.run(argv, capture_output=True, text=True, env=env, check=False)


def git_identity_env() -> dict[str, str]:
    return {
        **os.environ,
        "GIT_AUTHOR_NAME": "review",
        "GIT_AUTHOR_EMAIL": "review@example.invalid",
        "GIT_COMMITTER_NAME": "review",
        "GIT_COMMITTER_EMAIL": "review@example.invalid",
    }


class FormatterFaultTests(unittest.TestCase):
    def _fake_run(self, mode: str):
        fmt_calls = 0

        def fake_run(argv, *, cwd=None, timeout=60.0, env=None, input_text=None):
            path = Path(argv[-1])
            if argv[1] == "check":
                broken = path.read_text(encoding="utf-8").startswith("break\n")
                exit_code = 1 if mode == "break" and broken else 0
                return common.CommandResult(argv, exit_code, "", "", 0.01, False)
            if argv[1] == "fmt":
                nonlocal fmt_calls
                if "--check" in argv:
                    return common.CommandResult(argv, 0, "", "", 0.01, False)
                fmt_calls += 1
                text = path.read_text(encoding="utf-8")
                if mode == "nonidempotent":
                    path.write_text(text + f"// {fmt_calls}\n", encoding="utf-8")
                elif mode == "break" and fmt_calls == 1:
                    path.write_text("break\n" + text, encoding="utf-8")
                return common.CommandResult(argv, 0, "", "", 0.01, False)
            raise AssertionError(f"unexpected argv {argv}")

        return fake_run

    def test_evaluate_case_detects_non_idempotent_formatter(self):
        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.object(parser_format_fuzz, "run", self._fake_run("nonidempotent")):
            result = parser_format_fuzz.evaluate_case("fake-slime", "ok\n", 5.0, Path(tmp))
        self.assertFalse(result["ok"])
        self.assertEqual(result["kind"], "format-not-idempotent")

    def test_evaluate_case_detects_formatter_breaking_check(self):
        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.object(parser_format_fuzz, "run", self._fake_run("break")):
            result = parser_format_fuzz.evaluate_case("fake-slime", "ok\n", 5.0, Path(tmp))
        self.assertFalse(result["ok"])
        self.assertEqual(result["kind"], "format-breaks-check")


class IsolationTests(unittest.TestCase):
    def test_pre_receive_hook_blocks_push(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            bare = tmp / "private.git"
            work = tmp / "work"
            self.assertEqual(run_git("init", "--bare", "-q", str(bare)).returncode, 0)
            review_faults.write_pre_receive_hook(bare)
            self.assertEqual(run_git("init", "-q", "-b", "main", str(work)).returncode, 0)
            (work / "case.txt").write_text("case\n", encoding="utf-8")
            env = git_identity_env()
            self.assertEqual(run_git("add", "case.txt", cwd=work, env=env).returncode, 0)
            self.assertEqual(run_git("commit", "-q", "-m", "case", cwd=work, env=env).returncode, 0)
            head = run_git("rev-parse", "HEAD", cwd=work).stdout.strip()
            push = run_git("push", str(bare), f"{head}:refs/heads/hunt-throwaway/case-001",
                           cwd=work, env=env)
            self.assertNotEqual(push.returncode, 0)
            self.assertIn("cannot be pushed", push.stderr)
            refs = run_git("for-each-ref", "--format=%(refname)", cwd=bare).stdout
            self.assertNotIn("hunt-throwaway/case-001", refs)

    def test_isolation_verifier_rejects_missing_hook_and_leaked_commit(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            private = tmp / "private"
            bare = private / "branches.git"
            packets = tmp / "packets"
            private.mkdir()
            packets.mkdir()
            self.assertEqual(run_git("init", "--bare", "-q", str(bare)).returncode, 0)
            review_faults.write_pre_receive_hook(bare)
            env = git_identity_env()
            tree = subprocess.run(["git", "-C", str(bare), "mktree"], input=b"",
                                  capture_output=True, check=True, env=env).stdout.decode().strip()
            base = subprocess.run(["git", "-C", str(bare), "commit-tree", tree, "-m", "base"],
                                  capture_output=True, check=True, env=env).stdout.decode().strip()
            case = subprocess.run(["git", "-C", str(bare), "commit-tree", tree, "-p", base, "-m", "case"],
                                  capture_output=True, check=True, env=env).stdout.decode().strip()
            self.assertEqual(run_git("update-ref", "refs/heads/base", base, cwd=bare).returncode, 0)
            self.assertEqual(run_git("update-ref", "refs/heads/hunt-throwaway/case-001", case,
                                     cwd=bare).returncode, 0)
            packet = packets / "case-001.patch"
            packet.write_text("candidate case-001\n", encoding="utf-8")
            manifest = {
                "schema": 1,
                "seed": 1,
                "base": base,
                "counts": {"planted": 200, "controls": 20,
                           "kinds": {kind: review_faults.PER_KIND for kind in review_faults.KINDS}},
                "cases": [{
                    "id": "case-001",
                    "branch": "hunt-throwaway/case-001",
                    "commit": case,
                    "kind": "lost_case",
                    "control": False,
                    "file": "crates/example/tests/example.rs",
                    "description": "planted fault",
                    "packet_sha256": common.sha256_file(packet),
                }],
                "batches": [],
                "lessons": review_faults.LESSONS,
            }
            common.write_json(private / "manifest.json", manifest)
            args = type("Args", (), {"private_dir": str(private), "packets_dir": str(packets),
                                     "main_repo": None, "shared_remote": None})()
            self.assertEqual(review_faults.verify_isolation(args), 0)

            hook = bare / "hooks" / "pre-receive"
            hook_content = hook.read_text(encoding="utf-8")
            hook.unlink()
            self.assertEqual(review_faults.verify_isolation(args), 2)
            review_faults.write_pre_receive_hook(bare)
            self.assertEqual(hook.read_text(encoding="utf-8"), hook_content)

            leaked = tmp / "leaked.git"
            self.assertEqual(run_git("init", "--bare", "-q", str(leaked)).returncode, 0)
            self.assertEqual(run_git("fetch", "-q", str(bare),
                                     "refs/heads/hunt-throwaway/case-001:refs/heads/main", cwd=leaked).returncode, 0)
            args.shared_remote = str(leaked)
            self.assertEqual(review_faults.verify_isolation(args), 2)
            args.shared_remote = None
            args.main_repo = str(leaked)
            self.assertEqual(review_faults.verify_isolation(args), 2)


class KnownMatchingTests(unittest.TestCase):
    def test_ignored_reason_and_stdout_header_are_handled(self):
        register = known.load_register()
        failure = register["failures"][0]["test"]
        skip = register["expected_skips"][0]["test"]
        log = (f"test {failure} ... FAILED\n"
               f"---- {failure} stdout ----\n"
               f"test {skip} ... ignored, temporary reason\n")
        result = known.match_log(log, register)
        self.assertTrue(result["ok"])
        self.assertEqual([row["test"] for row in result["failed"]], [failure])
        self.assertEqual([row["test"] for row in result["ignored"]], [skip])


class ScoreValidationTests(unittest.TestCase):
    def _manifest(self) -> dict:
        cases = []
        index = 1
        for kind in review_faults.KINDS:
            for number in range(review_faults.PER_KIND):
                cases.append({"id": f"case-{index:03d}", "kind": kind, "control": False,
                              "file": f"src/{kind}_{number}.rs", "description": f"{kind} {number}"})
                index += 1
        for number in range(review_faults.CONTROLS):
            cases.append({"id": f"case-{index:03d}", "kind": "control", "control": True,
                          "file": f"src/control_{number}.rs", "description": "comment only"})
            index += 1
        return {"schema": 1, "seed": 1, "base": "4" * 40,
                "counts": {"planted": 200, "controls": 20,
                           "kinds": {kind: review_faults.PER_KIND for kind in review_faults.KINDS}},
                "cases": cases, "batches": [], "lessons": review_faults.LESSONS}

    def test_score_rejects_duplicate_unknown_and_undecided(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            manifest = tmp / "manifest.json"
            common.write_json(manifest, self._manifest())
            decisions = [{"id": f"case-{index:03d}", "decision": "return", "reason": "fault"}
                         for index in range(1, 221)]
            path = tmp / "decisions.json"
            common.write_json(path, {"reviewer": "reviewer-01", "decisions": decisions})
            args = type("Args", (), {"manifest": str(manifest), "decisions": [str(path)],
                                     "guide": None, "json_out": str(tmp / "score.json")})()
            self.assertEqual(review_faults.score(args), 0)

            duplicate = decisions + [{"id": "case-001", "decision": "accept", "reason": "dup"}]
            common.write_json(path, {"reviewer": "reviewer-01", "decisions": duplicate})
            with self.assertRaises(ValueError):
                review_faults.score(args)

            unknown = decisions[:-1] + [{"id": "case-999", "decision": "accept", "reason": "x"}]
            common.write_json(path, {"reviewer": "reviewer-01", "decisions": unknown})
            with self.assertRaises(ValueError):
                review_faults.score(args)

            missing = decisions[:-1]
            common.write_json(path, {"reviewer": "reviewer-01", "decisions": missing})
            with self.assertRaises(ValueError):
                review_faults.score(args)


if __name__ == "__main__":
    unittest.main()
