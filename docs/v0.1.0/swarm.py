#!/usr/bin/env python3
"""Hand out the Slime v0.1.0 work orders. Requires Python 3.9+ and Git.

Looking (changes nothing):
  verify              check the plan and the ledger. --against REF also checks
                      that nothing in the plan was dropped or reworded since REF
  status              what is done, running, waiting for review and next
  ready | batch       orders that can start now; batch picks ones that fit together
  show ID             the work order, its base branch and its branch name
  external            what needs people, hardware or money

Working (each one updates the shared ledger safely):
  init                create the shared branches once; safe to repeat
  claim ID|next       reserve an order before touching any file
  renew | release     keep a claim alive, or give it back
  submit              hand finished work to an independent reviewer
  accept | return     the reviewer's decision
  close               finish an accepted order's open people, hardware or money check
  hold                record the final decision when open checks remain
  reopen              take back an acceptance and everything built on it

The ledger is one JSON file on its own branch, v0.1.0/ledger. Every change is a
new commit pushed without force, so two agents can never take the same order:
the slower push is refused and tried again against the new state.
"""
import argparse
from datetime import datetime, timedelta, timezone
from graphlib import TopologicalSorter
import json
from pathlib import Path
import random
import re
import subprocess
import sys
import time
import uuid

ROOT = Path(__file__).resolve().parent
LEDGER = "v0.1.0/ledger"
INTEGRATION = "v0.1.0/integration"
NEXT = "v0.1.0/next"
EVIDENCE = "docs/v0.1.0/evidence/orders"
TABLES = ("accepted", "provisional", "review", "active", "held")
EMPTY = {name: {} for name in TABLES}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def unique(items):
    result = {}
    for key, value in items:
        require(key not in result, f"duplicate field {key}")
        result[key] = value
    return result


def parse(text):
    return json.loads(text, object_pairs_hook=unique)


def read(path):
    return parse(path.read_text(encoding="utf-8"))


# ---------------------------------------------------------------- the plan

def check_plan(plan, source=None):
    orders = {job["id"]: job for job in plan["orders"]}
    want = plan["counts"]
    require(len(orders) == len(plan["orders"]) == want["orders"], f'expected {want["orders"]} unique orders')
    gates = {g["id"] for g in plan["gates"]}
    require(len(gates) == len(plan["gates"]) == want["gates"], "invalid gates")
    require(len({t["number"] for t in plan["inherited"]}) == want["inherited"], "invalid inherited tickets")
    card = (ROOT / "SCORECARD.md").read_text(encoding="utf-8")
    for gate in plan["gates"]:
        require(all(gate[k] in card for k in ("metric", "required", "moonshot")), f'SCORECARD.md differs from plan.json at {gate["id"]}')
    graph = {}
    for name, job in orders.items():
        require(re.fullmatch("[A-Z][0-9]{2}", name), "invalid work order ID")
        require(job["locks"] and job["anchors"] and job["deliverable"] and job["proof"], f"incomplete {name}")
        require((ROOT / "work" / (name + ".md")).is_file(), f"brief missing for {name}")
        brief = (ROOT / "work" / (name + ".md")).read_text(encoding="utf-8")
        for part in [job["deliverable"], job["proof"]] + [r[k] for r in job.get("raise", []) for k in ("design", "tests", "finish")]:
            require(part in brief, f"the brief of {name} differs from plan.json")
        require(job["review_gates"] and set(job["review_gates"]) <= gates, f"invalid scorecard rows for {name}")
        deps = job["needs"]
        require(len(set(deps)) == len(deps) and set(deps) <= orders.keys(), f"invalid prerequisites for {name}")
        graph[name] = deps
        for item in job["anchors"] + job.get("writes", []):
            require(not Path(item).is_absolute() and ".." not in Path(item).parts, "invalid path")
        for item in job["anchors"]:
            if source:
                require((source / item).exists(), f"{name} missing {item} in supplied source")
    order = tuple(TopologicalSorter(graph).static_order())
    covered = {plan["decision"]}
    for name in reversed(order):
        if name in covered:
            covered.update(graph[name])
    require(covered == orders.keys(), "the final decision misses work")
    for group, rows in plan["coverage"].items():
        for row in rows:
            require(row["places"], f"{group}: {row['item']} has no place in the plan")
            for place in row["places"]:
                require(place in orders or place in gates or place.startswith("doc:"), f"{group}: unknown place {place}")
    return orders


