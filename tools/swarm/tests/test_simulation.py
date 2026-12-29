"""Simulation proof and real-swarm.py compatibility tests for H01."""

from __future__ import annotations

from pathlib import Path
import os
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import support  # noqa: E402

from merge_queue import MergeQueue  # noqa: E402
from simulate import (  # noqa: E402
    INTEGRATION,
    _make_dirs,
    _make_random_plan,
    _load_swarm_module,
    _swarm_act,
    create_sim_commit,
    simulate,
)


class SimulationProofTests(unittest.TestCase):
    def test_200_agent_random_overlap_crash_stale_abandoned_simulation(self):
        result = simulate(
            agents=200,
            seed=20261228,
            orders=12,
            plan="random",
        )
        self.assertEqual(result["violations"], [])
        self.assertEqual(result["agents"], 200)
        self.assertEqual(result["accepted"], result["orders"])
        self.assertEqual(result["accepted"], 12)
        stats = result["stats"]
        required = [
            "claims",
            "claim_rejections",
            "reject_overlap",
            "reject_unready",
            "crashes_before_prepare",
            "crashes_before_submit",
            "crashes_after_submit",
            "abandoned_claims",
            "expired_claims_reclaimed",
            "stale_submissions",
            "queue_landed",
            "queue_failures",
            "queue_bisections",
            "queue_failures_in_multi_batch",
            "failure_handoffs",
            "failure_attributed_correctly",
            "shared_requests_landed",
            "shared_ops_landed",
            "accepted",
        ]
        for key in required:
            self.assertGreater(stats[key], 0, f"simulation did not exercise {key}")
        self.assertEqual(
            stats["failure_handoffs"], stats["failure_attributed_correctly"]
        )
        self.assertEqual(stats["accepted"], 12)
        self.assertEqual(stats["distinct_agents_attempted"], 200)
        self.assertGreaterEqual(stats["queue_failures"], 2)
        self.assertGreaterEqual(stats["queue_failures_in_multi_batch"], 1)
        self.assertGreaterEqual(stats["shared_ops_landed"], 2)
        self.assertGreater(result["commits_verified"], 0)

    def test_real_swarm_git_ledger_accepts_merge_queue_landing(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            swarm_mod = _load_swarm_module()
            plan, jobs = _make_random_plan(swarm_mod, 6, 3, root / "docs")
            simtmp = root / "sim"
            simtmp.mkdir()
            work, bare, seed = _make_dirs(simtmp, jobs)
            ledger = swarm_mod.Ledger(work, str(bare))
            head = ledger.commit(swarm_mod.EMPTY, "Start the v0.1.0 ledger", None)
            self.assertEqual(ledger.push(head).returncode, 0)
            order = next(name for name in sorted(jobs) if not jobs[name]["needs"])
            rel = f"docs/v0.1.0/evidence/orders/{order}/README.md"
            integration = support.git(
                work, "rev-parse", f"refs/heads/{INTEGRATION}"
            ).stdout.strip()
            branch = swarm_mod.work_branch(jobs[order])
            commit = create_sim_commit(work, simtmp, order, integration, False)
            support.git(work, "update-ref", f"refs/heads/{branch}", commit)
            # Expose the branch as a real remote ref through the alternate.
            support.run(
                [
                    "git",
                    "--git-dir",
                    str(bare),
                    "update-ref",
                    f"refs/heads/{branch}",
                    commit,
                ]
            )
            ok, message = _swarm_act(
                swarm_mod, ledger, plan, jobs, "claim", order, agent="test-agent"
            )
            self.assertTrue(ok, message)
            ok, message = _swarm_act(
                swarm_mod,
                ledger,
                plan,
                jobs,
                "submit",
                order,
                agent="test-agent",
                commit=commit,
                evidence=rel,
            )
            self.assertTrue(ok, message)
            queue = MergeQueue(
                repo=work,
                base=INTEGRATION,
                gate="python3 tools/sim_gate.py",
                batch_size=1,
                remote=str(bare),
                timeout=120,
                gate_env=dict(os.environ),
            )
            queue.enqueue(order, "test-agent", branch, commit, base=INTEGRATION)
            summary = queue.process()
            self.assertEqual(summary["failures"], [])
            self.assertEqual(len(summary["landed"]), 1)
            landed = summary["landed"][0]["commit"]
            ok, message = _swarm_act(
                swarm_mod,
                ledger,
                plan,
                jobs,
                "accept",
                order,
                reviewer="owl-reviewer",
                commit=landed,
                evidence=rel,
            )
            self.assertTrue(ok, message)
            _, state = ledger.load()
            self.assertIn(order, state["accepted"])
            self.assertEqual(state["accepted"][order]["commit"], landed)
            swarm_mod.check_state(state, jobs)


if __name__ == "__main__":
    unittest.main()
