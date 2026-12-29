"""Tests for the merge queue: rebase, gate, landing, bisection, crashes."""

from __future__ import annotations

import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import support  # noqa: E402

support.SWARM_DIR  # imported path side effect

from merge_queue import MergeQueue, QueueError  # noqa: E402


class QueueTests(unittest.TestCase):
    def test_rebases_stale_branches_and_lands_one_at_a_time(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(tmp)
            seed = support.seed_sha(repo)
            a = support.make_branch_commit(
                repo, "branch-a", seed, {"a.txt": "a\n"}, "add a"
            )
            main1 = support.make_branch_commit(
                repo, "main", seed, {"base.txt": "base\n"}, "advance main"
            )
            b = support.make_branch_commit(
                repo, "branch-b", seed, {"b.txt": "b\n"}, "add b"
            )
            q = MergeQueue(repo, base="main", gate="python3 gate.py", batch_size=4)
            e1 = q.enqueue("O1", "alice", "branch-a", a)
            e2 = q.enqueue("O2", "bob", "branch-b", b)
            summary = q.process()
            self.assertEqual([item["order"] for item in summary["landed"]], ["O1", "O2"])
            self.assertEqual(summary["failures"], [])
            head = support.git(repo, "rev-parse", "refs/heads/main").stdout.strip()
            self.assertEqual(support.git(repo, "show", f"{head}:a.txt").stdout, "a\n")
            self.assertEqual(support.git(repo, "show", f"{head}:b.txt").stdout, "b\n")
            self.assertEqual(support.git(repo, "show", f"{head}:base.txt").stdout, "base\n")
            first = summary["landed"][0]["commit"]
            second = summary["landed"][1]["commit"]
            self.assertEqual(
                support.git(repo, "rev-parse", f"{first}^").stdout.strip(), main1
            )
            self.assertEqual(
                support.git(repo, "rev-parse", f"{second}^").stdout.strip(), first
            )
            self.assertEqual(
                support.git(repo, "rev-parse", f"{second}^2").stdout.strip(), b
            )
            self.assertEqual(support.check_base_green(repo, "main", seed), [])
            state = q.status()
            self.assertEqual(state["queue"], [])
            self.assertEqual(
                {e["id"] for e in state["entries"]}, {e1, e2}
            )
            self.assertTrue(all(e["status"] == "landed" for e in state["entries"]))

    def test_blocks_red_change_hands_failure_to_owner_and_accepts_fix(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(tmp)
            seed = support.seed_sha(repo)
            red = support.make_branch_commit(
                repo, "red", seed, {"bad.txt": "BAD\n"}, "add bad"
            )
            q = MergeQueue(repo, base="main", gate="python3 gate.py")
            q.enqueue("O2", "bob", "red", red)
            summary = q.process()
            self.assertEqual(summary["landed"], [])
            self.assertEqual(len(summary["failures"]), 1)
            report = summary["failures"][0]
            self.assertEqual(report["order"], "O2")
            self.assertEqual(report["owner"], "bob")
            self.assertEqual(report["stage"], "gate")
            self.assertIn("bad.txt", report["log_tail"])
            self.assertEqual(support.seed_sha(repo), seed)
            handed = q.failures(owner="bob")
            self.assertEqual(len(handed), 1)
            self.assertEqual(handed[0]["entry_id"], report["entry_id"])
            self.assertTrue(q.acknowledge(report["entry_id"]))
            self.assertEqual(q.failures(owner="bob"), [])
            fixed = support.make_branch_commit(
                repo,
                "fix",
                red,
                {"note.txt": "fixed\n"},
                "fix red change",
                remove=["bad.txt"],
            )
            q.enqueue("O2", "bob", "fix", fixed)
            summary2 = q.process()
            self.assertEqual([item["order"] for item in summary2["landed"]], ["O2"])
            self.assertEqual(summary2["failures"], [])
            head = support.seed_sha(repo)
            self.assertEqual(support.git(repo, "show", f"{head}:note.txt").stdout, "fixed\n")
            self.assertFalse(
                support.git(repo, "cat-file", "-e", f"{head}:bad.txt", check=False).returncode == 0
            )
            self.assertEqual(support.check_base_green(repo, "main", seed), [])

    def test_bisects_batch_to_the_red_owner(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(tmp)
            seed = support.seed_sha(repo)
            good1 = support.make_branch_commit(
                repo, "g1", seed, {"g1.txt": "one\n"}, "good one"
            )
            bad = support.make_branch_commit(
                repo, "bad", seed, {"bad.txt": "BAD\n"}, "bad change"
            )
            good3 = support.make_branch_commit(
                repo, "g3", seed, {"g3.txt": "three\n"}, "good three"
            )
            q = MergeQueue(repo, base="main", gate="python3 gate.py", batch_size=4)
            q.enqueue("O1", "alice", "g1", good1)
            q.enqueue("O2", "bob", "bad", bad)
            q.enqueue("O3", "carol", "g3", good3)
            summary = q.process()
            self.assertEqual([item["order"] for item in summary["landed"]], ["O1", "O3"])
            self.assertEqual(len(summary["failures"]), 1)
            report = summary["failures"][0]
            self.assertEqual((report["order"], report["owner"]), ("O2", "bob"))
            self.assertEqual(report["stage"], "gate")
            self.assertGreaterEqual(summary["bisections"], 1)
            head = support.seed_sha(repo)
            self.assertEqual(
                support.git(repo, "show", f"{head}:g1.txt").stdout, "one\n"
            )
            self.assertFalse(
                support.git(repo, "cat-file", "-e", f"{head}:bad.txt", check=False).returncode
                == 0
            )
            self.assertEqual(support.check_base_green(repo, "main", seed), [])

    def test_bisects_two_bad_entries_in_one_batch(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(tmp)
            seed = support.seed_sha(repo)
            bad_a = support.make_branch_commit(
                repo, "bad-a", seed, {"a.txt": "BAD a\n"}, "bad a"
            )
            good = support.make_branch_commit(
                repo, "good", seed, {"good.txt": "good\n"}, "good"
            )
            bad_b = support.make_branch_commit(
                repo, "bad-b", seed, {"b.txt": "BAD b\n"}, "bad b"
            )
            q = MergeQueue(repo, base="main", gate="python3 gate.py", batch_size=5)
            q.enqueue("OA", "alice", "bad-a", bad_a)
            q.enqueue("OG", "gina", "good", good)
            q.enqueue("OB", "bob", "bad-b", bad_b)
            summary = q.process()
            self.assertEqual([item["order"] for item in summary["landed"]], ["OG"])
            owners = sorted(item["owner"] for item in summary["failures"])
            self.assertEqual(owners, ["alice", "bob"])
            self.assertEqual(support.check_base_green(repo, "main", seed), [])

    def test_bisects_interaction_pair_to_last_composer(self):
        gate = (
            "import pathlib, sys\n"
            "if pathlib.Path('x.txt').exists() and pathlib.Path('y.txt').exists():\n"
            "    print('interaction x and y')\n"
            "    sys.exit(1)\n"
            "print('gate ok')\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(tmp, files={"gate.py": gate})
            seed = support.seed_sha(repo)
            g1 = support.make_branch_commit(
                repo, "g1", seed, {"g1.txt": "g\n"}, "g1"
            )
            x = support.make_branch_commit(repo, "x", seed, {"x.txt": "x\n"}, "x")
            g2 = support.make_branch_commit(
                repo, "g2", seed, {"g2.txt": "g\n"}, "g2"
            )
            y = support.make_branch_commit(repo, "y", seed, {"y.txt": "y\n"}, "y")
            g3 = support.make_branch_commit(
                repo, "g3", seed, {"g3.txt": "g\n"}, "g3"
            )
            q = MergeQueue(repo, base="main", gate="python3 gate.py", batch_size=5)
            q.enqueue("OG1", "g1", "g1", g1)
            q.enqueue("OX", "xowner", "x", x)
            q.enqueue("OG2", "g2", "g2", g2)
            q.enqueue("OY", "yowner", "y", y)
            q.enqueue("OG3", "g3", "g3", g3)
            summary = q.process()
            landed_orders = [item["order"] for item in summary["landed"]]
            self.assertEqual(landed_orders, ["OG1", "OX", "OG2", "OG3"])
            self.assertEqual(len(summary["failures"]), 1)
            report = summary["failures"][0]
            self.assertEqual((report["order"], report["owner"]), ("OY", "yowner"))
            self.assertEqual(report["interacting_orders"], ["OX"])
            self.assertIn("interaction", report["log_tail"])
            head = support.seed_sha(repo)
            self.assertTrue(
                support.git(repo, "cat-file", "-e", f"{head}:x.txt", check=False).returncode
                == 0
            )
            self.assertFalse(
                support.git(repo, "cat-file", "-e", f"{head}:y.txt", check=False).returncode
                == 0
            )
            self.assertEqual(support.check_base_green(repo, "main", seed), [])

    def test_rebase_conflict_returns_to_owner_then_fix_lands(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(tmp, files={"shared.txt": "base\n"})
            seed = support.seed_sha(repo)
            first = support.make_branch_commit(
                repo, "first", seed, {"shared.txt": "main\n"}, "main edit"
            )
            conflict = support.make_branch_commit(
                repo, "conflict", seed, {"shared.txt": "branch\n"}, "branch edit"
            )
            q = MergeQueue(repo, base="main", gate="python3 gate.py", batch_size=3)
            q.enqueue("OF", "alice", "first", first)
            q.enqueue("OC", "bob", "conflict", conflict)
            summary = q.process()
            self.assertEqual([item["order"] for item in summary["landed"]], ["OF"])
            self.assertEqual(len(summary["failures"]), 1)
            report = summary["failures"][0]
            self.assertEqual((report["order"], report["owner"], report["stage"]), ("OC", "bob", "rebase-conflict"))
            main_head = support.seed_sha(repo)
            self.assertEqual(
                support.git(repo, "show", f"{main_head}:shared.txt").stdout, "main\n"
            )
            fixed = support.make_branch_commit(
                repo, "conflict-fixed", main_head, {"shared.txt": "fixed\n"}, "resolve conflict"
            )
            q.enqueue("OC", "bob", "conflict-fixed", fixed)
            summary2 = q.process()
            self.assertEqual([item["order"] for item in summary2["landed"]], ["OC"])
            final_head = support.seed_sha(repo)
            self.assertEqual(
                support.git(repo, "show", f"{final_head}:shared.txt").stdout, "fixed\n"
            )
            self.assertEqual(support.check_base_green(repo, "main", seed), [])

    def test_base_moving_during_gate_requeues_and_rebases(self):
        gate = (
            "import os, pathlib, subprocess, sys\n"
            "bad = [str(p) for p in pathlib.Path('.').rglob('*.txt') if 'BAD' in p.read_text()]\n"
            "if bad:\n"
            "    print('bad', bad); sys.exit(1)\n"
            "marker = os.environ.get('MOVE_MARKER')\n"
            "if marker and not pathlib.Path(marker).exists():\n"
            "    pathlib.Path(marker).write_text('moved')\n"
            "    subprocess.run(['git', '-C', os.environ['MOVE_REPO'], 'update-ref',\n"
            "                    'refs/heads/main', os.environ['MOVE_TO'], os.environ['MOVE_FROM']], check=True)\n"
            "print('gate ok')\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(tmp, files={"gate.py": gate})
            seed = support.seed_sha(repo)
            external = support.make_commit(
                repo, seed, {"external.txt": "ok\n"}, "external advance"
            )
            branch = support.make_branch_commit(
                repo, "candidate", seed, {"candidate.txt": "ok\n"}, "candidate"
            )
            marker = Path(tmp).parent / f"move-marker-{os.getpid()}-{time.time_ns()}"
            env = dict(
                os.environ,
                MOVE_MARKER=str(marker),
                MOVE_REPO=str(repo),
                MOVE_TO=external,
                MOVE_FROM=seed,
            )
            q = MergeQueue(
                repo,
                base="main",
                gate="python3 gate.py",
                batch_size=2,
                gate_env=env,
                max_requeues=3,
            )
            q.enqueue("OC", "carol", "candidate", branch)
            summary = q.process()
            self.assertGreaterEqual(summary["retried"], 1)
            self.assertEqual(summary["failures"], [])
            self.assertEqual([item["order"] for item in summary["landed"]], ["OC"])
            head = support.seed_sha(repo)
            self.assertEqual(
                support.git(repo, "show", f"{head}:external.txt").stdout, "ok\n"
            )
            self.assertEqual(
                support.git(repo, "show", f"{head}:candidate.txt").stdout, "ok\n"
            )
            self.assertEqual(
                support.git(repo, "rev-parse", f"{head}^").stdout.strip(), external
            )
            self.assertEqual(support.check_base_green(repo, "main", seed), [])

    def test_recovers_crash_after_landing_or_before_update(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(tmp)
            seed = support.seed_sha(repo)
            branch = support.make_branch_commit(
                repo, "candidate", seed, {"c.txt": "ok\n"}, "candidate"
            )
            q = MergeQueue(repo, base="main", gate="python3 gate.py")
            entry_id = q.enqueue("OC", "carol", "candidate", branch)
            # Simulate a crash after the base ref update, before state save:
            # the base contains a marked landing commit while state says landing.
            tree = support.git(
                repo, "merge-tree", "--write-tree", "--no-messages", seed, branch
            ).stdout.splitlines()[0].strip()
            landed = support.git(
                repo,
                "commit-tree",
                tree,
                "-p",
                seed,
                "-p",
                branch,
                "-m",
                f"candidate\n\nSwarm-Queue-Entry: {entry_id}\n",
            ).stdout.strip()
            support.git(repo, "update-ref", "refs/heads/main", landed, seed)
            state = json.loads(Path(q.state_path).read_text())
            state["entries"][entry_id]["status"] = "landing"
            Path(q.state_path).write_text(json.dumps(state))
            summary = q.process()
            self.assertEqual(len(summary["recovered"]), 1)
            self.assertEqual(summary["recovered"][0]["commit"], landed)
            self.assertEqual(summary["landed"], [])
            self.assertEqual(support.seed_sha(repo), landed)
            status = q.status()
            self.assertEqual(status["queue"], [])
            self.assertEqual(status["entries"][0]["status"], "landed")
            # Now simulate a crash before the ref update: recovery re-queues it.
            repo2 = Path(tmp) / "repo2"
            support.init_repo(repo2)
            seed2 = support.seed_sha(repo2)
            b2 = support.make_branch_commit(
                repo2, "candidate2", seed2, {"d.txt": "ok\n"}, "candidate2"
            )
            q2 = MergeQueue(repo2, base="main", gate="python3 gate.py")
            e2 = q2.enqueue("OD", "dave", "candidate2", b2)
            state2 = json.loads(Path(q2.state_path).read_text())
            state2["entries"][e2]["status"] = "landing"
            Path(q2.state_path).write_text(json.dumps(state2))
            summary2 = q2.process()
            self.assertEqual(summary2["recovered"], [])
            self.assertEqual([item["order"] for item in summary2["landed"]], ["OD"])
            self.assertNotEqual(support.seed_sha(repo2), seed2)

    def test_kill_during_gate_leaves_queue_recoverable(self):
        slow_gate = (
            "import os, pathlib, time\n"
            "pathlib.Path(os.environ['SLOW_MARKER']).write_text('started')\n"
            "time.sleep(2)\n"
            "print('slow gate done')\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(tmp, files={"slow_gate.py": slow_gate})
            seed = support.seed_sha(repo)
            branch = support.make_branch_commit(
                repo, "candidate", seed, {"c.txt": "ok\n"}, "candidate"
            )
            q = MergeQueue(repo, base="main", gate="python3 gate.py")
            q.enqueue("OC", "carol", "candidate", branch)
            marker = Path(tmp) / "slow.marker"
            env = dict(os.environ, SLOW_MARKER=str(marker))
            queue_script = support.SWARM_DIR / "merge_queue.py"
            proc = subprocess.Popen(
                [
                    sys.executable,
                    str(queue_script),
                    "--repo",
                    str(repo),
                    "--base",
                    "main",
                    "--gate",
                    "python3 slow_gate.py",
                    "process",
                ],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                text=True,
                env=env,
            )
            deadline = time.time() + 10
            while not marker.exists() and time.time() < deadline:
                time.sleep(0.05)
            self.assertTrue(marker.exists(), "slow gate did not start")
            proc.kill()
            proc.wait(timeout=10)
            self.assertEqual(support.seed_sha(repo), seed)
            work_root = Path(repo) / ".git" / "swarm-queue" / "worktrees"
            self.assertTrue(any(work_root.iterdir()))
            # Restart with the real gate; orphan worktree is cleaned and the
            # change lands exactly once.
            restarted = support.run(
                [
                    sys.executable,
                    str(queue_script),
                    "--repo",
                    str(repo),
                    "--base",
                    "main",
                    "--gate",
                    "python3 gate.py",
                    "process",
                ],
                check=False,
            )
            self.assertEqual(restarted.returncode, 0, restarted.stderr)
            self.assertEqual(not any(work_root.iterdir()), True)
            head = support.seed_sha(repo)
            self.assertNotEqual(head, seed)
            self.assertEqual(
                support.git(repo, "show", f"{head}:c.txt").stdout, "ok\n"
            )
            self.assertEqual(support.check_base_green(repo, "main", seed), [])
            # Wait for the detached slow gate child to finish cleanly.
            time.sleep(2.1)

    def test_gate_timeout_fails_and_returns_to_owner(self):
        slow_gate = (
            "import time\n"
            "print('starting slow gate', flush=True)\n"
            "time.sleep(5)\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(tmp, files={"slow_gate.py": slow_gate})
            seed = support.seed_sha(repo)
            branch = support.make_branch_commit(
                repo, "candidate", seed, {"c.txt": "ok\n"}, "candidate"
            )
            q = MergeQueue(
                repo,
                base="main",
                gate="python3 slow_gate.py",
                timeout=1,
            )
            q.enqueue("OC", "carol", "candidate", branch)
            started = time.time()
            summary = q.process()
            self.assertLess(time.time() - started, 8)
            self.assertEqual(summary["landed"], [])
            self.assertEqual(len(summary["failures"]), 1)
            report = summary["failures"][0]
            self.assertEqual((report["order"], report["owner"]), ("OC", "carol"))
            self.assertIn("timed out", report["log_tail"])
            self.assertEqual(support.seed_sha(repo), seed)

    def test_concurrent_processors_serialize_and_land_once(self):
        slow_gate = "import time\ntime.sleep(0.4)\nprint('ok')\n"
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(tmp, files={"slow_gate.py": slow_gate})
            seed = support.seed_sha(repo)
            c1 = support.make_branch_commit(
                repo, "c1", seed, {"one.txt": "1\n"}, "one"
            )
            c2 = support.make_branch_commit(
                repo, "c2", seed, {"two.txt": "2\n"}, "two"
            )
            q = MergeQueue(repo, base="main", gate="python3 gate.py")
            q.enqueue("O1", "alice", "c1", c1)
            q.enqueue("O2", "bob", "c2", c2)
            queue_script = support.SWARM_DIR / "merge_queue.py"
            cmd = [
                sys.executable,
                str(queue_script),
                "--repo",
                str(repo),
                "--base",
                "main",
                "--gate",
                "python3 slow_gate.py",
                "process",
            ]
            p1 = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            p2 = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
            out1, err1 = p1.communicate(timeout=30)
            out2, err2 = p2.communicate(timeout=30)
            self.assertEqual(p1.returncode, 0, err1)
            self.assertEqual(p2.returncode, 0, err2)
            first_parents = support.first_parent_range(repo, seed, support.seed_sha(repo))
            self.assertEqual(len(first_parents), 2)
            self.assertEqual(support.check_base_green(repo, "main", seed), [])
            self.assertIn("landed=2", out1 + out2)
            self.assertIn("landed=0", out1 + out2)

    def test_shared_requests_are_applied_under_queue_lock(self):
        gate = (
            "import pathlib, re, sys\n"
            "lib = pathlib.Path('sim/lib.rs')\n"
            "mods = []\n"
            "for line in lib.read_text().splitlines():\n"
            "    m = re.match(r'^(?:pub\\s+)?mod\\s+([A-Za-z_][A-Za-z0-9_]*);$', line)\n"
            "    if m: mods.append(m.group(1))\n"
            "if mods != sorted(mods) or len(mods) != len(set(mods)):\n"
            "    print('bad module list', mods); sys.exit(1)\n"
            "print('gate ok')\n"
        )
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(
                tmp,
                files={
                    "gate.py": gate,
                    "sim/lib.rs": "pub mod base;\n",
                    "sim/base.rs": "",
                },
            )
            seed = support.seed_sha(repo)
            c1 = support.make_branch_commit(
                repo,
                "c1",
                seed,
                {"sim/one.txt": "1\n", "sim/m_one.rs": "// m_one\n"},
                "add one",
            )
            c2 = support.make_branch_commit(
                repo,
                "c2",
                seed,
                {"sim/two.txt": "2\n", "sim/m_two.rs": "// m_two\n"},
                "add two",
            )
            q = MergeQueue(repo, base="main", gate="python3 gate.py", batch_size=3)
            q.enqueue(
                "O1",
                "alice",
                "c1",
                c1,
                requests=[{"op": "add_mod", "file": "sim/lib.rs", "name": "m_one", "visibility": "pub"}],
            )
            q.enqueue(
                "O2",
                "bob",
                "c2",
                c2,
                requests=[
                    {"op": "add_mod", "file": "sim/lib.rs", "name": "m_two", "visibility": "pub"},
                    {"op": "add_mod", "file": "sim/lib.rs", "name": "m_one", "visibility": "pub"},
                ],
            )
            summary = q.process()
            self.assertEqual([item["order"] for item in summary["landed"]], ["O1", "O2"])
            self.assertEqual(summary["failures"], [])
            head = support.seed_sha(repo)
            lib = support.git(repo, "show", f"{head}:sim/lib.rs").stdout
            self.assertEqual(lib, "pub mod base;\npub mod m_one;\npub mod m_two;\n")
            self.assertEqual(support.check_base_green(repo, "main", seed), [])
            # A bad shared request is rejected before landing and handed back.
            bad = support.make_branch_commit(
                repo, "bad-req", head, {"sim/three.txt": "3\n"}, "bad request"
            )
            q.enqueue(
                "OBAD",
                "carol",
                "bad-req",
                bad,
                requests=[
                    {"op": "add_mod", "file": "sim/lib.rs", "name": "missing", "visibility": "pub"}
                ],
            )
            summary2 = q.process()
            self.assertEqual(summary2["landed"], [])
            self.assertEqual(len(summary2["failures"]), 1)
            self.assertEqual(
                (summary2["failures"][0]["order"], summary2["failures"][0]["stage"]),
                ("OBAD", "shared-writer"),
            )
            self.assertEqual(support.seed_sha(repo), head)

    def test_cli_reports_status_failures_and_acknowledges(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = support.init_repo(tmp)
            seed = support.seed_sha(repo)
            red = support.make_branch_commit(
                repo, "red", seed, {"bad.txt": "BAD\n"}, "red"
            )
            q = MergeQueue(repo, base="main", gate="python3 gate.py")
            q.enqueue("O2", "bob", "red", red)
            script = str(support.SWARM_DIR / "merge_queue.py")
            proc = support.run(
                [
                    sys.executable,
                    script,
                    "--repo",
                    str(repo),
                    "--base",
                    "main",
                    "--gate",
                    "python3 gate.py",
                    "process",
                    "--json",
                ],
                check=False,
            )
            self.assertEqual(proc.returncode, 1)
            payload = json.loads(proc.stdout)
            self.assertEqual(len(payload["failures"]), 1)
            entry_id = payload["failures"][0]["entry_id"]
            status = support.run(
                [
                    sys.executable,
                    script,
                    "--repo",
                    str(repo),
                    "--base",
                    "main",
                    "status",
                    "--json",
                ]
            )
            data = json.loads(status.stdout)
            self.assertEqual(len(data["failures"]), 1)
            listed = support.run(
                [
                    sys.executable,
                    script,
                    "--repo",
                    str(repo),
                    "--base",
                    "main",
                    "failures",
                    "--owner",
                    "bob",
                    "--json",
                ]
            )
            self.assertEqual(json.loads(listed.stdout)[0]["entry_id"], entry_id)
            ack = support.run(
                [
                    sys.executable,
                    script,
                    "--repo",
                    str(repo),
                    "--base",
                    "main",
                    "acknowledge",
                    entry_id,
                ]
            )
            self.assertTrue(json.loads(ack.stdout)["acknowledged"] == entry_id)
            listed2 = support.run(
                [
                    sys.executable,
                    script,
                    "--repo",
                    str(repo),
                    "--base",
                    "main",
                    "failures",
                    "--owner",
                    "bob",
                    "--json",
                ]
            )
            self.assertEqual(json.loads(listed2.stdout), [])


if __name__ == "__main__":
    unittest.main()