def check_kept(plan, old):
    """No nerfs: everything in the older plan is still here, word for word. Additions are fine."""
    lost = []
    new = {job["id"]: job for job in plan["orders"]}
    for job in old["orders"]:
        mine = new.get(job["id"])
        if not mine:
            lost.append(f'order {job["id"]} is gone')
            continue
        for field in ("title", "deliverable", "proof", "lane", "brief"):
            if mine[field] != job[field]:
                lost.append(f'{job["id"]} {field} was changed')
        for field in ("needs", "review_gates", "raise", "external", "inherited", "locks", "anchors", "writes"):
            for item in job.get(field, []):
                if item not in mine.get(field, []):
                    lost.append(f'{job["id"]} lost part of its {field}')
        if len(mine.get("external", [])) > len(job.get("external", [])):
            lost.append(f'{job["id"]} got a new outside check, which would let it pass as open. Use accept --missed instead')
    for group, key in (("gates", "id"), ("inherited", "number")):
        now_has = {row[key]: row for row in plan[group]}
        for row in old[group]:
            if now_has.get(row[key]) != row:
                lost.append(f"{group} {row[key]} was changed or removed")
    for group, rows in old["coverage"].items():
        have = {row["item"]: set(row["places"]) for row in plan["coverage"].get(group, [])}
        lost += [f'coverage of "{row["item"]}" is gone or thinner' for row in rows if not set(row["places"]) <= have.get(row["item"], set())]
    if plan["publication_authorized"] != old["publication_authorized"]:
        lost.append("the publication setting was changed")
    require(not lost, "the plan got weaker. Only the project owner may do that: " + "; ".join(lost[:12]))


def section(text, title):
    """The lines of one Markdown section, up to the next heading of the same level."""
    lines, inside = [], False
    for line in text.splitlines():
        if line.startswith("## "):
            inside = line[3:].strip() == title
        elif inside and line.strip():
            lines.append(line)
    return lines


def home(top):
    """Where the plan lives in a checkout. The tool may run from another copy."""
    return ROOT.relative_to(top).as_posix() if ROOT.is_relative_to(top) else "docs/v0.1.0"


def check_rules(repo, ref, top, commit=None):
    """The scorecard and the rules against nerfs may grow. No line of them may go or change."""
    here = home(top)
    watched = ((f"{here}/SCORECARD.md", None), (f"{here}/ROADMAP.md", ["The rules nobody may break"]), ("AGENTS.md", ["No nerfs", "Never"]))
    lost = []
    for path, titles in watched:
        found = git(repo, "show", f"{ref}:{path}", ok=False)
        if found.returncode:
            continue
        if commit:
            mine = git(repo, "show", f"{commit}:{path}", ok=False).stdout
        else:
            mine = (top / path).read_text(encoding="utf-8") if (top / path).is_file() else ""
        pairs = [(found.stdout.splitlines(), mine.splitlines())] if titles is None else [(section(found.stdout, t), section(mine, t)) for t in titles]
        for old, new in pairs:
            lost += [f'{path}: "{line[:90]}"' for line in old if line.strip() and line not in set(new)]
    require(not lost, "a rule or a scorecard line was changed or removed. Only the project owner may do that: " + "; ".join(lost[:8]))


def ancestors(jobs, name, seen=None):
    seen = set() if seen is None else seen
    for dep in jobs[name]["needs"]:
        if dep not in seen:
            seen.add(dep)
            ancestors(jobs, dep, seen)
    return seen


def descendants(jobs, name):
    found, grew = {name}, True
    while grew:
        grew = False
        for other, job in jobs.items():
            if other not in found and found & set(job["needs"]):
                found.add(other)
                grew = True
    return found - {name}


def base_branch(jobs, name, done):
    """Repairs go to integration. Work beside them waits on its own branch until R19 passes."""
    repair = name == "R19" or name in ancestors(jobs, "R19")
    return INTEGRATION if repair or "R19" in done or "R19" in ancestors(jobs, name) else NEXT


def work_branch(job):
    slug = re.sub("[^a-z0-9]+", "-", job["title"].lower()).strip("-")[:40].strip("-")
    return f'v0.1.0/work/{job["id"]}-{slug}'


# ---------------------------------------------------------------- overlaps

def clean(path):
    parts = Path(path).parts
    require(parts and not Path(path).is_absolute() and ".." not in parts, f"invalid path {path!r}")
    return "/".join(parts)


def paths(job, record=None):
    named = record.get("writes") if isinstance(record, dict) else None
    return {clean(item) for item in (named or job.get("writes") or job["anchors"])}


def clash(a, b):
    return a == b or a.startswith(b + "/") or b.startswith(a + "/")


