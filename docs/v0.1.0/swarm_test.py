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


FULL = "# Evidence\n\n```sh\ncargo test\n```\n\n" + "Before: fails. After: passes. " * 20 + "\n"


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
        seeded = repo / "docs/v0.1.0/plan.json"
        seeded.parent.mkdir(parents=True)
        seeded.write_text((HERE / "plan.json").read_text())
        sh("git", "-C", repo, "add", seeded)
        sh("git", "-C", repo, "commit", "-q", "-m", "the plan")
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

        # Refusals, with real commits.
        _, state = ledger.load()
        record = state["active"][name]
        agent, base = record["agent"], swarm.base_branch(jobs, name, set())
        proof = f"{swarm.EVIDENCE}/{name}/README.md"
        inside = sorted(swarm.paths(jobs[name], record))[0]

        def write(work, base, files):
            """Add files to a work branch, push it and return the commit."""
            g = lambda *a, ok=True: sh("git", "-C", repo, *a, ok=ok)
            g("fetch", "-q", "origin")
            if g("switch", "-q", work, ok=False).returncode:
                g("switch", "-q", "-c", work, f"origin/{base}")
            for path in files:
                target = repo / path
                if target.is_dir() or not target.suffix:
                    target = target / "made_by_test.txt"
                target.parent.mkdir(parents=True, exist_ok=True)
                line = FULL if path == proof else "line\n"
                target.write_text((target.read_text() if target.exists() else "") + line)
                g("add", target)
            g("commit", "-q", "-m", "work")
            g("push", "-q", "origin", work)
            return g("rev-parse", "HEAD").stdout.strip()

        def merge(work, base, more=()):
            """Merge a work branch. The reviewer's own extra files go into the same merge."""
            g = lambda *a: sh("git", "-C", repo, *a)
            g("fetch", "-q", "origin")
            g("switch", "-q", "--detach", f"origin/{base}")
            g("merge", "-q", "--no-ff", "-m", "merge", work)
            for path in more:
                (repo / path).parent.mkdir(parents=True, exist_ok=True)
                (repo / path).write_text("reviewer\n")
                g("add", path)
            if more:
                g("commit", "-q", "--amend", "--no-edit")
            g("push", "-q", "origin", f"HEAD:refs/heads/{base}")
            return g("rev-parse", "HEAD").stdout.strip()

        def submit(commit, evidence=proof, ok=True):
            return tool(repo, "submit", name, "--agent", agent, "--commit", commit, "--evidence", evidence, ok=ok)

        def accept(*more, commit, by="judge", ok=True):
            return tool(repo, "accept", name, "--reviewer", by, "--commit", commit, "--evidence", proof, *more, ok=ok)

        work = record["branch"]
        tool(repo, "release", name, "--agent", "stranger", ok=False)
        tool(repo, "claim", "Q10", "--agent", "early", ok=False)
        submit(head, ok=False)                                   # nothing was pushed
        first = write(work, base, [inside])
        assert "is not in" in submit(first, ok=False)            # no evidence file
        assert "belongs in" in submit(first, "https://example.com", ok=False)
        second = write(work, base, [proof, "somewhere/else.txt"])
        assert "doesn't hold somewhere/else.txt" in submit(second, ok=False)
        tool(repo, "renew", name, "--agent", agent, "--writes", "somewhere/else.txt")
        submit(second)
        accept(commit=second, by=agent.upper(), ok=False)        # reviews own work
        accept(commit=second, ok=False)                          # not merged
        accept(commit=head, ok=False)                            # merged, but not this work
        tool(repo, "return", name, "--reviewer", "judge", "--reason", "one case missing")
        assert f"{name} is already yours" in tool(repo, "claim", "next", "--agent", agent)  # finish what you hold first
        weak = json.loads((repo / "docs/v0.1.0/plan.json").read_text())
        weak["orders"][0]["proof"] = "Looks fine."
        kept = (repo / "docs/v0.1.0/plan.json").read_text()
        tool(repo, "renew", name, "--agent", agent, "--writes", "docs/v0.1.0/plan.json")
        (repo / "docs/v0.1.0/plan.json").write_text(json.dumps(weak, indent=1) + "\n")
        sh("git", "-C", repo, "commit", "-qam", "weaker plan")
        sh("git", "-C", repo, "push", "-q", "origin", work)
        told = submit(sh("git", "-C", repo, "rev-parse", "HEAD").stdout.strip(), ok=False)
        assert "the plan got weaker" in told, told
        (repo / "docs/v0.1.0/plan.json").write_text(kept)
        sh("git", "-C", repo, "commit", "-qam", "plan restored")
        third = write(work, base, [inside, "crates/x/tests/new_case.rs"])
        submit(second, ok=False)                                 # not the newest pushed commit
        submit(third)
        landed = merge(work, base, ["crates/x/tests/reviewer_case.rs"])
        accept("--missed", "x", commit=landed, ok=False)         # needs a second reviewer
        accept("--missed", "x", "--second", "judge", commit=landed, ok=False)
        accept("--missed", "10 ms wanted, 14 ms reached", "--second", "birch", commit=landed)
        tool(repo, "close", name, "--reviewer", "judge", "--evidence", proof, ok=False)
        tool(repo, "close", name, "--reviewer", "judge", "--evidence", proof, "--decision", "test")
        tool(repo, "reopen", name, "--reason", "test")
        tool(repo, "claim", name, "--agent", agent)
        fourth = write(work, base, [inside, proof])
        submit(fourth)
        sly = merge(work, base, ["README.md"])
        assert "changes more than the submitted work: README.md" in accept(commit=sly, ok=False)
        tool(repo, "return", name, "--reviewer", "judge", "--reason", "test")
        tool(repo, "release", name, "--agent", agent, "--reason", "test")
        print("a weaker plan, a second order and a reviewer's own changes are held back")
        print("unpushed, undocumented, unclaimed, unmerged, own and lone reviews and owner decisions are all held back")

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
        proof, work = f"{swarm.EVIDENCE}/{final}/README.md", swarm.work_branch(jobs[final])
        last = write(work, swarm.INTEGRATION, [proof])
        tool(repo, "submit", final, "--agent", "z", "--commit", last, "--evidence", proof)
        done = merge(work, swarm.INTEGRATION)
        tool(repo, "accept", final, "--reviewer", "y", "--commit", done, "--evidence", proof, ok=False)
        tool(repo, "hold", final, "--reviewer", "y", "--commit", done, "--evidence", proof, "--open", "owner list")
        assert "AGENTS FINISHED" in tool(repo, "status")
        print(f"all {len(jobs)} orders can be finished in {waves + 1} waves, and open checks hold the decision")
    print("PASS")


if __name__ == "__main__":
    main()
