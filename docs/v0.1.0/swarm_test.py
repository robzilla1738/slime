#!/usr/bin/env python3
"""Test swarm.py against a throwaway Git server on this machine. Uses no network.

  python3 swarm_test.py [--agents 24]
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.dont_write_bytecode = True
import swarm  # noqa: E402


def sh(*args, cwd=None, ok=True):
    run = subprocess.run([str(a) for a in args], cwd=cwd, capture_output=True, text=True)
    if ok and run.returncode:
        raise SystemExit(f"failed: {args}\n{run.stdout}{run.stderr}")
    return run


def tool(repo, *args, ok=True):
    run = sh(sys.executable, "-B", HERE / "swarm.py", *args, "--repo", repo, ok=False)
    if ok is not None and ok != (run.returncode == 0):
        raise SystemExit(f"unexpected result: {args}\n{run.stdout}{run.stderr}")
    return run.stdout + run.stderr


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--agents", type=int, default=24)
    count = parser.parse_args().agents
    plan = swarm.read(HERE / "plan.json")
    jobs = swarm.check_plan(plan)
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        hub, repo = tmp / "hub.git", tmp / "seed"
        sh("git", "init", "-q", "--bare", hub)
        sh("git", "init", "-q", "-b", "main", repo)
        sh("git", "-C", repo, "config", "user.name", "test")
        sh("git", "-C", repo, "config", "user.email", "test@example.com")
        sh("git", "-C", repo, "commit", "-q", "--allow-empty", "-m", "seed")
        sh("git", "-C", repo, "remote", "add", "origin", hub)
        head = sh("git", "-C", repo, "rev-parse", "HEAD").stdout.strip()
        ledger = swarm.Ledger(repo, "origin")
        tool(repo, "init")
        tool(repo, "init")

        # Many agents, each with its own clone, claim at the same moment.
        clones = []
        for n in range(count):
            sh("git", "clone", "-q", hub, tmp / f"a{n}", ok=False)
            clones.append(tmp / f"a{n}")
        with ThreadPoolExecutor(count) as pool:
            out = list(pool.map(lambda n: tool(clones[n], "claim", "next", "--agent", f"agent-{n}", ok=None), range(count)))
        _, state = ledger.load()
        swarm.check_state(state, jobs)
        won = sum("claim" in text and "Cannot continue" not in text for text in out)
        assert won == len(state["active"]) > 0, (won, len(state["active"]))
        assert all("Cannot" not in t or "nothing can start" in t for t in out), [t for t in out if "Cannot" in t]
        print(f"{count} agents at once: {won} orders claimed, none twice, none overlapping")

        # One order wanted by everybody has exactly one winner.
        name, record = next(iter(state["active"].items()))
        tool(repo, "release", name, "--agent", record["agent"], "--reason", "test")
        with ThreadPoolExecutor(count) as pool:
            out = list(pool.map(lambda n: tool(clones[n], "claim", name, "--agent", f"rival-{n}", ok=None), range(count)))
        assert sum(f"claim {name} by" in t for t in out) == 1
        print(f"{count} agents for one order: one winner")

        # Refusals.
        _, state = ledger.load()
        agent = state["active"][name]["agent"]
        tool(repo, "release", name, "--agent", "stranger", ok=False)
        tool(repo, "claim", "Q10", "--agent", "early", ok=False)
        tool(repo, "submit", name, "--agent", agent, "--commit", head, "--evidence", "proof.md")
        tool(repo, "accept", name, "--reviewer", agent.upper(), "--commit", head, "--evidence", "proof.md", ok=False)
        tool(repo, "accept", name, "--reviewer", "judge", "--commit", "0" * 40, "--evidence", "proof.md", ok=False)
        tool(repo, "return", name, "--reviewer", "judge", "--reason", "one case missing")
        tool(repo, "submit", name, "--agent", agent, "--commit", head, "--evidence", "proof.md")
        tool(repo, "accept", name, "--reviewer", "judge", "--commit", head, "--evidence", "proof.md", "--missed", "x", ok=False)
        tool(repo, "accept", name, "--reviewer", "judge", "--commit", head, "--evidence", "proof.md")
        tool(repo, "reopen", name, "--reason", "test")
        print("wrong owner, early start, self review, unmerged work and lone misses are refused")

        # The whole plan can be walked to its end, and open checks hold the decision.
        def fresh(edit):
            top, now_state = ledger.load()
            edit(now_state)
            sent = ledger.push(ledger.commit(now_state, "test", top))
            assert not sent.returncode, sent.stderr
        def clear(now_state):
            for table in swarm.TABLES:
                now_state[table] = {}
        fresh(clear)
        state, waves, final = {t: {} for t in swarm.TABLES}, 0, plan["decision"]
        while final not in state["accepted"]:
            ids = swarm.pick(jobs, state, batch=True)
            if not ids:
                raise SystemExit("the plan gets stuck")
            if ids == [final]:
                break
            for each in ids:
                table = "provisional" if jobs[each].get("external") else "accepted"
                entry = {"author": "a", "reviewer": "b", "commit": head, "evidence": "e"}
                state[table][each] = {**entry, "open": "device"} if table == "provisional" else entry
            waves += 1
        fresh(lambda s: s.update(json.loads(json.dumps(state))))
        tool(repo, "claim", final, "--agent", "z")
        tool(repo, "submit", final, "--agent", "z", "--commit", head, "--evidence", "e")
        tool(repo, "accept", final, "--reviewer", "y", "--commit", head, "--evidence", "e", ok=False)
        tool(repo, "hold", final, "--reviewer", "y", "--commit", head, "--evidence", "e", "--open", "owner list")
        assert "AGENTS FINISHED" in tool(repo, "status")
        print(f"all {len(jobs)} orders can be finished in {waves + 1} waves, and open checks hold the decision")
    print("PASS")


if __name__ == "__main__":
    main()