def overlap(job, own, held):
    """held: list of (id, locks, paths). Returns the first reason two orders can't run together."""
    for other, locks, taken in held:
        both = set(job["locks"]) & locks
        if both:
            return f'{other} holds the key {sorted(both)[0]}'
        for mine in sorted(own):
            for theirs in sorted(taken):
                if clash(mine, theirs):
                    return f"{other} holds {theirs}"
    return None


# ---------------------------------------------------------------- the ledger

def now():
    return datetime.now(timezone.utc)


def stamp(value):
    return value.strftime("%Y-%m-%dT%H:%M:%SZ")


def expired(record):
    until = record.get("until") if isinstance(record, dict) else None
    return bool(until) and datetime.strptime(until, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc) < now()


def check_state(state, jobs):
    require(isinstance(state, dict) and set(state) <= set(TABLES), "unknown ledger table")
    state = {**{name: {} for name in TABLES}, **state}
    seen = set()
    for table in TABLES:
        require(isinstance(state[table], dict), f"invalid table {table}")
        both = seen & state[table].keys()
        require(not both, f"{sorted(both)} listed twice")
        seen |= state[table].keys()
    done = state["accepted"].keys() | state["provisional"].keys()
    for name in seen:
        require(name in jobs, f"unknown work order {name}")
        missing = set(jobs[name]["needs"]) - done
        require(not missing, f"{name} has unmet prerequisites {sorted(missing)}")
    for table in ("accepted", "provisional", "held"):
        for name, record in state[table].items():
            require(isinstance(record, dict), f"expected a review record for {name}")
            for field in ("author", "reviewer", "commit", "evidence"):
                val = record.get(field)
                require(isinstance(val, str) and val.strip(), f"{name} missing {field}")
            require(record["author"].strip().casefold() != record["reviewer"].strip().casefold(), f"{name} self-review")
            require(re.fullmatch("[a-fA-F0-9]{40}|[a-fA-F0-9]{64}", record["commit"]), f"{name} needs full commit")
            if table != "accepted":
                require(record.get("open"), f"{name} must name its open checks")
            if record.get("missed"):
                second = (record.get("second") or "").strip().casefold()
                require(second and second not in (record["author"].strip().casefold(), record["reviewer"].strip().casefold()),
                        f"{name} missed a target, so it needs a second independent reviewer")
    held = []
    for table in ("active", "review"):
        for name, record in state[table].items():
            agent = record if isinstance(record, str) else record.get("agent", "")
            require(isinstance(agent, str) and agent.strip(), f"{name} has no agent")
            if table == "active" and expired(record):
                continue
            own = paths(jobs[name], record)
            why = overlap(jobs[name], own, held)
            require(not why, f"overlap at {name}: {why}")
            held.append((name, set(jobs[name]["locks"]), own))
    return state, done, held


def pick(jobs, state, batch=False, limit=None):
    state, done, held = check_state(state, jobs)
    taken = done | state["review"].keys() | state["held"].keys()
    taken |= {name for name, record in state["active"].items() if not expired(record)}
    available = []
    for name, job in jobs.items():
        if name in taken or not set(job["needs"]) <= done:
            continue
        own = paths(job)
        if overlap(job, own, held):
            continue
        available.append(name)
        if batch:
            held.append((name, set(job["locks"]), own))
        if len(available) == limit:
            break
    return available


def git(repo, *args, data=None, ok=True):
    run = subprocess.run(["git", "-C", str(repo), "-c", "core.quotepath=off", *args], input=data, capture_output=True, text=True)
    if ok and run.returncode:
        raise ValueError(f'git {args[0]} failed: {run.stderr.strip()[-400:]}')
    return run


