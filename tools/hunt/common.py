"""Shared subprocess and hashing helpers for the hunt tools."""

from __future__ import annotations

import hashlib
import json
import os
import subprocess
import time
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class CommandResult:
    argv: list[str]
    exit_code: int
    stdout: str
    stderr: str
    elapsed_s: float
    timed_out: bool


def run(argv: list[str], *, cwd: Path | str | None = None, timeout: float = 60.0,
        env: dict[str, str] | None = None, input_text: str | None = None) -> CommandResult:
    started = time.perf_counter()
    merged_env = os.environ.copy()
    if env:
        merged_env.update(env)
    try:
        proc = subprocess.run(
            argv,
            cwd=str(cwd) if cwd is not None else None,
            env=merged_env,
            input=input_text,
            capture_output=True,
            text=True,
            errors="replace",
            timeout=timeout,
        )
        return CommandResult(argv, proc.returncode, proc.stdout, proc.stderr,
                             round(time.perf_counter() - started, 3), False)
    except subprocess.TimeoutExpired as exc:
        stdout = exc.stdout.decode("utf-8", "replace") if isinstance(exc.stdout, bytes) else (exc.stdout or "")
        stderr = exc.stderr.decode("utf-8", "replace") if isinstance(exc.stderr, bytes) else (exc.stderr or "")
        return CommandResult(argv, 124, stdout, stderr, round(time.perf_counter() - started, 3), True)


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path | str) -> str:
    digest = hashlib.sha256()
    with open(path, "rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def write_json(path: Path | str, value) -> None:
    Path(path).parent.mkdir(parents=True, exist_ok=True)
    Path(path).write_text(json.dumps(value, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def read_json(path: Path | str):
    return json.loads(Path(path).read_text(encoding="utf-8"))


def git(repo: Path | str, *args: str, timeout: float = 60.0) -> CommandResult:
    return run(["git", "-C", str(repo), *args], timeout=timeout)


def shrink_text(text: str, still_fails, *, max_attempts: int = 250) -> tuple[str, int]:
    """Line then character delta debugging against a deterministic failure predicate."""
    attempts = 0

    def test(candidate: str) -> bool:
        nonlocal attempts
        if attempts >= max_attempts or not candidate.strip():
            return False
        attempts += 1
        return still_fails(candidate)

    if not test(text):
        return text, 0
    best = text
    for mode in ("lines", "chars"):
        chunk = max(1, len(best) // 2) if mode == "chars" else max(1, len(best.splitlines()) // 2)
        while attempts < max_attempts:
            parts = best.splitlines(keepends=True) if mode == "lines" else list(best)
            if len(parts) <= 1:
                break
            if mode == "chars":
                chunk = min(chunk, max(1, len(parts) // 2))
            else:
                chunk = min(chunk, max(1, len(parts) // 2))
            removed = False
            index = 0
            while index < len(parts) and attempts < max_attempts:
                end = min(len(parts), index + chunk)
                candidate = "".join(parts[:index] + parts[end:])
                if test(candidate):
                    best = candidate
                    removed = True
                    break
                index += chunk
            if not removed:
                if chunk == 1:
                    break
                chunk = max(1, chunk // 2)
    return best, attempts
