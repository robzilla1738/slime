"""Independent adversarial cases for H01 review (linden)."""

from __future__ import annotations

import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import support  # noqa: E402

from merge_queue import MergeQueue  # noqa: E402
from shared_files import SharedFileError, SharedFileWriter  # noqa: E402


def _bare_with_alternates(repo: Path, bare: Path):
    support.run(["git", "init", "-q", "--bare", "-b", "main", str(bare)])
    alternates = bare / "objects" / "info" / "alternates"
    alternates.parent.mkdir(parents=True, exist_ok=True)
    alternates.write_text(str(repo / ".git" / "objects") + "\n", encoding="utf-8")


class ReviewAdversarialTests(unittest.TestCase):
    def test_crash_mid_land_in_multi_entry_batch_recovers_once(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(tmp)
            seed = support.seed_sha(repo)
            a = support.make_branch_commit(
                repo, "branch-a", seed, {"a.txt": "ok a\n"}, "add a"
            )
            b = support.make_branch_commit(
                repo, "branch-b", seed, {"b.txt": "ok b\n"}, "add b"
            )
            q = MergeQueue(repo, base="main", gate="python3 gate.py", batch_size=4)
            e1 = q.enqueue("OA", "alice", "branch-a", a)
            e2 = q.enqueue("OB", "bob", "branch-b", b)
            script = (
                "import os, sys\n"
                f"sys.path.insert(0, {str(support.SWARM_DIR)!r})\n"
                "from merge_queue import MergeQueue\n"
                "class CrashQueue(MergeQueue):\n"
                "    def _save_state(self, state):\n"
                "        e = state['entries'].get(os.environ['CRASH_ENTRY'])\n"
                "        if e and e.get('status') == 'landed' and os.environ['CRASH_ENTRY'] in state.get('landings', {}):\n"
                "            os._exit(99)\n"
                "        super()._save_state(state)\n"
                f"q = CrashQueue({str(repo)!r}, base='main', gate='python3 gate.py', batch_size=4)\n"
                "q.process()\n"
            )
            env = dict(os.environ, CRASH_ENTRY=e2)
            crashed = subprocess.run(
                [sys.executable, "-c", script], env=env, capture_output=True, text=True
            )
            self.assertEqual(crashed.returncode, 99, crashed.stderr)
            # Both landing commits reached main; state failed to record the second.
            head = support.seed_sha(repo)
            commits = support.first_parent_range(repo, seed, head)
            self.assertEqual(len(commits), 2)
            self.assertEqual(
                support.git(repo, "show", f"{head}:a.txt").stdout, "ok a\n"
            )
            self.assertEqual(
                support.git(repo, "show", f"{head}:b.txt").stdout, "ok b\n"
            )
            recovered = MergeQueue(repo, base="main", gate="python3 gate.py", batch_size=4)
            status_before = recovered.status()
            self.assertEqual(
                {e["id"]: e["status"] for e in status_before["entries"]}[e2],
                "landing",
            )
            summary = recovered.process()
            self.assertEqual(len(summary["recovered"]), 1, summary)
            self.assertEqual(summary["recovered"][0]["entry_id"], e2)
            self.assertEqual(summary["landed"], [])
            self.assertEqual(support.seed_sha(repo), head)
            status = recovered.status()
            self.assertEqual(status["queue"], [])
            self.assertTrue(
                all(e["status"] == "landed" for e in status["entries"])
            )
            self.assertEqual({e["id"] for e in status["entries"]}, {e1, e2})
            self.assertEqual(support.check_base_green(repo, "main", seed), [])

    def test_remote_non_fast_forward_race_retries_without_force(self):
        gate = (
            "import os, pathlib, subprocess, sys\n"
            "marker = os.environ.get('MOVE_MARKER')\n"
            "if marker and not pathlib.Path(marker).exists():\n"
            "    subprocess.run(['git', '--git-dir', os.environ['REMOTE_GIT_DIR'],\n"
            "                    'update-ref', 'refs/heads/main',\n"
            "                    os.environ['MOVE_TO'], os.environ['MOVE_FROM']], check=True)\n"
            "    pathlib.Path(marker).write_text('moved')\n"
            "bad = [str(p) for p in pathlib.Path('.').rglob('*.txt') if 'BAD' in p.read_text(errors='ignore')]\n"
            "if bad:\n"
            "    print('bad', bad); sys.exit(1)\n"
            "print('gate ok')\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(tmp, files={"gate.py": gate})
            seed = support.seed_sha(repo)
            bare = Path(tmp) / "bare.git"
            _bare_with_alternates(repo, bare)
            support.run(
                ["git", "--git-dir", str(bare), "update-ref", "refs/heads/main", seed]
            )
            external = support.make_commit(
                repo, seed, {"external.txt": "external\n"}, "external advance"
            )
            candidate = support.make_branch_commit(
                repo, "candidate", seed, {"candidate.txt": "candidate\n"}, "candidate"
            )
            marker = Path(tmp) / "move.marker"
            env = dict(
                os.environ,
                MOVE_MARKER=str(marker),
                REMOTE_GIT_DIR=str(bare),
                MOVE_TO=external,
                MOVE_FROM=seed,
            )
            q = MergeQueue(
                repo,
                base="main",
                gate="python3 gate.py",
                batch_size=2,
                remote=str(bare),
                gate_env=env,
                max_requeues=3,
                timeout=30,
            )
            q.enqueue("OC", "carol", "candidate", candidate)
            summary = q.process()
            self.assertEqual(summary["failures"], [])
            self.assertGreaterEqual(summary["retried"], 1)
            self.assertEqual([i["order"] for i in summary["landed"]], ["OC"])
            final = support.run(
                ["git", "--git-dir", str(bare), "rev-parse", "refs/heads/main"]
            ).stdout.strip()
            self.assertEqual(final, support.seed_sha(repo))
            # external commit was not discarded by a force update
            anc = support.git(
                repo, "merge-base", "--is-ancestor", external, final, check=False
            )
            self.assertEqual(anc.returncode, 0)
            self.assertEqual(
                support.git(repo, "show", f"{final}:external.txt").stdout,
                "external\n",
            )
            self.assertEqual(
                support.git(repo, "show", f"{final}:candidate.txt").stdout,
                "candidate\n",
            )
            first_parents = support.first_parent_range(repo, seed, final)
            self.assertEqual(len(first_parents), 2)
            self.assertEqual(first_parents[0], external)
            self.assertEqual(support.check_base_green(repo, "main", seed), [])

    def test_gate_timeout_kills_process_group_grandchild(self):
        slow_gate = (
            "import os, pathlib, subprocess, sys, time\n"
            "child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(30)'])\n"
            "pathlib.Path(os.environ['CHILD_PID']).write_text(str(child.pid))\n"
            "print('starting slow gate', flush=True)\n"
            "time.sleep(30)\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(tmp, files={"slow_gate.py": slow_gate})
            seed = support.seed_sha(repo)
            branch = support.make_branch_commit(
                repo, "candidate", seed, {"c.txt": "ok\n"}, "candidate"
            )
            pid_file = Path(tmp) / "child.pid"
            env = dict(os.environ, CHILD_PID=str(pid_file))
            q = MergeQueue(
                repo,
                base="main",
                gate="python3 slow_gate.py",
                timeout=1,
                gate_env=env,
            )
            q.enqueue("OC", "carol", "candidate", branch)
            started = time.time()
            summary = q.process()
            self.assertLess(time.time() - started, 10)
            self.assertEqual(summary["landed"], [])
            self.assertEqual(len(summary["failures"]), 1)
            self.assertIn("timed out", summary["failures"][0]["log_tail"])
            self.assertEqual(support.seed_sha(repo), seed)
            pid = int(pid_file.read_text())
            deadline = time.time() + 5
            alive = True
            while time.time() < deadline:
                try:
                    os.kill(pid, 0)
                    alive = True
                    time.sleep(0.05)
                except ProcessLookupError:
                    alive = False
                    break
            if alive:
                try:
                    os.kill(pid, 9)
                except ProcessLookupError:
                    alive = False
            self.assertFalse(alive, "grandchild survived gate timeout process-group kill")

    def test_shared_writer_rolls_back_after_real_modification(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            original = "#![allow(dead_code)]\n\npub mod a;\npub mod z;\n"
            (root / "lib.rs").write_text(original, encoding="utf-8")
            for name in ("a", "m", "z"):
                (root / f"{name}.rs").write_text("", encoding="utf-8")
            writer = SharedFileWriter()
            with self.assertRaises(SharedFileError):
                writer.apply(
                    root,
                    [
                        {"op": "add_mod", "file": "lib.rs", "name": "m"},
                        {"op": "add_mod", "file": "lib.rs", "name": "missing"},
                    ],
                )
            self.assertEqual(
                (root / "lib.rs").read_text(encoding="utf-8"), original
            )
            with self.assertRaises(SharedFileError):
                writer.apply(
                    root,
                    [
                        {"op": "add_mod", "file": "lib.rs", "name": "m"},
                        {"op": "unknown"},
                    ],
                )
            self.assertEqual(
                (root / "lib.rs").read_text(encoding="utf-8"), original
            )
            changed = writer.apply(
                root,
                [
                    {"op": "add_mod", "file": "lib.rs", "name": "m"},
                    {"op": "add_mod", "file": "lib.rs", "name": "m"},
                ],
            )
            self.assertEqual(changed, ["lib.rs"])
            text = (root / "lib.rs").read_text(encoding="utf-8")
            self.assertEqual(text.count("mod m;"), 1)
            self.assertEqual(
                text,
                "#![allow(dead_code)]\n\npub mod a;\npub mod m;\npub mod z;\n",
            )
            self.assertEqual(
                writer.apply(
                    root,
                    [{"op": "add_mod", "file": "lib.rs", "name": "m"}],
                ),
                [],
            )


if __name__ == "__main__":
    unittest.main()