class Ledger:
    def __init__(self, repo, remote):
        self.repo, self.remote = repo, remote

    def fetch(self, branch):
        """The newest commit of a branch. Never touches a shared ref, so agents in one clone don't collide."""
        ref = f"refs/swarm/{uuid.uuid4().hex}"
        git(self.repo, "fetch", "-q", "--no-tags", "--no-write-fetch-head", "--refmap=", self.remote, f"+refs/heads/{branch}:{ref}")
        try:
            return git(self.repo, "rev-parse", ref).stdout.strip()
        finally:
            git(self.repo, "update-ref", "-d", ref, ok=False)

    def heads(self):
        out = git(self.repo, "ls-remote", "--heads", self.remote).stdout
        return {line.split("\t")[1][len("refs/heads/"):]: line.split("\t")[0] for line in out.splitlines()}

    def load(self):
        """Read the newest ledger through a private ref, so parallel agents never share one."""
        ref = f"refs/swarm/{uuid.uuid4().hex}"
        got = git(self.repo, "fetch", "-q", "--no-tags", "--no-write-fetch-head", "--refmap=", self.remote, f"+refs/heads/{LEDGER}:{ref}", ok=False)
        if got.returncode:
            if "couldn't find remote ref" in got.stderr:
                return None, None
            raise ValueError(f"can't read the ledger: {got.stderr.strip()[-400:]}")
        try:
            head = git(self.repo, "rev-parse", ref).stdout.strip()
            text = git(self.repo, "show", f"{head}:ledger.json").stdout
        finally:
            git(self.repo, "update-ref", "-d", ref, ok=False)
        return head, parse(text)

    def commit(self, state, message, parent):
        body = json.dumps(state, indent=1, sort_keys=True) + "\n"
        blob = git(self.repo, "hash-object", "-w", "--stdin", data=body).stdout.strip()
        tree = git(self.repo, "mktree", data=f"100644 blob {blob}\tledger.json\n").stdout.strip()
        args = ["-c", "user.name=slime-swarm", "-c", "user.email=slime-swarm@users.noreply.github.com",
                "commit-tree", tree, "-m", message]
        return git(self.repo, *args, *(["-p", parent] if parent else [])).stdout.strip()

    def push(self, commit):
        return git(self.repo, "push", "-q", self.remote, f"{commit}:refs/heads/{LEDGER}", ok=False)

    def change(self, jobs, edit):
        """Read, edit, check, push. Never forces. Starts again when someone else was faster."""
        same, last = 0, None
        for attempt in range(200):
            head, state = self.load()
            require(head, "no ledger yet. Run: swarm.py init")
            state, _, _ = check_state(state, jobs)
            before = json.dumps(state, sort_keys=True)
            message = edit(state)
            check_state(state, jobs)
            if json.dumps(state, sort_keys=True) == before:
                return message
            sent = self.push(self.commit(state, message, head))
            if not sent.returncode:
                return message
            same = same + 1 if head == last else 0
            last = head
            require(same < 5, f"the ledger refuses pushes: {sent.stderr.strip()[-400:]}")
            time.sleep(random.uniform(0.05, min(4.0, 0.2 * (attempt + 1))))
        raise ValueError("the ledger is too busy. Try again")


# ---------------------------------------------------------------- commands

def init(ledger, args):
    heads = ledger.heads()
    base = git(ledger.repo, "rev-parse", (args.source_ref or "HEAD") + "^{commit}").stdout.strip()
    for branch in (INTEGRATION, NEXT):
        if branch in heads:
            print(f"{branch} exists at {heads[branch][:12]}")
        else:
            git(ledger.repo, "push", "-q", ledger.remote, f"{base}:refs/heads/{branch}")
            print(f"{branch} created at {base[:12]}")
    if LEDGER in heads:
        print(f"{LEDGER} exists")
    else:
        sent = ledger.push(ledger.commit(EMPTY, "Start the v0.1.0 ledger", None))
        print(f"{LEDGER} {'created' if not sent.returncode else 'was created by someone else'}")
        require(LEDGER in ledger.heads(), f"could not create the ledger: {sent.stderr.strip()[-400:]}")


def merged(ledger, commit, branch):
    head = ledger.fetch(branch)
    known = git(ledger.repo, "cat-file", "-e", f"{commit}^{{commit}}", ok=False)
    return not known.returncode and not git(ledger.repo, "merge-base", "--is-ancestor", commit, head, ok=False).returncode


def full(ledger, commit):
    if re.fullmatch("[a-fA-F0-9]{40}|[a-fA-F0-9]{64}", commit):
        return commit.lower()
    return git(ledger.repo, "rev-parse", "--verify", commit + "^{commit}").stdout.strip()


REGISTERS = {"Cargo.toml", "lib.rs", "mod.rs", "main.rs"}


def allowed(path, status, added, removed, own, name):
    """Claimed files, the order's evidence, new test files and a few lines in shared lists."""
    if path.startswith(f"{EVIDENCE}/{name}/") or any(path == p or path.startswith(p + "/") for p in own):
        return True
    parts = path.split("/")
    if status == "A" and "tests" in parts[:-1]:
        return True
    return parts[-1] == "Cargo.lock" or (parts[-1] in REGISTERS and status == "M" and added <= 20 and removed <= 5)


