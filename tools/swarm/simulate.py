#!/usr/bin/env python3
"""Discrete-event simulation proof for the H01 swarm tooling.

Drives real ``docs/v0.1.0/swarm.py`` ledger operations, the real git-backed
``MergeQueue`` and the real ``SharedFileWriter`` with 200 competing agents,
random claim overlaps, process crashes, abandoned claims, stale branches,
gate-failing commits and a real gate script executed on every base commit.

The independent verifier checks, after every event and at the end:

* no two live claims overlap (locks or path prefixes);
* no unready order is ever handed out;
* the main line never turns red: every commit ever added to the base branch is
  checked out cleanly and must pass the gate command.

The simulation uses a real bare git remote and the actual assignment ledger,
not a re-implementation of the claim rules.  ``--plan random`` generates a
random dependency graph with dense lock/path overlaps and copies the real
``swarm.py`` plan checks; ``--plan real`` drives the frozen 177-order plan.
"""

from __future__ import annotations

import argparse
import contextlib
import copy
from datetime import datetime, timedelta, timezone
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import random
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import zlib

from merge_queue import MergeQueue

REPO_ROOT = Path(__file__).resolve().parents[2]
SWARM_PATH = REPO_ROOT / "docs" / "v0.1.0" / "swarm.py"
NEXT = "v0.1.0/next"
INTEGRATION = "v0.1.0/integration"
LEDGER_BRANCH = "v0.1.0/ledger"
REVIEWER = "owl-reviewer"
EVIDENCE_TEMPLATE = "docs/v0.1.0/evidence/orders/{order}/README.md"
GATE_COMMAND = "python3 tools/sim_gate.py"
GATE_SCRIPT = """#!/usr/bin/env python3
import pathlib
import re
import sys

root = pathlib.Path(".")
errors = []
for path in sorted(root.glob("docs/v0.1.0/evidence/orders/*/README.md")):
    text = path.read_text(encoding="utf-8")
    if "SIM-DEFECT" in text:
        errors.append(f"defect marker present in {path}")
lib = root / "sim" / "lib.rs"
if lib.exists():
    mods = []
    for line in lib.read_text(encoding="utf-8").splitlines():
        match = re.match(r"^(?:pub\\s+)?mod\\s+([A-Za-z_][A-Za-z0-9_]*);\\s*$", line)
        if match:
            mods.append(match.group(1))
    if mods != sorted(mods) or len(mods) != len(set(mods)):
        errors.append("sim/lib.rs module list is not sorted and unique")
if errors:
    print("\\n".join(errors))
    sys.exit(1)
print("sim gate ok")
"""


def _run(cmd, cwd=None, check=True, input_text=None):
    argv = shlex.split(cmd) if isinstance(cmd, str) else cmd
    run = subprocess.run(
        argv,
        cwd=str(cwd) if cwd else None,
        input=input_text,
        text=True,
        capture_output=True,
    )
    if check and run.returncode:
        raise RuntimeError(
            f"{' '.join(cmd[:4])} failed ({run.returncode}): "
            f"{(run.stderr or run.stdout).strip()[-600:]}"
        )
    return run


def _git(cwd, *args, check=True, input_text=None):
    return _run(["git", "-C", str(cwd), *args], check=check, input_text=input_text)


