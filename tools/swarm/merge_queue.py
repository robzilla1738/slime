#!/usr/bin/env python3
"""Serialized, crash-safe merge queue for the Slime v0.1.0 swarm.

Each queued entry is a reviewed change (order, owner, branch, commit).  The
queue holds one exclusive lock, rebases a batch onto the latest base branch,
applies any declarative shared-file requests through :mod:`shared_files`, runs
the configured gate on the merged result, and lands accepted changes one at a
time.  Every landed commit carries a ``Swarm-Queue-Entry: <id>`` trailer so a
crash between updating the base ref and saving queue state is recovered without
duplicating or losing a landing.

When a batch turns the gate red, the queue automatically bisects the batch
with delta debugging, blames the last entry that introduces the failure, and
hands a failure report (with gate log tail and interacting entries) back to
that entry's owner.  The remaining green changes continue to land.

State lives under the repository's common git directory by default
(``<git-common-dir>/swarm-queue/state.json``) so worktrees share one queue.
Base updates use compare-and-swap; if another writer moved the base during a
gate run the batch is rebased and retried instead of force-pushing.
"""

from __future__ import annotations

import argparse
import contextlib
import fcntl
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone

from shared_files import SharedFileError, SharedFileWriter

MARKER = "Swarm-Queue-Entry"
_MARKER_RE = re.compile(rf"(?m)^{MARKER}:\s*(\S+)\s*$")


class QueueError(RuntimeError):
    """The queue cannot continue safely."""


class ComposeError(RuntimeError):
    """A queued change could not be rebased or had its shared request rejected."""

    def __init__(self, stage: str, message: str):
        super().__init__(message)
        self.stage = stage
        self.message = message


class BaseMoved(RuntimeError):
    """The target base branch changed while a batch was being tested."""


def _now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def _tail(text: str, limit: int = 4000) -> str:
    text = text or ""
    return text[-limit:]


