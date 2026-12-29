"""Shared helpers for the H01 test suite (real git repositories, no mocks)."""

from __future__ import annotations

import io
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile

SWARM_DIR = Path(__file__).resolve().parent.parent
REPO_ROOT = SWARM_DIR.parents[1]
if str(SWARM_DIR) not in sys.path:
    sys.path.insert(0, str(SWARM_DIR))

DEFAULT_GATE = """#!/usr/bin/env python3
import pathlib
import sys
bad = [str(p) for p in pathlib.Path('.').rglob('*.txt') if 'BAD' in p.read_text(errors='ignore')]
if bad:
    print('bad files:', ', '.join(sorted(bad)))
    sys.exit(1)
print('gate ok')
"""


def run(cmd, cwd=None, env=None, input_text=None, check=True):
    result = subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        input=input_text,
        text=True,
        capture_output=True,
        env=env,
    )
    if check and result.returncode:
        raise RuntimeError(
            f"{' '.join(cmd[:5])} failed ({result.returncode}): "
            f"{(result.stderr or result.stdout).strip()[-800:]}"
        )
    return result


def git(repo, *args, input_text=None, env=None, check=True):
    return run(
        ["git", "-C", str(repo), *args],
        input_text=input_text,
        env=env,
        check=check,
    )


def init_repo(root, files=None, base="main"):
    repo = Path(root)
    repo.mkdir(parents=True, exist_ok=True)
    git(repo, "init", "-q", "-b", base)
    git(repo, "config", "user.name", "robzilla1738")
    git(repo, "config", "user.email", "135086771+robzilla1738@users.noreply.github.com")
    seed_files = {"gate.py": DEFAULT_GATE, "seed.txt": "seed\n"}
    if files:
        seed_files.update(files)
    for rel, content in seed_files.items():
        path = repo / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(content, bytes):
            path.write_bytes(content)
        else:
            path.write_text(content, encoding="utf-8")
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "-m", "seed")
    return repo


def make_commit(repo, parent, files=None, message="change", remove=None):
    fd, index_name = tempfile.mkstemp(prefix="swarm-test-index-")
    os.close(fd)
    index = Path(index_name)
    env = dict(os.environ)
    env["GIT_INDEX_FILE"] = str(index)
    try:
        git(repo, "read-tree", parent, env=env)
        for rel, content in (files or {}).items():
            data = content if isinstance(content, bytes) else content.encode("utf-8")
            blob = subprocess.run(
                ["git", "-C", str(repo), "hash-object", "-w", "--stdin"],
                input=data,
                capture_output=True,
                check=True,
            ).stdout.decode().strip()
            git(
                repo,
                "update-index",
                "--add",
                "--cacheinfo",
                f"100644,{blob},{rel}",
                env=env,
            )
        for rel in remove or []:
            git(repo, "update-index", "--force-remove", rel, env=env)
        tree = git(repo, "write-tree", env=env).stdout.strip()
    finally:
        if index.exists():
            index.unlink()
    return git(repo, "commit-tree", tree, "-p", parent, "-m", message).stdout.strip()


def make_branch_commit(repo, branch, parent, files=None, message="change", remove=None):
    sha = make_commit(repo, parent, files, message, remove)
    git(repo, "update-ref", f"refs/heads/{branch}", sha)
    return sha


def extract_commit(repo, commit, dest):
    dest = Path(dest)
    if dest.exists():
        shutil.rmtree(dest)
    dest.mkdir(parents=True)
    archive = subprocess.run(
        ["git", "-C", str(repo), "archive", "--format=tar", commit],
        capture_output=True,
    )
    if archive.returncode:
        raise RuntimeError(f"git archive failed for {commit}")
    with tarfile.open(fileobj=io.BytesIO(archive.stdout)) as handle:
        try:
            handle.extractall(dest, filter="data")
        except TypeError:
            handle.extractall(dest)


def first_parent_range(repo, old, new):
    out = git(
        repo, "rev-list", "--first-parent", "--reverse", f"{old}..{new}"
    ).stdout
    return out.split()


def check_base_green(repo, base, seed, gate_cmd="python3 gate.py"):
    """Independent check: every first-parent base commit passes the gate."""
    head = git(repo, "rev-parse", f"refs/heads/{base}").stdout.strip()
    temp = Path(tempfile.mkdtemp(prefix="swarm-verify-"))
    failures = []
    try:
        for commit in first_parent_range(repo, seed, head):
            extract_commit(repo, commit, temp / "tree")
            result = run(shlex.split(gate_cmd), cwd=temp / "tree", check=False)
            if result.returncode:
                failures.append(
                    (commit, (result.stdout + result.stderr).strip()[-300:])
                )
    finally:
        shutil.rmtree(temp, ignore_errors=True)
    return failures


def seed_sha(repo, branch="main"):
    return git(repo, "rev-parse", f"refs/heads/{branch}").stdout.strip()