def check_work(ledger, jobs, name, record, commit, evidence, where):
    """Finished work is pushed, new, documented and inside the files its order holds."""
    repo = ledger.repo
    require(not git(repo, "cat-file", "-e", commit + "^{commit}", ok=False).returncode, f"{commit[:12]} is not in this clone")
    branch = record.get("branch") if isinstance(record, dict) else None
    pushed = ledger.heads().get(branch or work_branch(jobs[name]))
    require(pushed == commit, f"push {commit[:12]} to {branch or work_branch(jobs[name])} first")
    base = ledger.fetch(where)
    require(git(repo, "merge-base", "--is-ancestor", commit, base, ok=False).returncode, f"{commit[:12]} has nothing new. It is already in {where}")
    clean_evidence(repo, name, commit, evidence)
    kinds = [line.split("\t") for line in git(repo, "diff", "--no-renames", "--name-status", f"{base}...{commit}").stdout.splitlines()]
    counts = {row[2]: row[:2] for row in (line.split("\t") for line in git(repo, "diff", "--no-renames", "--numstat", f"{base}...{commit}").stdout.splitlines())}
    own, outside = paths(jobs[name], record), []
    for status, path in kinds:
        added, removed = (int(n) if n.isdigit() else 10**9 for n in counts.get(path, ("-", "-")))
        if not allowed(path, status[0], added, removed, own, name):
            outside.append(path)
    check_unweakened(repo, git(repo, "merge-base", base, commit).stdout.strip(), commit)
    require(not outside, f"{name} doesn't hold {', '.join(outside[:8])}. Add them with: swarm.py renew {name} --agent YOU --writes PATHS")


def check_unweakened(repo, old, new):
    """The same comparison as verify --against, on the submitted commit itself."""
    top = Path(git(repo, "rev-parse", "--show-toplevel").stdout.strip()).resolve()
    where = f"{home(top)}/plan.json"
    before, after = (git(repo, "show", f"{ref}:{where}", ok=False) for ref in (old, new))
    if before.returncode:
        return
    require(not after.returncode, "the plan is gone from this commit")
    if after.stdout != before.stdout:
        check_kept(parse(after.stdout), parse(before.stdout))
    else:
        briefs = git(repo, "diff", "--no-renames", "--name-only", "--diff-filter=MD", old, new, "--", f"{home(top)}/work").stdout.split()
        require(not briefs, f"a brief was changed without the plan: {', '.join(briefs[:4])}")
    check_rules(repo, old, top, new)


def check_merge(repo, name, work, commit):
    """The merge brings in the submitted commit. The reviewer may add new tests and nothing else."""
    line = git(repo, "rev-list", "--first-parent", commit).stdout.split()
    entry = commit
    for each in line:  # the oldest commit on the base branch that already holds the work
        if git(repo, "merge-base", "--is-ancestor", work, each, ok=False).returncode:
            break
        entry = each
    conflicts = set()
    if work in line:
        expected = work  # fast forward
    else:
        run = git(repo, "merge-tree", "--write-tree", "--name-only", "--no-messages", f"{entry}^1", work, ok=False)
        require(run.returncode in (0, 1), "accept needs Git 2.38 or newer")
        expected, *names = run.stdout.split("\n")
        conflicts = set(filter(None, names))
    extra = []
    for row in git(repo, "diff", "--no-renames", "--numstat", expected, commit).stdout.splitlines():
        added, removed, path = row.split("\t")
        kind = "M" if not git(repo, "cat-file", "-e", f"{expected}:{path}", ok=False).returncode else "A"
        shared = path.split("/")[-1] in REGISTERS | {"Cargo.lock"}
        if (path in conflicts and shared) or path.startswith(f"{EVIDENCE}/{name}/"):
            continue
        if not allowed(path, kind, *(int(n) if n.isdigit() else 10**9 for n in (added, removed)), set(), name):
            extra.append(path)
    require(not extra, f"the merge changes more than the submitted work: {', '.join(extra[:8])}. "
                       "Name the merge commit itself. A reviewer may add new test files and nothing else. For a conflict or a fix, return the order")


def clean_evidence(repo, name, commit, evidence):
    path = clean(evidence)
    require(path.startswith(f"{EVIDENCE}/{name}/"), f"evidence for {name} belongs in {EVIDENCE}/{name}/")
    text = git(repo, "show", f"{commit}:{path}", ok=False)
    require(not text.returncode, f"{path} is not in {commit[:12]}")
    require(len(text.stdout) >= 400 and "```" in text.stdout,
            f"{path} proves nothing yet. Give the commit, machine, exact commands in a code block and the results before and after")


def describe(jobs, name, done):
    job = jobs[name]
    where = base_branch(jobs, name, done)
    lines = [f'{name}  {job["title"]}', f"  start from   {where}", f"  work on      {work_branch(job)}",
             f"  brief        {ROOT.name}/work/{name}.md"]
    if job.get("external"):
        lines.append("  open checks  " + "; ".join(f'{e["kind"]}: {e["what"]}' for e in job["external"]))
    return "\n".join(lines)