class MergeQueue:
    def __init__(
        self,
        repo,
        base: str = "v0.1.0/integration",
        gate: str = "bash tools/ci.sh",
        batch_size: int = 4,
        state_path=None,
        work_root=None,
        timeout: int = 7200,
        remote: str | None = None,
        gate_env: dict | None = None,
        cargo: str | None = None,
        slime: str | None = None,
        shared_writer: SharedFileWriter | None = None,
        max_requeues: int = 4,
    ):
        self.repo = Path(repo).resolve()
        if not (self.repo / ".git").exists():
            raise QueueError(f"not a git worktree: {self.repo}")
        common = self._git("rev-parse", "--git-common-dir", cwd=self.repo).strip()
        common_path = Path(common)
        if not common_path.is_absolute():
            common_path = (self.repo / common_path).resolve()
        self.state_dir = (
            Path(state_path).resolve().parent
            if state_path
            else common_path / "swarm-queue"
        )
        self.state_path = (
            Path(state_path).resolve() if state_path else self.state_dir / "state.json"
        )
        self.work_root = (
            Path(work_root).resolve()
            if work_root
            else self.state_dir / "worktrees"
        )
        self.lock_path = self.state_dir / "queue.lock"
        self.state_dir.mkdir(parents=True, exist_ok=True)
        self.work_root.mkdir(parents=True, exist_ok=True)
        self.base = base
        self.gate = gate
        self.batch_size = max(1, int(batch_size))
        self.timeout = int(timeout)
        self.remote = remote
        self.gate_env = dict(os.environ)
        if gate_env:
            self.gate_env.update(gate_env)
        # Inherit identity/LLVM PATH for writer subprocesses too.
        self.writer = shared_writer or SharedFileWriter(
            cargo=cargo, slime=slime, timeout=self.timeout, env=self.gate_env
        )
        self.max_requeues = max_requeues
        self._worktree: Path | None = None
        self._gate_cache: dict[str, tuple[bool, str]] = {}

    # ---------------------------------------------------------------- git utils

    def _git(
        self,
        *args,
        cwd=None,
        input_text=None,
        check=True,
        env=None,
    ):
        run = subprocess.run(
            ["git", "-C", str(cwd or self.repo), *args],
            input=input_text,
            text=True,
            capture_output=True,
            env=env,
        )
        if check and run.returncode:
            raise QueueError(
                f"git {' '.join(args[:4])} failed: {(run.stderr or run.stdout).strip()[-500:]}"
            )
        return run.stdout if check else run

    def _ref(self, base: str) -> str:
        return base if base.startswith("refs/") else f"refs/heads/{base}"

    def _rev(self, rev: str, cwd=None) -> str:
        return self._git("rev-parse", "--verify", f"{rev}^{{commit}}", cwd=cwd).strip()

    def _base_sha(self, base: str) -> str:
        return self._rev(self._ref(base))

    # ---------------------------------------------------------------- state I/O

    @staticmethod
    def _empty_state() -> dict:
        return {
            "version": 1,
            "next_id": 1,
            "queue": [],
            "entries": {},
            "failures": {},
            "landings": {},
        }

    def _load_state(self) -> dict:
        if not self.state_path.exists():
            return self._empty_state()
        try:
            state = json.loads(self.state_path.read_text(encoding="utf-8"))
        except (OSError, ValueError) as exc:
            raise QueueError(f"queue state is unreadable: {exc}") from exc
        if state.get("version") != 1:
            raise QueueError(f"unsupported queue state version {state.get('version')!r}")
        for key, default in self._empty_state().items():
            state.setdefault(key, default)
        return state

    def _save_state(self, state: dict) -> None:
        self.state_dir.mkdir(parents=True, exist_ok=True)
        payload = json.dumps(state, indent=2, sort_keys=True) + "\n"
        tmp = self.state_dir / f".state.{os.getpid()}.{time.time_ns()}.tmp"
        with open(tmp, "w", encoding="utf-8") as handle:
            handle.write(payload)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(tmp, self.state_path)
        try:
            dir_fd = os.open(self.state_dir, os.O_RDONLY)
            try:
                os.fsync(dir_fd)
            finally:
                os.close(dir_fd)
        except OSError:
            pass

    @contextlib.contextmanager
    def _locked(self):
        self.state_dir.mkdir(parents=True, exist_ok=True)
        with open(self.lock_path, "a+", encoding="utf-8") as lock:
            fcntl.flock(lock.fileno(), fcntl.LOCK_EX)
            try:
                yield
            finally:
                fcntl.flock(lock.fileno(), fcntl.LOCK_UN)

    # -------------------------------------------------------------- public reads

    def status(self) -> dict:
        with self._locked():
            state = self._load_state()
        entries = [state["entries"][key] for key in sorted(state["entries"])]
        return {
            "queue": [
                state["entries"][key] for key in state["queue"] if key in state["entries"]
            ],
            "entries": entries,
            "failures": [
                report
                for report in state["failures"].values()
                if not report.get("acknowledged")
            ],
            "landings": state["landings"],
        }

    def failures(self, owner: str | None = None, include_acknowledged: bool = False):
        with self._locked():
            state = self._load_state()
        reports = []
        for report in state["failures"].values():
            if owner is not None and report.get("owner") != owner:
                continue
            if not include_acknowledged and report.get("acknowledged"):
                continue
            reports.append(dict(report))
        return sorted(reports, key=lambda item: item.get("reported_at", ""))

    def acknowledge(self, entry_id: str) -> bool:
        with self._locked():
            state = self._load_state()
            report = state["failures"].get(entry_id)
            if not report:
                return False
            report["acknowledged"] = True
            self._save_state(state)
            return True

    # --------------------------------------------------------------- enqueue API

    def enqueue(
        self,
        order: str,
        owner: str,
        branch: str,
        commit: str,
        base: str | None = None,
        requests=None,
    ) -> str:
        if not order or not owner or not branch:
            raise QueueError("order, owner and branch are required")
        full_commit = self._rev(commit)
        normalized = SharedFileWriter._normalize_requests(requests or [])
        with self._locked():
            state = self._load_state()
            for entry_id in state["queue"]:
                existing = state["entries"][entry_id]
                if existing["order"] != order:
                    continue
                if (
                    existing["commit"] == full_commit
                    and existing.get("branch") == branch
                    and existing.get("base") == base
                    and existing.get("requests") == normalized
                ):
                    return entry_id
                raise QueueError(
                    f"order {order} already has queued entry {entry_id}; "
                    "wait for it to land or fail before enqueueing another commit"
                )
            entry_id = f"e{state['next_id']}"
            state["next_id"] += 1
            state["entries"][entry_id] = {
                "id": entry_id,
                "order": order,
                "owner": owner,
                "branch": branch,
                "commit": full_commit,
                "base": base,
                "requests": normalized,
                "status": "queued",
                "enqueued_at": _now(),
            }
            state["queue"].append(entry_id)
            self._save_state(state)
            return entry_id

    # ------------------------------------------------------------ worktree setup

    def _cleanup_orphan_worktrees(self) -> None:
        if not self.work_root.exists() or not any(self.work_root.iterdir()):
            return
        out = self._git("worktree", "list", "--porcelain", check=False)
        for line in out.stdout.splitlines():
            if not line.startswith("worktree "):
                continue
            path = Path(line.split(" ", 1)[1]).resolve()
            try:
                path.relative_to(self.work_root)
            except ValueError:
                continue
            if path == self._worktree:
                continue
            self._git("worktree", "remove", "--force", str(path), check=False)
            if path.exists():
                shutil.rmtree(path, ignore_errors=True)
        self._git("worktree", "prune", check=False)

    def _ensure_worktree(self, base_sha: str) -> Path:
        if self._worktree and self._worktree.exists():
            return self._worktree
        self.work_root.mkdir(parents=True, exist_ok=True)
        tmp = Path(tempfile.mkdtemp(prefix="wt-", dir=self.work_root))
        tmp.rmdir()
        self._git(
            "worktree",
            "add",
            "-q",
            "--no-checkout",
            "--detach",
            str(tmp),
            base_sha,
        )
        self._worktree = tmp
        return tmp

    def _release_worktree(self) -> None:
        if not self._worktree:
            return
        path = self._worktree
        self._worktree = None
        self._git("worktree", "remove", "--force", str(path), check=False)
        if path.exists():
            shutil.rmtree(path, ignore_errors=True)
        self._git("worktree", "prune", check=False)

    # ----------------------------------------------------------------- gate run

    def _run_gate(self, gate_spec, worktree: Path) -> tuple[bool, str]:
        if callable(gate_spec):
            try:
                result = gate_spec(str(worktree))
            except Exception as exc:  # gate crash is a failed gate
                return False, f"gate raised {type(exc).__name__}: {exc}"
            if isinstance(result, tuple):
                passed, log = result
                return bool(passed), _tail(str(log))
            return bool(result), ""
        try:
            proc = subprocess.Popen(
                gate_spec,
                shell=True,
                cwd=str(worktree),
                env=self.gate_env,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                start_new_session=True,
            )
        except OSError as exc:
            return False, f"gate failed to start: {exc}"
        try:
            output, _ = proc.communicate(timeout=self.timeout)
            passed = proc.returncode == 0
            return passed, _tail(output)
        except subprocess.TimeoutExpired:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except OSError:
                proc.kill()
            try:
                output, _ = proc.communicate(timeout=10)
            except subprocess.TimeoutExpired:
                output = ""
            return False, _tail(f"gate timed out after {self.timeout}s\n{output}")

    def _materialize(self, worktree: Path, commit: str) -> None:
        """Put *commit* in the scratch worktree without checkout hooks."""
        self._git("update-ref", "--no-deref", "HEAD", commit, cwd=worktree)
        self._git("read-tree", "--reset", "-u", commit, cwd=worktree)
        self._git("clean", "-q", "-f", "-d", "-x", cwd=worktree)

    def _gate_commit(self, commit: str, tree: str, gate_spec) -> tuple[bool, str]:
        cached = self._gate_cache.get(tree)
        if cached is not None:
            return cached
        worktree = self._ensure_worktree(commit)
        self._materialize(worktree, commit)
        passed, log = self._run_gate(gate_spec, worktree)
        self._gate_cache[tree] = (passed, log)
        return passed, log

    # -------------------------------------------------------------- composition

    def _compose_stack(
        self, base_sha: str, entry_ids: list[str], state: dict
    ) -> list[dict]:
        """Rebase entries onto base_sha and apply shared-file requests.

        The rebased tree is computed with git's plumbing three-way merge of
        the candidate branch onto the current tip (the same tree a rebase of
        the branch's net diff produces, with conflicts reported as
        ``rebase-conflict``), then committed on top of the tip with
        ``commit-tree``.  Shared-file requests are materialized only for the
        entries that have them.
        """
        worktree = self._ensure_worktree(base_sha)
        prev = base_sha
        stack = []
        for entry_id in entry_ids:
            entry = state["entries"][entry_id]
            candidate = entry["commit"]
            ancestor = self._git(
                "merge-base", "--is-ancestor", candidate, prev, cwd=worktree, check=False
            )
            if ancestor.returncode == 0:
                raise ComposeError(
                    "already-landed",
                    f"{candidate[:12]} is already an ancestor of {prev[:12]}",
                )
            merged = self._git(
                "merge-tree",
                "--write-tree",
                "--no-messages",
                prev,
                candidate,
                cwd=worktree,
                check=False,
            )
            if merged.returncode:
                detail = _tail((merged.stdout + merged.stderr).strip(), 1200)
                raise ComposeError(
                    "rebase-conflict",
                    f"cannot rebase {candidate[:12]} onto {prev[:12]}: {detail}",
                )
            tree = merged.stdout.splitlines()[0].strip()
            if not re.fullmatch(r"[0-9a-f]{40}|[0-9a-f]{64}", tree):
                raise ComposeError(
                    "rebase-conflict",
                    f"unexpected merge-tree output for {candidate[:12]}: {_tail(merged.stdout, 300)}",
                )
            message = self._git(
                "log", "-1", "--format=%B", candidate, cwd=worktree
            )
            requests = entry.get("requests") or []
            if requests:
                composed = self._git(
                    "commit-tree",
                    tree,
                    "-p",
                    prev,
                    "-F",
                    "-",
                    cwd=worktree,
                    input_text=message,
                ).strip()
                self._materialize(worktree, composed)
                try:
                    changed = self.writer.apply(worktree, requests)
                except SharedFileError as exc:
                    raise ComposeError("shared-writer", str(exc)) from exc
                if changed:
                    self._git("add", "--", *changed, cwd=worktree)
                    tree = self._git("write-tree", cwd=worktree).strip()
            new_commit = self._git(
                "commit-tree",
                tree,
                "-p",
                prev,
                "-F",
                "-",
                cwd=worktree,
                input_text=message,
            ).strip()
            stack.append(
                {
                    "entry_id": entry_id,
                    "commit": new_commit,
                    "tree": tree,
                    "message": message,
                }
            )
            prev = new_commit
        return stack

    def _landing_commit(
        self,
        worktree: Path,
        item: dict,
        first_parent: str,
        original_commit: str,
    ) -> str:
        """Wrap the rebased merged tree in a merge commit preserving provenance.

        The tree has already passed the gate.  Its first parent is the current
        base (so first-parent history lands one change at a time and stays
        linear) and its second parent is the submitted commit (so the
        assignment ledger's non-squash acceptance check and review trail keep
        the original commit in history).
        """
        message = item.get("message")
        if message is None:
            message = self._git(
                "log", "-1", "--format=%B", item["commit"], cwd=worktree
            )
        entry_id = item["entry_id"]
        own_marker = re.compile(
            rf"(?m)^{re.escape(MARKER)}:\s*{re.escape(entry_id)}\s*$"
        )
        if not own_marker.search(message):
            message = message.rstrip() + f"\n\n{MARKER}: {entry_id}\n"
        return self._git(
            "commit-tree",
            item["tree"],
            "-p",
            first_parent,
            "-p",
            original_commit,
            "-F",
            "-",
            cwd=worktree,
            input_text=message,
        ).strip()

    # --------------------------------------------------------------- failure I/O

    def _record_failure(
        self,
        state: dict,
        entry_id: str,
        stage: str,
        message: str,
        log: str = "",
        interacting: list[str] | None = None,
    ) -> dict:
        entry = state["entries"][entry_id]
        entry["status"] = "failed"
        if entry_id in state["queue"]:
            state["queue"].remove(entry_id)
        report = {
            "entry_id": entry_id,
            "order": entry["order"],
            "owner": entry["owner"],
            "branch": entry["branch"],
            "commit": entry["commit"],
            "stage": stage,
            "message": message,
            "log_tail": _tail(log),
            "interacting_entries": list(interacting or []),
            "interacting_orders": [
                state["entries"][other]["order"]
                for other in (interacting or [])
                if other in state["entries"]
            ],
            "reported_at": _now(),
            "acknowledged": False,
        }
        state["failures"][entry_id] = report
        self._save_state(state)
        return report

    # ----------------------------------------------------------- base management

    def _refresh_base(self, base: str) -> None:
        if not self.remote:
            return
        ref = self._ref(base)
        fetched = self._git(
            "fetch", "-q", self.remote, f"refs/heads/{base}", check=False
        )
        if fetched.returncode:
            raise QueueError(
                f"cannot fetch {base} from {self.remote}: {fetched.stderr.strip()[-400:]}"
            )
        sha = self._rev("FETCH_HEAD")
        self._git("update-ref", ref, sha, check=False)

    def _marker_index(self, base: str) -> dict[str, str]:
        ref = self._ref(base)
        output = self._git(
            "log",
            "--format=%H%x1f%B%x1e",
            ref,
            check=False,
        ).stdout
        index = {}
        for record in output.split("\x1e"):
            record = record.strip("\n")
            if not record or "\x1f" not in record:
                continue
            sha, body = record.split("\x1f", 1)
            for match in _MARKER_RE.finditer(body):
                index.setdefault(match.group(1), sha.strip())
        return index

    def _recover_landings(self, state: dict, default_base: str, bases: list[str]) -> list[dict]:
        recovered = []
        if not state["queue"]:
            return recovered
        in_flight = [
            entry_id
            for entry_id in state["queue"]
            if state["entries"].get(entry_id, {}).get("status") == "landing"
        ]
        if not in_flight:
            return recovered
        for base in bases:
            self._refresh_base(base)
        index_by_base = {}
        changed = False
        for entry_id in in_flight:
            entry = state["entries"][entry_id]
            base = self._entry_base(entry, default_base)
            if base not in index_by_base:
                index_by_base[base] = self._marker_index(base)
            landed = index_by_base[base].get(entry_id)
            if not landed:
                entry["status"] = "queued"
                changed = True
                continue
            entry["status"] = "landed"
            entry["landed_commit"] = landed
            entry["landed_base"] = base
            entry["landed_at"] = _now()
            state["landings"][entry_id] = {
                "entry_id": entry_id,
                "order": entry["order"],
                "owner": entry["owner"],
                "base": base,
                "commit": landed,
                "recovered": True,
                "at": entry["landed_at"],
            }
            if entry_id in state["queue"]:
                state["queue"].remove(entry_id)
            recovered.append(
                {
                    "entry_id": entry_id,
                    "order": entry["order"],
                    "base": base,
                    "commit": landed,
                }
            )
            changed = True
        if changed:
            self._save_state(state)
        return recovered

    def _entry_base(self, entry: dict, default_base: str) -> str:
        return entry.get("base") or default_base

    def _land(
        self,
        base: str,
        old: str,
        new: str,
    ) -> None:
        ref = self._ref(base)
        if self.remote:
            pushed = self._git(
                "push",
                "-q",
                self.remote,
                f"{new}:refs/heads/{base}",
                check=False,
            )
            if pushed.returncode:
                self._refresh_base(base)
                if self._base_sha(base) != old:
                    raise BaseMoved(f"{base} moved remotely while testing")
                raise QueueError(
                    f"push to {base} failed: {(pushed.stderr or pushed.stdout).strip()[-400:]}"
                )
            self._git("update-ref", ref, new, old, check=False)
            self._git("update-ref", ref, new, check=True)
            return
        updated = self._git("update-ref", ref, new, old, check=False)
        if updated.returncode:
            current = self._base_sha(base)
            if current != old:
                raise BaseMoved(f"{base} moved from {old[:12]} to {current[:12]}")
            raise QueueError(
                f"cannot update {base}: {updated.stderr.strip()[-400:]}"
            )

    # --------------------------------------------------------------- processing

    def process(
        self,
        gate=None,
        max_batches: int | None = None,
        base: str | None = None,
        batch_size: int | None = None,
    ) -> dict:
        gate_spec = gate if gate is not None else self.gate
        default_base = base or self.base
        limit = self.batch_size if batch_size is None else max(1, int(batch_size))
        summary = {
            "landed": [],
            "failures": [],
            "recovered": [],
            "retried": 0,
            "batches": 0,
            "gates": 0,
            "bisections": 0,
        }
        with self._locked():
            state = self._load_state()
            self._cleanup_orphan_worktrees()
            self._gate_cache = {}
            try:
                queued = [
                    state["entries"][entry_id]
                    for entry_id in state["queue"]
                    if entry_id in state["entries"]
                ]
                bases = sorted(
                    {self._entry_base(entry, default_base) for entry in queued}
                )
                summary["recovered"] = self._recover_landings(
                    state, default_base, bases
                )
                requeues = 0
                while state["queue"] and (
                    max_batches is None or summary["batches"] < max_batches
                ):
                    first_id = state["queue"][0]
                    first = state["entries"][first_id]
                    target_base = self._entry_base(first, default_base)
                    batch_ids = []
                    for entry_id in state["queue"]:
                        entry = state["entries"][entry_id]
                        if self._entry_base(entry, default_base) != target_base:
                            continue
                        batch_ids.append(entry_id)
                        if len(batch_ids) >= limit:
                            break
                    summary["batches"] += 1
                    try:
                        outcome = self._process_batch(
                            state,
                            batch_ids,
                            target_base,
                            gate_spec,
                            summary,
                        )
                    except BaseMoved as exc:
                        requeues += 1
                        summary["retried"] += 1
                        if requeues > self.max_requeues:
                            raise QueueError(
                                f"base kept moving; giving up after {requeues} retries: {exc}"
                            ) from exc
                        self._refresh_base(target_base)
                        continue
                    summary["landed"].extend(outcome["landed"])
                    summary["failures"].extend(outcome["failures"])
                    if outcome.get("retry"):
                        requeues += 1
                        summary["retried"] += 1
                        if requeues > self.max_requeues:
                            raise QueueError(
                                f"base kept moving; giving up after {requeues} retries"
                            )
                        self._refresh_base(target_base)
                        continue
                    requeues = 0
            finally:
                self._release_worktree()
            return summary

    def _process_batch(
        self,
        state: dict,
        batch_ids: list[str],
        base: str,
        gate_spec,
        summary: dict,
    ) -> dict:
        outcome = {"landed": [], "failures": [], "retry": False}
        self._refresh_base(base)
        base_sha = self._base_sha(base)
        pending = list(batch_ids)
        gate_calls = 0

        def gate_tree(item_commit: str, item_tree: str) -> tuple[bool, str]:
            nonlocal gate_calls
            before = len(self._gate_cache)
            passed, log = self._gate_commit(item_commit, item_tree, gate_spec)
            if len(self._gate_cache) > before:
                gate_calls += 1
            return passed, log

        while pending:
            # Build the stack for the current pending entries, handling
            # composition failures per entry.
            stack = []
            filtered = []
            prev = base_sha
            self._ensure_worktree(base_sha)
            for entry_id in pending:
                entry = state["entries"][entry_id]
                try:
                    one = self._compose_stack(prev, [entry_id], state)
                except ComposeError as exc:
                    if exc.stage == "already-landed":
                        entry["status"] = "landed"
                        entry["landed_commit"] = entry["commit"]
                        entry["landed_base"] = base
                        entry["landed_at"] = _now()
                        state["landings"][entry_id] = {
                            "entry_id": entry_id,
                            "order": entry["order"],
                            "owner": entry["owner"],
                            "base": base,
                            "commit": entry["commit"],
                            "recovered": True,
                            "at": entry["landed_at"],
                        }
                        if entry_id in state["queue"]:
                            state["queue"].remove(entry_id)
                        outcome["landed"].append(
                            {
                                "entry_id": entry_id,
                                "order": entry["order"],
                                "owner": entry["owner"],
                                "base": base,
                                "commit": entry["commit"],
                                "already_landed": True,
                            }
                        )
                        self._save_state(state)
                        continue
                    report = self._record_failure(
                        state, entry_id, exc.stage, exc.message
                    )
                    outcome["failures"].append(report)
                    continue
                item = one[0]
                stack.append(item)
                filtered.append(entry_id)
                prev = item["commit"]
            pending = filtered
            if not stack:
                break

            # Count this stack build when the rebased tip tree was not cached.
            tip = stack[-1]
            passed, log = gate_tree(tip["commit"], tip["tree"])
            summary["gates"] = summary.get("gates", 0)

            if passed:
                # Guarantee every prefix merged result is green before landing
                # one change at a time, so the base branch can never turn red.
                bad_prefix = None
                prefix_results = {}
                for index, item in enumerate(stack):
                    if index == len(stack) - 1:
                        prefix_results[item["entry_id"]] = (True, "")
                        continue
                    ok, plog = gate_tree(item["commit"], item["tree"])
                    prefix_results[item["entry_id"]] = (ok, plog)
                    if not ok:
                        bad_prefix = (item, plog)
                        break
                if bad_prefix is not None:
                    item, plog = bad_prefix
                    report = self._record_failure(
                        state,
                        item["entry_id"],
                        "gate",
                        "merged prefix failed the gate even though the full batch passed",
                        plog,
                    )
                    outcome["failures"].append(report)
                    pending = [
                        entry_id
                        for entry_id in pending
                        if entry_id != item["entry_id"]
                    ]
                    continue
                summary["gates"] += gate_calls
                gate_calls = 0
                # All prefixes are green; land one at a time with CAS updates.
                requeue: list[str] = []
                for index, item in enumerate(stack):
                    entry_id = item["entry_id"]
                    entry = state["entries"][entry_id]
                    entry["status"] = "landing"
                    self._save_state(state)
                    landing_commit = self._landing_commit(
                        self._ensure_worktree(item["commit"]),
                        item,
                        base_sha,
                        entry["commit"],
                    )
                    try:
                        self._land(base, base_sha, landing_commit)
                    except BaseMoved:
                        entry["status"] = "queued"
                        requeue = [later["entry_id"] for later in stack[index:]]
                        for later_id in requeue:
                            state["entries"][later_id]["status"] = "queued"
                        break
                    base_sha = landing_commit
                    entry["status"] = "landed"
                    entry["landed_commit"] = landing_commit
                    entry["landed_base"] = base
                    entry["landed_at"] = _now()
                    state["landings"][entry_id] = {
                        "entry_id": entry_id,
                        "order": entry["order"],
                        "owner": entry["owner"],
                        "base": base,
                        "commit": landing_commit,
                        "rebased_commit": item["commit"],
                        "tree": item["tree"],
                        "gate_passed": True,
                        "at": entry["landed_at"],
                    }
                    if entry_id in state["queue"]:
                        state["queue"].remove(entry_id)
                    outcome["landed"].append(
                        {
                            "entry_id": entry_id,
                            "order": entry["order"],
                            "owner": entry["owner"],
                            "base": base,
                            "commit": landing_commit,
                            "rebased_commit": item["commit"],
                            "tree": item["tree"],
                        }
                    )
                    self._save_state(state)
                if requeue:
                    for entry_id in reversed(requeue):
                        if entry_id in state["queue"]:
                            state["queue"].remove(entry_id)
                        state["queue"].insert(0, entry_id)
                    # entries before the failed landing stay landed; retry rest.
                    outcome["retry"] = True
                break

            # Gate is red. Bisect the batch to find the smallest failing subset.
            summary["bisections"] = summary.get("bisections", 0) + 1
            summary["gates"] += gate_calls
            gate_calls = 0
            cache: dict[tuple[str, ...], tuple[bool, str]] = {
                tuple(e["entry_id"] for e in stack): (False, log)
            }

            def test_subset(ids: tuple[str, ...]) -> tuple[bool, str]:
                if not ids:
                    return True, ""
                if ids in cache:
                    return cache[ids]
                try:
                    sub_stack = self._compose_stack(base_sha, list(ids), state)
                except ComposeError as exc:
                    cache[ids] = (False, exc.message)
                    return cache[ids]
                ok, sub_log = gate_tree(
                    sub_stack[-1]["commit"], sub_stack[-1]["tree"]
                )
                cache[ids] = (ok, sub_log)
                return cache[ids]

            def minimal_failing(ids: list[str]) -> list[str]:
                current = list(ids)
                n = 2
                while len(current) >= 2:
                    chunk_size = (len(current) + n - 1) // n
                    chunks = [
                        current[index : index + chunk_size]
                        for index in range(0, len(current), chunk_size)
                    ]
                    reduced = False
                    for chunk in chunks:
                        if len(chunk) == len(current):
                            continue
                        chunk_set = set(chunk)
                        complement = [item for item in current if item not in chunk_set]
                        if complement and not test_subset(tuple(complement))[0]:
                            current = complement
                            n = max(n - 1, 2)
                            reduced = True
                            break
                    if reduced:
                        continue
                    for chunk in chunks:
                        if len(chunk) < len(current) and not test_subset(tuple(chunk))[0]:
                            current = chunk
                            n = 2
                            reduced = True
                            break
                    if reduced:
                        continue
                    if n >= len(current):
                        break
                    n = min(len(current), n * 2)
                return current

            subset = minimal_failing([item["entry_id"] for item in stack])
            culprit_id = subset[-1]
            interacting = subset[:-1]
            _, sub_log = test_subset(tuple(subset))
            report = self._record_failure(
                state,
                culprit_id,
                "gate",
                "gate failed for the merged result"
                + (
                    f"; minimal failing subset also contains {', '.join(interacting)}"
                    if interacting
                    else ""
                ),
                sub_log,
                interacting,
            )
            outcome["failures"].append(report)
            pending = [entry_id for entry_id in pending if entry_id != culprit_id]
        summary["gates"] = summary.get("gates", 0) + gate_calls
        return outcome


