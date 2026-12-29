"""First failing proof for H01: queue, shared writer, and 200-agent simulation."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

SWARM_DIR = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(SWARM_DIR))


def git(repo, *args, input_text=None):
    return subprocess.run(
        ["git", "-C", str(repo), *args],
        input=input_text,
        text=True,
        capture_output=True,
        check=True,
    ).stdout


def init_repo(root):
    repo = Path(root)
    repo.mkdir(parents=True, exist_ok=True)
    git(repo, "init", "-q", "-b", "main")
    git(repo, "config", "user.name", "robzilla1738")
    git(repo, "config", "user.email", "135086771+robzilla1738@users.noreply.github.com")
    (repo / "gate.py").write_text(
        "import pathlib, sys\n"
        "bad = [p for p in pathlib.Path('.').rglob('*.txt') if 'BAD' in p.read_text()]\n"
        "sys.exit(1 if bad else 0)\n"
    )
    (repo / "seed.txt").write_text("seed\n")
    git(repo, "add", ".")
    git(repo, "commit", "-q", "-m", "seed")
    return repo


def make_branch_commit(repo, branch, filename, content, start="main"):
    git(repo, "checkout", "-q", "-B", branch, start)
    (repo / filename).write_text(content)
    git(repo, "add", filename)
    git(repo, "commit", "-q", "-m", f"change {filename}")
    sha = git(repo, "rev-parse", "HEAD").strip()
    git(repo, "checkout", "-q", "main")
    return sha


class RedProof(unittest.TestCase):
    def test_queue_blocks_red_and_lands_green(self):
        from merge_queue import MergeQueue

        with tempfile.TemporaryDirectory() as tmp:
            repo = init_repo(tmp)
            green = make_branch_commit(repo, "green", "good.txt", "ok\n")
            red = make_branch_commit(repo, "red", "bad.txt", "BAD\n")
            q = MergeQueue(repo, base="main", gate="python3 gate.py", batch_size=4)
            q.enqueue(order="O1", owner="alice", branch="green", commit=green)
            q.enqueue(order="O2", owner="bob", branch="red", commit=red)
            report = q.process()
            self.assertEqual(report["landed"][0]["order"], "O1")
            self.assertEqual(report["failures"][0]["owner"], "bob")
            self.assertNotIn("bad.txt", os.listdir(repo))

    def test_shared_writer_edits_module_list_and_cargo_lock(self):
        from shared_files import SharedFileWriter

        with tempfile.TemporaryDirectory() as tmp:
            repo = init_repo(tmp)
            (repo / "lib.rs").write_text("pub mod a;\npub mod z;\n")
            (repo / "a.rs").write_text("")
            (repo / "z.rs").write_text("")
            (repo / "m.rs").write_text("")
            writer = SharedFileWriter()
            changed = writer.apply(
                repo,
                [{"op": "add_mod", "file": "lib.rs", "name": "m", "visibility": "pub"}],
            )
            self.assertIn("lib.rs", [Path(p).name for p in changed])
            self.assertEqual(
                (repo / "lib.rs").read_text(),
                "pub mod a;\npub mod m;\npub mod z;\n",
            )

    def test_200_agent_simulation_meets_invariants(self):
        from simulate import simulate

        result = simulate(agents=200, seed=20261228, orders=12, plan="random")
        self.assertEqual(result["violations"], [])
        self.assertEqual(result["agents"], 200)
        self.assertEqual(result["accepted"], result["orders"])


if __name__ == "__main__":
    unittest.main()