def act(args, plan, jobs, ledger):
    name = args.id
    require(args.action == "claim" or name in jobs, f"unknown work order {name}")

    def edit(state):
        nonlocal name
        name = args.id  # start over, someone may have taken the last pick
        done = state["accepted"].keys() | state["provisional"].keys()
        if args.action == "claim":
            require(args.agent, "--agent is required")
            if name == "next":
                mine = [n for n, rec in state["active"].items() if isinstance(rec, dict) and rec["agent"] == args.agent]
                ids = mine or pick(jobs, state, limit=1)  # one order at a time: finish what you hold first
                require(ids, "nothing can start right now. See: swarm.py status")
                name = ids[0]
            require(name in jobs, f"unknown work order {name}")
            require(name not in done and name not in state["review"], f"{name} is already finished or in review")
            old = state["active"].get(name)
            if isinstance(old, dict) and not expired(old) and old["agent"] == args.agent:
                return f"{name} is already yours"
            require(not old or expired(old), f"{name} is held by {old if isinstance(old, str) else old and old['agent']}")
            missing = set(jobs[name]["needs"]) - done
            require(not missing, f"{name} waits for {sorted(missing)}")
            state["active"].pop(name, None)
            record = {"agent": args.agent, "since": stamp(now()), "until": stamp(now() + timedelta(hours=args.hours)),
                      "branch": work_branch(jobs[name])}
            if isinstance(old, dict) and old.get("writes"):  # its branch may already touch these
                record["writes"] = old["writes"]
            if args.writes:
                record["writes"] = sorted(set(record.get("writes", [])) | {clean(p) for p in args.writes.split(",") if p.strip()})
            _, _, held = check_state(state, jobs)
            why = overlap(jobs[name], paths(jobs[name], record), held)
            require(not why, f"{name} can't start yet: {why}")
            state["active"][name] = record
            return f"claim {name} by {args.agent}" + (" after an expired claim" if old else "")
        if args.action in ("renew", "release", "submit"):
            record = state["active"].get(name)
            require(record, f"{name} is not claimed")
            agent = record if isinstance(record, str) else record["agent"]
            require(args.agent == agent, f"{name} belongs to {agent}")
            if args.action == "release":
                del state["active"][name]
                return f"release {name} by {agent}: {args.reason or 'no reason given'}"
            if args.action == "renew":
                record["until"] = stamp(now() + timedelta(hours=args.hours))
                if args.writes:  # adds to what the order already holds
                    record["writes"] = sorted(paths(jobs[name], record) | {clean(p) for p in args.writes.split(",") if p.strip()})
                return f"renew {name} by {agent}"
            require(args.commit and args.evidence, "submit needs --commit and --evidence")
            commit = full(ledger, args.commit)
            check_work(ledger, jobs, name, record, commit, args.evidence, base_branch(jobs, name, done))
            del state["active"][name]
            record.pop("until", None)
            record.update(commit=commit, evidence=args.evidence, submitted=stamp(now()))
            state["review"][name] = record
            return f"submit {name} by {agent}"
        if args.action == "return":
            require(args.reviewer and args.reason, "return needs --reviewer and --reason")
            record = state["review"].pop(name, None)
            require(record, f"{name} is not in review")
            require(args.reviewer.strip().casefold() != record["agent"].strip().casefold(), "the author can't review")
            record.update(until=stamp(now() + timedelta(hours=args.hours)), returned=args.reason)
            state["active"][name] = record
            return f"return {name} by {args.reviewer}: {args.reason}"
        if args.action in ("accept", "hold"):
            require(args.reviewer and args.commit and args.evidence, f"{args.action} needs --reviewer, --commit and --evidence")
            record = state["review"].pop(name, None)
            require(record, f"{name} is not in review. The author submits first")
            commit = full(ledger, args.commit)
            where = base_branch(jobs, name, done)
            require(merged(ledger, commit, where), f"{commit[:12]} is not merged into {where} yet")
            require(not git(ledger.repo, "merge-base", "--is-ancestor", record["commit"], commit, ok=False).returncode,
                    f'{commit[:12]} does not contain the submitted {record["commit"][:12]}. Merge that one, without squashing')
            clean_evidence(ledger.repo, name, commit, args.evidence)
            check_merge(ledger.repo, name, record["commit"], commit)
            entry = {"author": record["agent"], "reviewer": args.reviewer, "commit": commit,
                     "evidence": args.evidence, "at": stamp(now())}
            final = name == plan["decision"]
            require(args.action == "accept" or final, "hold is only for the final decision")
            if args.open:
                require(jobs[name].get("external") or final, f"{name} has no people, hardware or money check to leave open")
                entry["open"] = args.open
            if args.missed:
                require(args.second and not final, "a missed target needs --second, another independent reviewer")
                entry.update(missed=True, second=args.second)
                entry["open"] = f"MISSED TARGET: {args.missed}" + (f". Also open: {args.open}" if args.open else "")
            if final:
                if args.action == "hold":
                    require(entry.get("open"), "hold needs --open with what is missing")
                    state["held"][name] = entry
                    return f"hold {name} by {args.reviewer}"
                require(not state["provisional"] and not args.open, "open checks remain. Use hold, and list them")
            state["provisional" if entry.get("open") else "accepted"][name] = entry
            return f"accept {name} by {args.reviewer}" + (" with open checks" if entry.get("open") else "")
        if args.action == "close":
            require(args.reviewer and args.evidence, "close needs --reviewer and --evidence")
            record = state["provisional"].pop(name, None)
            require(record, f"{name} has no open check")
            require(args.reviewer.strip().casefold() != record["author"].strip().casefold(), "the author can't review")
            if record.get("missed"):
                require(args.decision, "a missed target closes only with --decision: the project owner's own words and where they were written")
                record["decision"] = args.decision
            record["closed"] = {"what": record.pop("open"), "reviewer": args.reviewer, "evidence": args.evidence, "at": stamp(now())}
            state["accepted"][name] = record
            return f"close {name} by {args.reviewer}"
        if args.action == "reopen":
            require(args.reason, "reopen needs --reason")
            gone = sorted(n for n in {name} | descendants(jobs, name) for t in TABLES if state[t].pop(n, None))
            require(gone, f"{name} is not in the ledger")
            return f"reopen {', '.join(gone)}: {args.reason}"
        raise ValueError("unknown action")

    message = ledger.change(jobs, edit)
    print(message)
    if args.action == "claim":
        _, state = ledger.load()
        print(describe(jobs, name, state["accepted"].keys() | state["provisional"].keys()))