# --------------------------------------------------------------------- CLI


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", default=".")
    parser.add_argument("--base", default="v0.1.0/integration")
    parser.add_argument("--gate", default="bash tools/ci.sh")
    parser.add_argument("--remote", default=None)
    parser.add_argument("--batch-size", type=int, default=4)
    parser.add_argument("--timeout", type=int, default=7200)
    parser.add_argument("--state", default=None)
    parser.add_argument("--work-root", default=None)
    parser.add_argument("--cargo", default=None)
    parser.add_argument("--slime", default=None)
    sub = parser.add_subparsers(dest="command", required=True)
    enqueue = sub.add_parser("enqueue")
    enqueue.add_argument("--order", required=True)
    enqueue.add_argument("--owner", required=True)
    enqueue.add_argument("--branch", required=True)
    enqueue.add_argument("--commit", required=True)
    enqueue.add_argument("--base", dest="entry_base", default=None)
    enqueue.add_argument("--requests", default=None, help="JSON request file")
    proc = sub.add_parser("process")
    proc.add_argument("--max-batches", type=int, default=None)
    proc.add_argument("--batch-size", type=int, default=argparse.SUPPRESS)
    proc.add_argument("--json", action="store_true")
    status = sub.add_parser("status")
    status.add_argument("--json", action="store_true")
    failures = sub.add_parser("failures")
    failures.add_argument("--owner", default=None)
    failures.add_argument("--all", action="store_true")
    failures.add_argument("--json", action="store_true")
    ack = sub.add_parser("acknowledge")
    ack.add_argument("entry_id")
    return parser