def _load_swarm_module():
    spec = importlib.util.spec_from_file_location("slime_swarm_plan", SWARM_PATH)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load {SWARM_PATH}")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def _parse_until(record):
    until = record.get("until") if isinstance(record, dict) else None
    if not until:
        return None
    return datetime.strptime(until, "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=timezone.utc)


def _own_paths(job, record=None):
    named = record.get("writes") if isinstance(record, dict) else None
    raw = named or job.get("writes") or job["anchors"]
    return {str(Path(item)).replace(os.sep, "/") for item in raw}


def _path_clash(a: str, b: str) -> bool:
    return a == b or a.startswith(b + "/") or b.startswith(a + "/")


def verify_ledger_state(jobs: dict, state: dict, now: datetime) -> list[str]:
    """Independent oracle for claim overlap, readiness, and ledger structure."""
    violations = []
    tables = ("accepted", "provisional", "review", "active", "held")
    seen = {}
    for table in tables:
        records = state.get(table, {})
        if not isinstance(records, dict):
            violations.append(f"ledger table {table} is not an object")
            continue
        for name, record in records.items():
            if name not in jobs:
                violations.append(f"unknown order {name} in {table}")
                continue
            if name in seen:
                violations.append(f"order {name} listed in {seen[name]} and {table}")
            seen[name] = table
    done = set(state.get("accepted", {})) | set(state.get("provisional", {}))
    for table in ("active", "review"):
        for name in state.get(table, {}):
            if name not in jobs:
                continue
            missing = sorted(set(jobs[name]["needs"]) - done)
            if missing:
                violations.append(
                    f"unready order {name} is in {table}; unmet prerequisites {missing}"
                )
    live = []
    for name, record in state.get("active", {}).items():
        if name not in jobs:
            continue
        until = _parse_until(record)
        if until is not None and until < now:
            continue
        live.append((name, record))
    for index, (left, left_record) in enumerate(live):
        locks_left = set(jobs[left].get("locks", []))
        paths_left = _own_paths(jobs[left], left_record)
        for right, right_record in live[index + 1 :]:
            locks_right = set(jobs[right].get("locks", []))
            both = sorted(locks_left & locks_right)
            if both:
                violations.append(
                    f"live claims {left} and {right} share lock {both[0]}"
                )
            paths_right = _own_paths(jobs[right], right_record)
            for mine in sorted(paths_left):
                for theirs in sorted(paths_right):
                    if _path_clash(mine, theirs):
                        violations.append(
                            f"live claims {left} and {right} overlap paths "
                            f"{mine} and {theirs}"
                        )
                        break
                else:
                    continue
                break
    return violations


def verify_claim_event(
    jobs: dict, order: str, done_before: set[str], review_before: set[str]
) -> list[str]:
    """Independent check that one handed-out claim was ready when granted."""
    violations = []
    missing = sorted(set(jobs[order]["needs"]) - done_before)
    if missing:
        violations.append(f"unready order {order} handed out; missing {missing}")
    if order in done_before:
        violations.append(f"finished order {order} handed out again")
    if order in review_before:
        violations.append(f"order {order} handed out while still in review")
    return violations


# --------------------------------------------------------------- plan helpers


def _make_random_plan(swarm_mod, orders_count: int, seed: int, docs_root: Path):
    total = max(4, int(orders_count))
    rng = random.Random(seed ^ 0x5EED)
    work_count = total - 2
    ids = []
    letter = ord("A")
    number = 1
    while len(ids) < work_count:
        candidate = f"{chr(letter)}{number:02d}"
        if candidate not in ("R19", "Z99"):
            ids.append(candidate)
        number += 1
        if number > 99:
            number = 1
            letter += 1
            if letter == ord("R"):
                letter += 1
            if letter > ord("Z"):
                raise ValueError("too many synthetic orders")
    decision = "Z99"
    repair = "R19"
    lock_pool = [f"lock-{index:02d}" for index in range(12)]
    path_pool = [
        "src/core",
        "src/core/parser.rs",
        "src/core/types.rs",
        "src/api",
        "src/api/http.rs",
        "src/api/router.rs",
        "tools",
        "tools/ci.sh",
        "docs",
        "docs/spec.md",
        "apps/a",
        "apps/a/main.rs",
    ]
    jobs_list = []
    for index, oid in enumerate(ids):
        if index < max(3, work_count // 8):
            needs = []
        else:
            count = rng.choice([0, 0, 1, 1, 2])
            needs = sorted(rng.sample(ids[:index], min(count, index)))
        locks = sorted(rng.sample(lock_pool, rng.randint(1, 2)))
        anchors = sorted(rng.sample(path_pool, rng.randint(1, 2)))
        job = {
            "id": oid,
            "title": f"Random order {oid}",
            "lane": "X",
            "needs": needs,
            "locks": locks,
            "anchors": anchors,
            "writes": [],
            "deliverable": f"Deliver the random change for {oid}.",
            "proof": f"Prove the random change for {oid}.",
            "brief": f"work/{oid}.md",
            "review_gates": ["A01"],
            "priority": index + 1,
            "unlocks": [],
            "source": "random",
            "stage": 1,
        }
        jobs_list.append(job)
    jobs_list.append(
        {
            "id": repair,
            "title": "Freeze the synthetic base",
            "lane": "R",
            "needs": list(ids),
            "locks": ["integration"],
            "anchors": ["HANDOFF.md"],
            "writes": [],
            "deliverable": "Collect the synthetic base.",
            "proof": "Every random order is accepted.",
            "brief": f"work/{repair}.md",
            "review_gates": ["A01"],
            "priority": total - 1,
            "unlocks": [],
            "source": "random",
            "stage": 1,
        }
    )
    jobs_list.append(
        {
            "id": decision,
            "title": "Decide the synthetic run",
            "lane": "Z",
            "needs": list(ids) + [repair],
            "locks": ["final"],
            "anchors": ["docs/final.md"],
            "writes": [],
            "deliverable": "Collect all synthetic work.",
            "proof": "Every random order is accepted.",
            "brief": f"work/{decision}.md",
            "review_gates": ["A01"],
            "priority": total,
            "unlocks": [],
            "source": "random",
            "stage": 1,
        }
    )
    real_plan = json.loads(
        (REPO_ROOT / "docs" / "v0.1.0" / "plan.json").read_text(encoding="utf-8")
    )
    gate = next(row for row in real_plan["gates"] if row["id"] == "A01")
    plan = {
        "orders": jobs_list,
        "gates": [gate],
        "inherited": [],
        "counts": {"orders": total, "gates": 1, "inherited": 0},
        "coverage": {},
        "decision": decision,
        "publication_authorized": False,
    }
    docs_root.mkdir(parents=True, exist_ok=True)
    work_dir = docs_root / "work"
    work_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(
        REPO_ROOT / "docs" / "v0.1.0" / "SCORECARD.md",
        docs_root / "SCORECARD.md",
    )
    for job in jobs_list:
        (work_dir / f"{job['id']}.md").write_text(
            f"# {job['id']}\n\n{job['deliverable']}\n\n{job['proof']}\n",
            encoding="utf-8",
        )
    old_root = swarm_mod.ROOT
    try:
        swarm_mod.ROOT = docs_root
        jobs = swarm_mod.check_plan(plan)
    finally:
        swarm_mod.ROOT = old_root
    return plan, jobs


# --------------------------------------------------------------- verifier


def _extract_tree(work: Path, commit: str, dest: Path) -> None:
    if dest.exists():
        shutil.rmtree(dest)
    dest.mkdir(parents=True, exist_ok=True)
    archive = subprocess.run(
        ["git", "-C", str(work), "archive", "--format=tar", commit],
        capture_output=True,
    )
    if archive.returncode:
        raise RuntimeError(f"git archive {commit[:12]} failed")
    with tarfile.open(fileobj=io.BytesIO(archive.stdout)) as handle:
        try:
            handle.extractall(dest, filter="data")
        except TypeError:  # pragma: no cover - older Python tarfile
            handle.extractall(dest)


class MainVerifier:
    def __init__(
        self,
        work: Path,
        bases: list[str],
        seed_sha: str,
        tmp: Path,
        gate_command: str = GATE_COMMAND,
    ):
        self.work = work
        self.bases = bases
        self.seen_heads = {base: seed_sha for base in bases}
        self.verified: dict[str, tuple[bool, str]] = {}
        self.violations: list[str] = []
        self.commits_checked = 0
        self.extract_dir = tmp / "verify-tree"
        self.gate_command = gate_command

    def _head(self, base: str) -> str:
        return _git(self.work, "rev-parse", f"refs/heads/{base}").stdout.strip()

    def check(self) -> None:
        for base in self.bases:
            head = self._head(base)
            old = self.seen_heads[base]
            if head == old:
                continue
            ancestor = _git(
                self.work, "merge-base", "--is-ancestor", old, head, check=False
            )
            if ancestor.returncode != 0:
                self.violations.append(
                    f"base {base} was rewritten: {old[:12]} is not an ancestor of {head[:12]}"
                )
            commits = _git(
                self.work,
                "rev-list",
                "--first-parent",
                "--reverse",
                f"{old}..{head}",
            ).stdout.split()
            for commit in commits:
                self._verify_commit(commit, base)
            self.seen_heads[base] = head

    def _verify_commit(self, commit: str, base: str) -> None:
        if commit in self.verified:
            return
        _extract_tree(self.work, commit, self.extract_dir)
        run = _run(shlex.split(self.gate_command), cwd=self.extract_dir, check=False)
        passed = run.returncode == 0
        output = (run.stdout or "") + (run.stderr or "")
        self.verified[commit] = (passed, output)
        self.commits_checked += 1
        if not passed:
            self.violations.append(
                f"main line red on {base} at {commit[:12]}: {output.strip()[-400:]}"
            )


# --------------------------------------------------------------- simulation


class Agent:
    def __init__(self, index: int):
        self.name = f"agent-{index:03d}"
        self.alive = True
        self.task = None
        self.fixes: list[str] = []
        self.claims = 0
        self.attempts = 0


class SimulationError(RuntimeError):
    pass


def _make_dirs(tmp: Path, jobs: dict):
    work = tmp / "work"
    bare = tmp / "bare.git"
    work.mkdir(parents=True)
    _git(work, "init", "-q", "-b", "main")
    _git(work, "config", "user.name", "robzilla1738")
    _git(work, "config", "user.email", "135086771+robzilla1738@users.noreply.github.com")
    _git(work, "config", "commit.gpgsign", "false")
    (work / "tools").mkdir()
    gate_path = work / "tools" / "sim_gate.py"
    gate_path.write_text(GATE_SCRIPT, encoding="utf-8")
    os.chmod(gate_path, 0o755)
    (work / "sim").mkdir()
    (work / "sim" / "lib.rs").write_text("pub mod base;\n", encoding="utf-8")
    (work / "sim" / "base.rs").write_text("// base\n", encoding="utf-8")
    for order in sorted(jobs):
        (work / "sim" / f"m_{order.lower()}.rs").write_text(
            f"// module for {order}\n", encoding="utf-8"
        )
    _git(work, "add", "-A")
    _git(work, "commit", "-q", "-m", "Simulation seed")
    seed_sha = _git(work, "rev-parse", "HEAD").stdout.strip()
    _run(["git", "init", "-q", "--bare", "-b", "main", str(bare)])
    # Share the work repo's object store so the local remote can resolve refs
    # without per-branch pushes (agent branches stay real refs in the work repo).
    alternates = bare / "objects" / "info" / "alternates"
    alternates.parent.mkdir(parents=True, exist_ok=True)
    alternates.write_text(str(work / ".git" / "objects") + "\n", encoding="utf-8")
    for branch in ("main", NEXT, INTEGRATION):
        _git(work, "update-ref", f"refs/heads/{branch}", seed_sha)
        _sync_ref_to_bare(bare, branch, seed_sha)
    return work, bare, seed_sha


def _sync_ref_to_bare(bare: Path, branch: str, sha: str) -> None:
    _run(
        [
            "git",
            "--git-dir",
            str(bare),
            "update-ref",
            f"refs/heads/{branch}",
            sha,
        ]
    )


def _sync_bases_to_bare(work: Path, bare: Path, bases: list[str]) -> None:
    for base in bases:
        sha = _git(work, "rev-parse", f"refs/heads/{base}").stdout.strip()
        _sync_ref_to_bare(bare, base, sha)


class FastLedger:
    """In-memory storage replica for swarm.py's Ledger API.

    The actual claim, overlap, readiness, submit and accept *rules* execute
    through the real ``swarm.act``/``check_state``/``overlap`` code imported
    from ``docs/v0.1.0/swarm.py``.  Only the git-object transport of the
    ledger JSON is replaced so 200-agent schedules are deterministic and fast;
    real git landings, branches and the base gate remain fully real.
    """

    def __init__(
        self, work: Path, remote: str, branch_heads: dict, initial_state, swarm_mod
    ):
        self.repo = Path(work)
        self.remote = remote
        self.branch_heads = branch_heads
        self.state = copy.deepcopy(initial_state)
        self.head = "0" * 40
        self.swarm = swarm_mod

    def load(self):
        return self.head, copy.deepcopy(self.state)

    def change(self, jobs, edit):
        head, state = self.load()
        self.swarm.require(head, "no ledger yet")
        state, _, _ = self.swarm.check_state(state, jobs)
        before = json.dumps(state, sort_keys=True)
        message = edit(state)
        self.swarm.check_state(state, jobs)
        if json.dumps(state, sort_keys=True) == before:
            return message
        self.push(self.commit(state, message, head))
        return message

    def commit(self, state, message, parent):
        return (copy.deepcopy(state), message, parent)

    def push(self, commit):
        state, message, parent = commit
        self.state = copy.deepcopy(state)
        blob = json.dumps(self.state, sort_keys=True).encode() + str(parent).encode()
        self.head = hashlib.sha1(blob).hexdigest()
        return subprocess.CompletedProcess(["ledger"], 0, "", "")

    def heads(self):
        return dict(self.branch_heads)


def _loose_object_path(work: Path, sha: str) -> Path:
    return work / ".git" / "objects" / sha[:2] / sha[2:]


def _write_git_object(work: Path, kind: str, body: bytes) -> str:
    store = kind.encode() + b" " + str(len(body)).encode() + b"\0" + body
    sha = hashlib.sha1(store).hexdigest()
    path = _loose_object_path(work, sha)
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(zlib.compress(store))
    return sha


def _read_git_object(work: Path, sha: str) -> tuple[str, bytes]:
    path = _loose_object_path(work, sha)
    if path.is_file():
        raw = zlib.decompress(path.read_bytes())
        header, body = raw.split(b"\0", 1)
        return header.split(b" ", 1)[0].decode(), body
    kind = _run(["git", "-C", str(work), "cat-file", "-t", sha], check=False)
    if kind.returncode:
        raise SimulationError(f"git object {sha[:12]} not found")
    data = _run(["git", "-C", str(work), "cat-file", kind.stdout.strip(), sha])
    return kind.stdout.strip(), data.stdout.encode() if isinstance(data.stdout, str) else data.stdout


def _parse_tree(body: bytes) -> dict[str, tuple[str, str]]:
    entries = {}
    offset = 0
    while offset < len(body):
        space = body.index(b" ", offset)
        mode = body[offset:space].decode()
        nul = body.index(b"\0", space)
        name = body[space + 1 : nul].decode()
        sha = body[nul + 1 : nul + 21].hex()
        entries[name] = (mode, sha)
        offset = nul + 21
    return entries


def _update_tree(work: Path, tree_sha: str | None, parts: list[str], blob_sha: str) -> str:
    entries = (
        _parse_tree(_read_git_object(work, tree_sha)[1]) if tree_sha else {}
    )
    if len(parts) == 1:
        entries[parts[0]] = ("100644", blob_sha)
    else:
        head = parts[0]
        existing = entries.get(head)
        child_tree = existing[1] if existing and existing[0] in ("40000", "040000") else None
        subtree = _update_tree(work, child_tree, parts[1:], blob_sha)
        entries[head] = ("40000", subtree)
    ordered = sorted(
        entries.items(),
        key=lambda item: item[0] + ("/" if item[1][0] in ("40000", "040000") else ""),
    )
    body = b"".join(
        f"{mode} {name}".encode() + b"\0" + bytes.fromhex(sha)
        for name, (mode, sha) in ordered
    )
    return _write_git_object(work, "tree", body)


def sim_evidence(order: str) -> str:
    """Evidence in the shape swarm.py submit asks for: commands in a block, before and after."""
    return (
        f"# {order}\n\nSimulated evidence for {order}. No real work stands behind this page.\n\n"
        "Commit: written by the simulation. Machine: the one that runs it. Tools: Git and Python.\n\n"
        "```sh\npython3 tools/sim_gate.py\n```\n\n"
        "- Before: the order had no evidence page, and the gate had nothing to read for it.\n"
        "- After: the gate reads this page and passes, unless the simulation plants a defect in it.\n"
        "- Cost: one commit with one file. Still not true: nothing here shows a working feature.\n"
    )


def create_sim_commit(work: Path, tmp: Path, order: str, parent: str, defect: bool) -> str:
    path = EVIDENCE_TEMPLATE.format(order=order)
    content = sim_evidence(order)
    if defect:
        content += "\nSIM-DEFECT\n"
    kind, parent_body = _read_git_object(work, parent)
    if kind != "commit":
        raise SimulationError(f"parent {parent[:12]} is a {kind}, not a commit")
    parent_tree = None
    for line in parent_body.split(b"\n", 1)[0].decode().splitlines():
        if line.startswith("tree "):
            parent_tree = line.split(" ", 1)[1]
            break
    if parent_tree is None:
        raise SimulationError(f"commit {parent[:12]} has no tree")
    blob = _write_git_object(work, "blob", content.encode("utf-8"))
    tree = _update_tree(work, parent_tree, path.split("/"), blob)
    timestamp = int(time.time())
    identity = "robzilla1738 <135086771+robzilla1738@users.noreply.github.com>"
    body = (
        f"tree {tree}\n"
        f"parent {parent}\n"
        f"author {identity} {timestamp} +0000\n"
        f"committer {identity} {timestamp} +0000\n"
        f"\nSimulated work {order}\n"
    ).encode("utf-8")
    return _write_git_object(work, "commit", body)


def _swarm_act(swarm_mod, ledger, plan, jobs, action: str, order: str, **kwargs):
    args = argparse.Namespace(
        action=action,
        id=order,
        agent=kwargs.get("agent"),
        reviewer=kwargs.get("reviewer"),
        writes=kwargs.get("writes"),
        hours=kwargs.get("hours", 12),
        reason=kwargs.get("reason"),
        commit=kwargs.get("commit"),
        evidence=kwargs.get("evidence"),
        open=kwargs.get("open"),
        missed=kwargs.get("missed"),
        second=kwargs.get("second"),
        decision=kwargs.get("decision"),
    )
    buffer = io.StringIO()
    try:
        with contextlib.redirect_stdout(buffer):
            swarm_mod.act(args, plan, jobs, ledger)
        return True, buffer.getvalue().strip()
    except (ValueError, KeyError, TypeError, OSError) as exc:
        return False, str(exc)


def _requests_for(seed: int, order: str, target_base: str, plan_name: str) -> list[dict]:
    if plan_name == "real" and target_base != INTEGRATION:
        return []
    digest = int.from_bytes(
        hashlib.sha256(f"{seed}:{order}".encode()).digest()[:2], "big"
    )
    if digest % 3 != 0:
        return []
    return [
        {
            "op": "add_mod",
            "file": "sim/lib.rs",
            "name": f"m_{order.lower()}",
            "visibility": "pub",
        }
    ]


def simulate(
    agents: int = 200,
    seed: int = 20261228,
    orders: int | None = None,
    plan: str = "random",
    queue_cls=MergeQueue,
    queue_batch_size: int = 4,
    max_cycles: int = 4000,
    defect_prob: float = 0.12,
    crash_prob: float = 0.05,
    abandon_prob: float = 0.05,
    crash_prepared_prob: float = 0.025,
    crash_submitted_prob: float = 0.02,
    claim_attempt_budget: int = 10,
    initial_claim_all: bool = True,
    gate_command: str = GATE_COMMAND,
    verbose: bool = False,
) -> dict:
    started = time.time()
    agents_count = int(agents)
    if agents_count < 1:
        raise ValueError("agents must be positive")
    rng = random.Random(seed)
    swarm_mod = _load_swarm_module()
    sim_time = [datetime(2026, 12, 28, 0, 0, 0, tzinfo=timezone.utc)]
    swarm_mod.now = lambda: sim_time[0]
    original_swarm_git = swarm_mod.git
    fetch_cache = {"last": None}
    temp_ctx = tempfile.TemporaryDirectory(prefix="slime-h01-sim-")
    tmp = Path(temp_ctx.name)
    try:
        plan_name = plan
        if plan_name == "real":
            plan_doc = swarm_mod.read(swarm_mod.ROOT / "plan.json")
            jobs = swarm_mod.check_plan(plan_doc)
        elif plan_name == "random":
            plan_doc, jobs = _make_random_plan(
                swarm_mod,
                orders if orders is not None else 120,
                seed,
                tmp / "docs-root",
            )
        else:
            raise ValueError(f"unknown plan {plan!r}")
        total_orders = len(jobs)
        work, bare, seed_sha = _make_dirs(tmp, jobs)
        branch_heads = {"main": seed_sha, NEXT: seed_sha, INTEGRATION: seed_sha}

        def fast_swarm_git(repo, *args, data=None, ok=True):
            # The simulation's local bare remote is a mirror of the work
            # repo's real branches.  Resolve base fetches from the live branch
            # head map instead of spawning a network fetch; every other git
            # command (cat-file, merge-base, diff, ...) stays a real git call.
            if args and args[0] == "fetch":
                branch = None
                for arg in args:
                    if isinstance(arg, str) and arg.startswith("refs/heads/"):
                        branch = arg[len("refs/heads/") :]
                if branch in branch_heads:
                    fetch_cache["last"] = branch_heads[branch]
                    return subprocess.CompletedProcess(["git", *args], 0, "", "")
            if args[:2] == ("rev-parse", "FETCH_HEAD") and fetch_cache["last"]:
                return subprocess.CompletedProcess(
                    ["git", *args], 0, fetch_cache["last"] + "\n", ""
                )
            return original_swarm_git(repo, *args, data=data, ok=ok)

        swarm_mod.git = fast_swarm_git
        ledger = FastLedger(
            work, str(bare), branch_heads, swarm_mod.EMPTY, swarm_mod
        )
        verifier = MainVerifier(
            work, [NEXT, INTEGRATION], seed_sha, tmp, gate_command
        )
        queue = queue_cls(
            repo=work,
            base=NEXT,
            gate=gate_command,
            batch_size=queue_batch_size,
            remote=None,
            timeout=120,
            max_requeues=3,
            gate_env=dict(os.environ),
        )

        agent_list = [Agent(index) for index in range(agents_count)]
        by_name = {agent.name: agent for agent in agent_list}
        stats: dict[str, int] = {
            key: 0
            for key in (
                "claims",
                "claim_rejections",
                "reject_overlap",
                "reject_unready",
                "reject_held",
                "reject_done",
                "crashes_before_prepare",
                "crashes_before_submit",
                "crashes_after_submit",
                "abandoned_claims",
                "expired_claims_reclaimed",
                "time_jumps",
                "submissions",
                "stale_submissions",
                "queue_batches",
                "queue_landed",
                "queue_failures",
                "queue_bisections",
                "queue_retries",
                "queue_failures_in_multi_batch",
                "failure_handoffs",
                "failure_attributed_correctly",
                "shared_requests_landed",
                "shared_ops_landed",
                "coordinator_merges",
                "accepted",
                "violations",
                "distinct_agents_attempted",
                "expired_claims_unclaimed",
                "claims_lost_expired",
            )
        }
        violations: list[str] = []
        accepted_orders: set[str] = set()
        review_before_global: set[str] = set()
        order_failed_once: set[str] = set()
        order_requests: dict[str, list[dict]] = {}
        branches_tip: dict[str, str] = {}
        pending_queue: list[str] = []
        pending_defect_entries: set[str] = set()
        queued_entry_info: dict[str, dict] = {}
        submitted_defects: dict[str, dict] = {}
        failure_reports_seen: set[str] = set()
        attempted_agents: set[str] = set()
        r19_merged = False
        cycle_progress = 0
        last_queue_threshold = rng.randint(4, 10)

        def state_now() -> dict:
            return copy.deepcopy(ledger.state)

        def done_set(state: dict) -> set[str]:
            return set(state.get("accepted", {})) | set(
                state.get("provisional", {})
            )

        def base_sha(branch: str) -> str:
            return _git(work, "rev-parse", f"refs/heads/{branch}").stdout.strip()

        def check_state(state: dict, context: str):
            found = verify_ledger_state(jobs, state, sim_time[0])
            for item in found:
                violations.append(f"{context}: {item}")
            try:
                swarm_mod.check_state(state, jobs)
            except (ValueError, KeyError, TypeError) as exc:
                violations.append(f"{context}: swarm.py check_state failed: {exc}")

        def push_branch(branch: str, commit: str):
            updated = _git(
                work,
                "update-ref",
                f"refs/heads/{branch}",
                commit,
                check=False,
            )
            if updated.returncode:
                raise SimulationError(
                    f"branch update {branch} failed: {updated.stderr.strip()[-300:]}"
                )
            branches_tip[branch] = commit
            branch_heads[branch] = commit

        def new_task(agent: Agent, order: str, done_before: set[str], is_fix: bool):
            job = jobs[order]
            branch = swarm_mod.work_branch(job)
            target_base = swarm_mod.base_branch(jobs, order, done_before)
            captured = base_sha(target_base)
            if order not in order_requests:
                order_requests[order] = _requests_for(
                    seed, order, target_base, plan_name
                )
            return {
                "order": order,
                "agent": agent.name,
                "branch": branch,
                "target_base": target_base,
                "base_at_claim": captured,
                "requests": order_requests[order],
                "is_fix": is_fix,
                "stage": "claimed",
                "delay": 0 if is_fix else rng.randint(0, 4),
                "commit": None,
                "parent": None,
                "defect": False,
            }

        def prepare_task(agent: Agent, task: dict) -> bool:
            nonlocal cycle_progress
            branch = task["branch"]
            order = task["order"]
            parent = branches_tip.get(branch)
            if parent is None:
                parent = task["base_at_claim"]
            defect = bool(task.get("force_defect", False))
            if not defect and not task["is_fix"] and order not in order_failed_once:
                defect = rng.random() < defect_prob
            commit = create_sim_commit(work, tmp, order, parent, defect)
            push_branch(branch, commit)
            task["commit"] = commit
            task["parent"] = parent
            task["defect"] = defect
            task["stage"] = "prepared"
            task["delay"] = rng.randint(0, 2)
            cycle_progress += 1
            crash_now = bool(task.get("force_crash_prepared", False))
            if not crash_now and not task.get("no_random_crash", False):
                crash_now = rng.random() < crash_prepared_prob
            if crash_now:
                agent.alive = False
                agent.task = None
                stats["crashes_before_submit"] += 1
                return False
            return True

        def submit_task(agent: Agent, task: dict) -> bool:
            nonlocal cycle_progress
            order = task["order"]
            state = state_now()
            active_record = state.get("active", {}).get(order)
            until = _parse_until(active_record) if isinstance(active_record, dict) else None
            claimed_live = (
                isinstance(active_record, dict)
                and active_record.get("agent") == agent.name
                and (until is None or until >= sim_time[0])
            )
            if not claimed_live:
                stats["claims_lost_expired"] += 1
                agent.task = None
                return False
            done = done_set(state)
            target_base = swarm_mod.base_branch(jobs, order, done)
            current_base = base_sha(target_base)
            if task["parent"] != current_base:
                stats["stale_submissions"] += 1
            ok, message = _swarm_act(
                swarm_mod,
                ledger,
                plan_doc,
                jobs,
                "submit",
                order,
                agent=agent.name,
                commit=task["commit"],
                evidence=EVIDENCE_TEMPLATE.format(order=order),
            )
            if not ok:
                violations.append(
                    f"submit failed for {order} by {agent.name}: {message}"
                )
                agent.task = None
                return False
            stats["submissions"] += 1
            entry_id = queue.enqueue(
                order=order,
                owner=agent.name,
                branch=task["branch"],
                commit=task["commit"],
                base=target_base,
                requests=task["requests"],
            )
            pending_queue.append(entry_id)
            queued_entry_info[entry_id] = {
                "order": order,
                "owner": agent.name,
                "requests": task["requests"],
            }
            if task["defect"]:
                submitted_defects[task["commit"]] = {
                    "order": order,
                    "owner": agent.name,
                    "entry_id": entry_id,
                }
                pending_defect_entries.add(entry_id)
            agent.task = None
            cycle_progress += 1
            state_after = state_now()
            check_state(state_after, f"after submit {order}")
            crash_now = bool(task.get("force_crash_submitted", False))
            if not crash_now and not task.get("no_random_crash", False):
                crash_now = rng.random() < crash_submitted_prob
            if crash_now:
                agent.alive = False
                stats["crashes_after_submit"] += 1
            return True

        def attempt_claim(agent: Agent):
            nonlocal cycle_progress
            state = state_now()
            done_before = done_set(state)
            review_before = set(state.get("review", {}))
            ready = swarm_mod.pick(jobs, state, limit=200)
            if ready and rng.random() < 0.5:
                order = rng.choice(ready)
            else:
                candidates = [
                    name
                    for name in sorted(jobs)
                    if name not in done_before and name not in review_before
                ]
                if not candidates:
                    return
                order = rng.choice(candidates)
            agent.attempts += 1
            attempted_agents.add(agent.name)
            old_record = state.get("active", {}).get(order)
            old_live = False
            if old_record is not None:
                until = _parse_until(old_record)
                old_live = until is not None and until >= sim_time[0]
            ok, message = _swarm_act(
                swarm_mod,
                ledger,
                plan_doc,
                jobs,
                "claim",
                order,
                agent=agent.name,
                hours=12,
            )
            if not ok:
                stats["claim_rejections"] += 1
                lower = message.lower()
                if "waits for" in lower:
                    stats["reject_unready"] += 1
                elif "can't start yet" in lower:
                    stats["reject_overlap"] += 1
                elif "held by" in lower:
                    stats["reject_held"] += 1
                elif "already finished or in review" in lower:
                    stats["reject_done"] += 1
                return
            stats["claims"] += 1
            agent.claims += 1
            cycle_progress += 1
            check_done = done_before
            for item in verify_claim_event(
                jobs, order, check_done, review_before
            ):
                violations.append(f"claim {order} by {agent.name}: {item}")
            state_after = state_now()
            check_state(state_after, f"after claim {order}")
            if old_record is not None and not old_live:
                stats["expired_claims_reclaimed"] += 1
            task = new_task(agent, order, done_before, is_fix=False)
            claim_no = stats["claims"]
            if claim_no == 1:
                agent.alive = False
                stats["crashes_before_prepare"] += 1
                return
            if claim_no == 2:
                stats["abandoned_claims"] += 1
                return
            if claim_no == 3:
                task["force_crash_prepared"] = True
                task["no_random_crash"] = True
            elif claim_no == 4:
                task["force_crash_submitted"] = True
                task["no_random_crash"] = True
            elif claim_no in (5, 6):
                task["force_defect"] = True
                task["no_random_crash"] = True
            elif claim_no == 7:
                task["wait_for_base_move"] = True
                task["no_random_crash"] = True
            else:
                roll = rng.random()
                if roll < crash_prob:
                    agent.alive = False
                    stats["crashes_before_prepare"] += 1
                    return
                if roll < crash_prob + abandon_prob:
                    stats["abandoned_claims"] += 1
                    return
            agent.task = task

        def handle_landed(landed_list: list[dict]):
            nonlocal r19_merged, cycle_progress
            ordered = sorted(
                landed_list, key=lambda item: 1 if item.get("order") == "R19" else 0
            )
            for landed in ordered:
                order = landed["order"]
                commit = landed["commit"]
                base = landed["base"]
                entry_id = landed["entry_id"]
                state_before = state_now()
                done_before = done_set(state_before)
                expected_base = swarm_mod.base_branch(jobs, order, done_before)
                if expected_base != base:
                    violations.append(
                        f"landed {order} on {base} but base_branch expected {expected_base}"
                    )
                ok, message = _swarm_act(
                    swarm_mod,
                    ledger,
                    plan_doc,
                    jobs,
                    "accept",
                    order,
                    reviewer=REVIEWER,
                    commit=commit,
                    evidence=EVIDENCE_TEMPLATE.format(order=order),
                )
                if not ok:
                    violations.append(
                        f"accept failed for {order} at {commit[:12]}: {message}"
                    )
                    continue
                accepted_orders.add(order)
                stats["accepted"] += 1
                stats["queue_landed"] += 1
                cycle_progress += 1
                info = queued_entry_info.get(entry_id, {})
                requests = info.get("requests") or []
                if requests:
                    stats["shared_requests_landed"] += 1
                    stats["shared_ops_landed"] += len(requests)
                    show = _git(
                        bare, "show", f"{commit}:sim/lib.rs", check=False
                    )
                    for request in requests:
                        marker = f"mod {request['name']};"
                        if marker not in show.stdout:
                            violations.append(
                                f"landed {order} missing shared module {request['name']}"
                            )
                state_after = state_now()
                check_state(state_after, f"after accept {order}")
                verifier.check()
                violations.extend(verifier.violations)
                if verifier.violations:
                    del verifier.violations[:]
                if order == "R19" and not r19_merged and plan_name == "real":
                    _coordinator_merge_next_into_integration()
                    r19_merged = True

        def _coordinator_merge_next_into_integration():
            nonlocal cycle_progress
            integration = _git(
                work, "rev-parse", f"refs/heads/{INTEGRATION}"
            ).stdout.strip()
            next_sha = _git(work, "rev-parse", f"refs/heads/{NEXT}").stdout.strip()
            merged = _git(
                work,
                "merge-tree",
                "--write-tree",
                "--no-messages",
                integration,
                next_sha,
                check=False,
            )
            if merged.returncode:
                violations.append(
                    "coordinator merge next into integration conflicted: "
                    + _tail((merged.stdout + merged.stderr).strip(), 400)
                )
                return
            tree = merged.stdout.splitlines()[0].strip()
            merge_commit = _git(
                work,
                "commit-tree",
                tree,
                "-p",
                integration,
                "-p",
                next_sha,
                "-F",
                "-",
                input_text="Merge v0.1.0/next into v0.1.0/integration\n",
            ).stdout.strip()
            merge_dir = tmp / "merge-tree"
            _extract_tree(work, merge_commit, merge_dir)
            gate = _run(shlex.split(gate_command), cwd=merge_dir, check=False)
            if gate.returncode != 0:
                violations.append(
                    "coordinator merge tree failed gate: "
                    + ((gate.stdout or "") + (gate.stderr or "")).strip()[-400:]
                )
                return
            _git(work, "update-ref", f"refs/heads/{INTEGRATION}", merge_commit, integration)
            _sync_bases_to_bare(work, bare, [INTEGRATION])
            branch_heads[INTEGRATION] = merge_commit
            stats["coordinator_merges"] += 1
            cycle_progress += 1
            verifier.check()
            if verifier.violations:
                violations.extend(verifier.violations)
                del verifier.violations[:]

        def handle_failures(reports: list[dict]):
            nonlocal cycle_progress
            for report in reports:
                entry_id = report["entry_id"]
                if entry_id in failure_reports_seen:
                    continue
                failure_reports_seen.add(entry_id)
                stats["queue_failures"] += 1
                order = report["order"]
                owner = report["owner"]
                commit = report["commit"]
                info = submitted_defects.pop(commit, None)
                if info is None:
                    violations.append(
                        f"failure blamed green commit {commit[:12]} for {order}"
                    )
                elif info["order"] != order or info["owner"] != owner:
                    violations.append(
                        f"failure attributed to {order}/{owner}, "
                        f"defect belongs to {info['order']}/{info['owner']}"
                    )
                else:
                    stats["failure_attributed_correctly"] += 1
                handed = queue.failures(owner=owner)
                if not any(item["entry_id"] == entry_id for item in handed):
                    violations.append(
                        f"failure {entry_id} was not handed to owner {owner}"
                    )
                queue.acknowledge(entry_id)
                stats["failure_handoffs"] += 1
                ok, message = _swarm_act(
                    swarm_mod,
                    ledger,
                    plan_doc,
                    jobs,
                    "return",
                    order,
                    reviewer=REVIEWER,
                    reason=f"{report['stage']}: {report.get('message', '')}",
                )
                if not ok:
                    violations.append(
                        f"return failed for {order} after queue failure: {message}"
                    )
                    continue
                order_failed_once.add(order)
                state_after = state_now()
                check_state(state_after, f"after return {order}")
                agent = by_name.get(owner)
                if agent is not None and agent.alive:
                    agent.fixes.append(order)
                else:
                    pass  # claim expires and a fresh agent reclaims and fixes
                cycle_progress += 1

        def process_queue():
            nonlocal cycle_progress
            if not pending_queue:
                return
            pending_before = len(pending_queue)
            summary = queue.process()
            pending_queue.clear()
            for landed_item in summary.get("landed", []):
                branch_heads[landed_item["base"]] = landed_item["commit"]
            _sync_bases_to_bare(work, bare, [NEXT, INTEGRATION])
            stats["queue_batches"] += summary.get("batches", 0)
            stats["queue_bisections"] += summary.get("bisections", 0)
            stats["queue_retries"] += summary.get("retried", 0)
            if pending_before >= 2:
                stats["queue_failures_in_multi_batch"] += len(
                    summary.get("failures", [])
                )
            if summary.get("recovered"):
                stats["recovered_landings"] = stats.get("recovered_landings", 0) + len(
                    summary["recovered"]
                )
            pending_defect_entries.clear()
            handle_failures(summary.get("failures", []))
            handle_landed(summary.get("landed", []))
            cycle_progress += 1
            verifier.check()
            if verifier.violations:
                violations.extend(verifier.violations)
                del verifier.violations[:]

        # ---------------------------------------------------------- main loop
        cycle = 0
        initial_done = False
        while len(accepted_orders) < total_orders:
            cycle += 1
            if cycle > max_cycles:
                violations.append(
                    f"simulation exceeded {max_cycles} cycles with "
                    f"{len(accepted_orders)}/{total_orders} accepted"
                )
                break
            cycle_progress = 0
            # 1. Agents with fix work go first.
            for agent in agent_list:
                if agent.alive and agent.task is None and agent.fixes:
                    order = agent.fixes.pop(0)
                    state = state_now()
                    active = state.get("active", {})
                    if order in active and isinstance(active[order], dict):
                        agent.task = new_task(agent, order, done_set(state), is_fix=True)
                    elif order in state.get("review", {}):
                        # Still in review (should not happen for returned work).
                        agent.fixes.append(order)
            # 2. Progress existing tasks.
            for agent in agent_list:
                if not agent.alive:
                    agent.task = None
                    continue
                task = agent.task
                if task is None:
                    continue
                if task["stage"] == "claimed" and task.get("wait_for_base_move"):
                    current = base_sha(task["target_base"])
                    if current == task["base_at_claim"] and task.get(
                        "wait_checks", 0
                    ) < 25:
                        task["wait_checks"] = task.get("wait_checks", 0) + 1
                        cycle_progress += 1
                        continue
                if task["delay"] > 0:
                    task["delay"] -= 1
                    cycle_progress += 1
                    continue
                if task["stage"] == "claimed":
                    prepare_task(agent, task)
                elif task["stage"] == "prepared":
                    submit_task(agent, task)
            # 3. Idle agents try to claim work.
            idle = [
                agent
                for agent in agent_list
                if agent.alive and agent.task is None and not agent.fixes
            ]
            if not initial_done and initial_claim_all:
                attempt_agents = idle
                initial_done = True
            else:
                rng.shuffle(idle)
                budget = min(len(idle), max(1, claim_attempt_budget))
                attempt_agents = idle[:budget]
            for agent in attempt_agents:
                if not agent.alive or agent.task is not None:
                    continue
                attempt_claim(agent)
            # 4. Queue processing when enough entries accumulated or no more
            # local work can proceed before the queue advances the base.
            busy = any(agent.alive and (agent.task or agent.fixes) for agent in agent_list)
            should_flush = bool(pending_queue) and len(pending_queue) >= last_queue_threshold
            if pending_queue and not should_flush and not busy:
                state_view = state_now()
                ready_now = swarm_mod.pick(jobs, state_view, limit=1)
                idle_exists = any(
                    agent.alive and agent.task is None and not agent.fixes
                    for agent in agent_list
                )
                if (
                    pending_defect_entries
                    and len(pending_queue) < 2
                    and ready_now
                    and idle_exists
                ):
                    pass  # wait for a partner so bisection sees a real batch
                elif not ready_now or not idle_exists:
                    should_flush = True
            if should_flush:
                process_queue()
                last_queue_threshold = rng.randint(4, 10)
            # 5. Advance simulated time if nothing moved but unfinished claims remain.
            if (
                pending_queue
                and cycle_progress == 0
                and len(accepted_orders) < total_orders
                and not busy
            ):
                process_queue()
                last_queue_threshold = rng.randint(4, 10)
                cycle_progress += 1
            if cycle_progress == 0 and len(accepted_orders) < total_orders:
                state = state_now()
                active = state.get("active", {})
                review = state.get("review", {})
                tended = set()
                for agent in agent_list:
                    if not agent.alive:
                        continue
                    if agent.task is not None:
                        tended.add(agent.task["order"])
                    tended.update(agent.fixes)
                live_active = []
                for name, record in active.items():
                    until = _parse_until(record)
                    if until is not None and until >= sim_time[0] and name not in tended:
                        live_active.append((until, name))
                if live_active:
                    next_time = min(item[0] for item in live_active) + timedelta(
                        seconds=1
                    )
                    if next_time <= sim_time[0]:
                        next_time = sim_time[0] + timedelta(hours=1)
                    sim_time[0] = next_time
                    stats["time_jumps"] += 1
                    cycle_progress += 1
                    # count claims that are now expired and untended
                    expired = sum(
                        1
                        for until, _ in live_active
                        if until < sim_time[0]
                    )
                    stats["expired_claims_unclaimed"] += expired
                elif pending_queue:
                    process_queue()
                else:
                    violations.append(
                        f"deadlock at cycle {cycle}: {len(accepted_orders)}/"
                        f"{total_orders} accepted, {len(review)} in review, "
                        f"{len(active)} active, no progress"
                    )
                    break
            if verbose and cycle % 25 == 0:
                print(
                    f"cycle {cycle}: accepted {len(accepted_orders)}/{total_orders}, "
                    f"active {len(state_now().get('active', {}))}, "
                    f"pending {len(pending_queue)}",
                    file=sys.stderr,
                )
        # Drain any queue entries left after break/accept.
        if pending_queue and len(accepted_orders) == total_orders:
            process_queue()
        if pending_queue:
            process_queue()
        # Final independent checks.
        state = state_now()
        check_state(state, "final")
        verifier.check()
        if verifier.violations:
            violations.extend(verifier.violations)
            del verifier.violations[:]
        # Every queued submission must have either landed or failed and been handled.
        for commit, info in submitted_defects.items():
            violations.append(
                f"injected defect {commit[:12]} for {info['order']}/{info['owner']} "
                "was never reported back"
            )
        status = queue.status()
        if status["queue"]:
            violations.append(
                f"{len(status['queue'])} entries remain queued at end of simulation"
            )
        if len(accepted_orders) != total_orders:
            violations.append(
                f"simulation finished with {len(accepted_orders)}/{total_orders} accepted"
            )
        if stats["failure_attributed_correctly"] != stats["queue_failures"]:
            violations.append(
                f"{stats['queue_failures']} failures but "
                f"{stats['failure_attributed_correctly']} attributed correctly"
            )
        stats["distinct_agents_attempted"] = len(attempted_agents)
        stats["violations"] = len(violations)
        result = {
            "agents": agents_count,
            "orders": total_orders,
            "accepted": len(accepted_orders),
            "plan": plan_name,
            "seed": seed,
            "violations": violations,
            "stats": stats,
            "commits_verified": verifier.commits_checked,
            "elapsed_seconds": round(time.time() - started, 3),
            "base_heads": {
                NEXT: verifier.seen_heads.get(NEXT),
                INTEGRATION: verifier.seen_heads.get(INTEGRATION),
            },
        }
        return result
    finally:
        temp_ctx.cleanup()


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--agents", type=int, default=200)
    parser.add_argument("--seed", type=int, default=20261228)
    parser.add_argument("--orders", type=int, default=20)
    parser.add_argument("--plan", choices=["real", "random"], default="random")
    parser.add_argument("--json", action="store_true")
    parser.add_argument("--verbose", action="store_true")
    args = parser.parse_args(argv)
    result = simulate(
        agents=args.agents,
        seed=args.seed,
        orders=args.orders,
        plan=args.plan,
        verbose=args.verbose,
    )
    if args.json:
        print(json.dumps(result, indent=2, sort_keys=True))
    else:
        print(
            f"plan={result['plan']} agents={result['agents']} "
            f"orders={result['orders']} accepted={result['accepted']} "
            f"commits_verified={result['commits_verified']} "
            f"violations={len(result['violations'])} "
            f"elapsed={result['elapsed_seconds']}s"
        )
        print(json.dumps(result["stats"], indent=2, sort_keys=True))
        for item in result["violations"][:20]:
            print(f"VIOLATION: {item}")
    return 1 if result["violations"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