def status(plan, jobs, state):
    state, done, _ = check_state(state, jobs)
    ids = pick(jobs, state)
    fits = pick(jobs, state, batch=True)
    final = plan["decision"]
    print(f'{len(state["accepted"])} of {len(jobs)} accepted, {len(state["provisional"])} accepted with open checks, '
          f'{len(state["review"])} in review, {len(state["active"])} active.')
    for name, record in state["active"].items():
        agent = record if isinstance(record, str) else record["agent"]
        tail = "  EXPIRED, free to claim. Reuse its branch" if expired(record) else f'  until {record["until"]}' if isinstance(record, dict) and record.get("until") else ""
        note = f'  returned: {record["returned"]}' if isinstance(record, dict) and record.get("returned") else ""
        print(f"  active  {name}  {agent}{tail}{note}")
    for name, record in state["review"].items():
        print(f'  review  {name}  by {record["agent"]}  {record["commit"][:12]}  {record["evidence"]}')
    print(f"{len(ids)} can start now, {len(fits)} of them together" + (": " + " ".join(fits[:40]) if fits else "."))
    for name, record in sorted(state["provisional"].items(), key=lambda item: not item[1].get("missed")):
        print(f'  open    {name}  {record["open"]}')
    if final in state["accepted"]:
        print("FINISHED: every order is accepted. Nothing is open.")
    elif final in state["held"]:
        print("AGENTS FINISHED: everything agents can do is accepted. The open checks above are for the project owner.")
    elif not ids and not state["active"] and not state["review"]:
        print("STUCK: nothing is running and nothing can start. See 'When status says STUCK' in START-HERE.md.")