def main(argv=None) -> int:
    parser = _build_parser()
    args = parser.parse_args(argv)
    try:
        queue = MergeQueue(
            args.repo,
            base=args.base,
            gate=args.gate,
            batch_size=args.batch_size,
            state_path=args.state,
            work_root=args.work_root,
            timeout=args.timeout,
            remote=args.remote,
            cargo=args.cargo,
            slime=args.slime,
        )
        if args.command == "enqueue":
            requests = None
            if args.requests:
                with open(args.requests, "r", encoding="utf-8") as handle:
                    requests = json.load(handle)
            entry_id = queue.enqueue(
                order=args.order,
                owner=args.owner,
                branch=args.branch,
                commit=args.commit,
                base=args.entry_base,
                requests=requests,
            )
            print(json.dumps({"entry_id": entry_id}))
            return 0
        if args.command == "process":
            summary = queue.process(max_batches=args.max_batches, batch_size=args.batch_size)
            if args.json:
                print(json.dumps(summary, indent=2, sort_keys=True))
            else:
                print(
                    f"landed={len(summary['landed'])} "
                    f"failed={len(summary['failures'])} "
                    f"recovered={len(summary['recovered'])} "
                    f"retried={summary['retried']}"
                )
            return 1 if summary["failures"] else 0
        if args.command == "status":
            state = queue.status()
            if args.json:
                print(json.dumps(state, indent=2, sort_keys=True))
            else:
                for item in state["queue"]:
                    print(
                        f"queued {item['id']} {item['order']} {item['owner']} "
                        f"{item['branch']} {item['commit'][:12]} base={item.get('base')}"
                    )
                for item in state["failures"]:
                    print(
                        f"failure {item['entry_id']} {item['order']} "
                        f"{item['owner']} stage={item['stage']} {item['message']}"
                    )
            return 0
        if args.command == "failures":
            reports = queue.failures(
                owner=args.owner, include_acknowledged=args.all
            )
            if args.json:
                print(json.dumps(reports, indent=2, sort_keys=True))
            else:
                for item in reports:
                    print(
                        json.dumps(
                            {
                                "entry_id": item["entry_id"],
                                "order": item["order"],
                                "owner": item["owner"],
                                "stage": item["stage"],
                                "message": item["message"],
                            },
                            sort_keys=True,
                        )
                    )
            return 0
        if args.command == "acknowledge":
            if not queue.acknowledge(args.entry_id):
                print(f"no failure report for {args.entry_id}", file=sys.stderr)
                return 2
            print(json.dumps({"acknowledged": args.entry_id}))
            return 0
    except (QueueError, ValueError, OSError) as exc:
        print(f"merge_queue: {exc}", file=sys.stderr)
        return 2
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