def external(jobs, state=None):
    done = (state or {}).get("accepted", {})
    for kind in ("hardware", "people", "money"):
        print(f"\n{kind.capitalize()}")
        for name, job in jobs.items():
            for item in job.get("external", []):
                if item["kind"] == kind:
                    print(f'  {name}  {item["what"]}' + ("  (done)" if name in done else ""))


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    looking = ["verify", "status", "ready", "batch", "show", "external"]
    working = ["init", "claim", "renew", "release", "submit", "accept", "return", "close", "hold", "reopen"]
    parser.add_argument("action", choices=looking + working)
    parser.add_argument("id", nargs="?")
    parser.add_argument("--repo", type=Path, default=ROOT, help="Slime checkout, when the plan lives elsewhere")
    parser.add_argument("--remote", default="origin")
    parser.add_argument("--state", type=Path, help="use a local JSON ledger for looking, without a network")
    parser.add_argument("--source", type=Path, help="check landmarks against the source snapshot")
    parser.add_argument("--from", dest="source_ref", help="init: commit the shared branches start from")
    parser.add_argument("--limit", type=int, help="maximum assignments to display")
    parser.add_argument("--agent", help="your own fixed name, the same in every command")
    parser.add_argument("--reviewer", help="the reviewer's own fixed name")
    parser.add_argument("--writes", help="exact files or folders you will change, separated by commas")
    parser.add_argument("--hours", type=float, default=12, help="how long the claim lasts without a renew")
    parser.add_argument("--commit")
    parser.add_argument("--evidence", help="path or link of the evidence record")
    parser.add_argument("--open", help="the exact people, hardware or money check that is still missing")
    parser.add_argument("--missed", help="a target that was really tried and not reached, with the best result. For the owner to decide")
    parser.add_argument("--second", help="a second independent reviewer, needed with --missed")
    parser.add_argument("--decision", help="close: the project owner's own words on a missed target, and where they were written")
    parser.add_argument("--reason")
    parser.add_argument("--against", help="verify: a commit whose plan must still be fully present")
    args = parser.parse_args()
    needs_id = args.action == "show" or args.action in working[1:]
    if needs_id != bool(args.id):
        parser.error(f"{args.action} {'needs a' if needs_id else 'takes no'} work order ID")
    if args.limit is not None and (args.limit < 1 or args.action not in ("ready", "batch")):
        parser.error("use a positive limit with ready or batch")
    plan = read(ROOT / "plan.json")
    jobs = check_plan(plan, args.source)
    ledger = Ledger(args.repo, args.remote)
    if args.against:
        require(args.action == "verify", "--against goes with verify")
        top = Path(git(args.repo, "rev-parse", "--show-toplevel").stdout.strip()).resolve()
        where = (ROOT / "plan.json").relative_to(top).as_posix()
        found = git(args.repo, "show", f"{args.against}:{where}", ok=False)
        if found.returncode:
            print(f"No older plan at {args.against}. Nothing to compare.")
        else:
            check_kept(plan, parse(found.stdout))
            check_rules(args.repo, args.against, top)
            print(f"Nothing was dropped or reworded since {args.against}.")
    if args.action == "init":
        return init(ledger, args)
    if args.action in working:
        return act(args, plan, jobs, ledger)
    where = "an empty preview"
    state = EMPTY
    if args.state:
        state, where = read(args.state), str(args.state)
    elif args.action != "external" and not git(args.repo, "rev-parse", "--git-dir", ok=False).returncode:
        try:
            head, found = ledger.load()
            if head:
                state, where = found, f"{LEDGER} at {head[:12]}"
        except ValueError as exc:
            require(args.action in ("verify", "show"), str(exc))
    state, done, _ = check_state(state, jobs)
    if args.action == "show":
        require(args.id in jobs, "unknown work order")
        print(describe(jobs, args.id, done))
        table = next((t for t in TABLES if args.id in state[t]), None)
        print(f"  state        {table or 'not started'}\n")
        print((ROOT / "work" / (args.id + ".md")).read_text(encoding="utf-8"))
    elif args.action == "verify":
        print(f'Valid plan with {len(jobs)} work orders, {len(plan["gates"])} gates and {len(plan["inherited"])} inherited tickets.')
        print(f'{sum(len(rows) for rows in plan["coverage"].values())} source items traced, none left over.')
        print(f'{len(state["accepted"])} accepted, {len(state["review"])} in review, {len(state["active"])} active in {where}. Review evidence separately.')
    elif args.action == "status":
        print(f"Ledger: {where}")
        status(plan, jobs, state)
    elif args.action == "external":
        external(jobs, state)
    else:
        ids = pick(jobs, state, args.action == "batch", args.limit)
        for name in ids:
            job = jobs[name]
            mark = "  needs outside help to finish" if job.get("external") else ""
            print(f'{name}  {job["title"]}  [{", ".join(job["locks"])}]  from {base_branch(jobs, name, done)}{mark}')
        if not ids:
            print("No dispatchable orders in this state.")


if __name__ == "__main__":
    try:
        main()
    except BrokenPipeError:  # the reader stopped early, as in: swarm.py status | head
        sys.stdout = None
    except (KeyError, ValueError, TypeError, OSError) as exc:
        print(f"Cannot continue: {exc}", file=sys.stderr)
        sys.exit(2)
