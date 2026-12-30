#!/usr/bin/env python3
"""Local service supervisor with readiness gating, backoff, reload, drain, and rolling switch (Y05)."""

import json
import signal
import subprocess
import tempfile
import time
import urllib.error
import urllib.request
from dataclasses import dataclass, field


@dataclass
class SupervisionPolicy:
    base_backoff_ms: int = 50
    max_backoff_ms: int = 2000
    max_restarts: int = 5
    readiness_timeout_s: float = 5.0
    drain_timeout_s: float = 3.0


@dataclass
class ManagedProcess:
    name: str
    version: str
    cmd: list[str]
    ready_url: str | None = None
    env: dict[str, str] | None = None
    policy: SupervisionPolicy = field(default_factory=SupervisionPolicy)
    proc: subprocess.Popen | None = None
    restarts: int = 0
    jitter_seed: int = 7
    events: list[dict] = field(default_factory=list)
    _log_sink: object | None = field(default=None, init=False, repr=False)

    def _emit(self, event: str, **fields: object) -> None:
        self.events.append({
            "service": self.name,
            "version": self.version,
            "event": event,
            **fields,
        })

    def backoff_ms(self, attempt: int) -> int:
        delay = min(self.policy.max_backoff_ms, self.policy.base_backoff_ms * (2 ** min(attempt, 16)))
        jitter_pct = ((self.jitter_seed ^ (attempt * 2654435761)) % 25)
        jitter = (delay * jitter_pct) // 100
        return int(min(self.policy.max_backoff_ms, delay + jitter))

    def _close_sink(self) -> None:
        if self._log_sink is not None:
            self._log_sink.close()
            self._log_sink = None

    def start(self) -> None:
        if self.proc is not None and self.proc.poll() is None:
            return
        self._close_sink()
        # Use a temporary file sink instead of undrained PIPEs to avoid 64 KiB deadlocks.
        sink = tempfile.TemporaryFile()
        self._log_sink = sink
        self.proc = subprocess.Popen(
            self.cmd,
            env=self.env,
            stdout=sink,
            stderr=subprocess.STDOUT,
        )
        self._emit("started", pid=self.proc.pid)
        if self.ready_url:
            try:
                self.wait_ready(self.policy.readiness_timeout_s)
            except BaseException:
                self.drain_and_stop()
                raise

    def wait_ready(self, timeout_s: float) -> None:
        assert self.ready_url is not None
        deadline = time.monotonic() + timeout_s
        while time.monotonic() < deadline:
            if self.proc is not None and self.proc.poll() is not None:
                raise RuntimeError(f"{self.name} ({self.version}) exited before ready: rc={self.proc.returncode}")
            try:
                with urllib.request.urlopen(self.ready_url, timeout=0.5) as resp:
                    if resp.status == 200:
                        self._emit("ready", url=self.ready_url)
                        return
            except (urllib.error.URLError, TimeoutError, OSError):
                pass
            time.sleep(0.025)
        raise TimeoutError(f"{self.name} ({self.version}) did not become ready within {timeout_s}s")

    def reload(self) -> None:
        if self.proc is None or self.proc.poll() is not None:
            raise RuntimeError(f"{self.name} is not running")
        self.proc.send_signal(signal.SIGHUP)
        self._emit("reload_sent", pid=self.proc.pid)

    def supervise_once(self) -> str:
        """Restart a crashed process up to max_restarts with bounded jittered backoff."""
        if self.proc is None:
            self.start()
            return "started"
        rc = self.proc.poll()
        if rc is None:
            return "running"
        self._close_sink()
        if rc == 0:
            self._emit("stopped_clean", rc=0)
            return "stopped_clean"
        if self.restarts >= self.policy.max_restarts:
            self._emit("circuit_open", rc=rc, restarts=self.restarts)
            return "circuit_open"
        delay_ms = self.backoff_ms(self.restarts)
        self.restarts += 1
        self._emit("restarting", rc=rc, attempt=self.restarts, backoff_ms=delay_ms)
        time.sleep(delay_ms / 1000.0)
        self.proc = None
        self.start()
        return "restarted"

    def drain_and_stop(self) -> int:
        if self.proc is None:
            self._close_sink()
            return 0
        if self.proc.poll() is not None:
            rc = self.proc.returncode
            self._close_sink()
            self._emit("already_exited", rc=rc)
            return rc
        self._emit("draining", pid=self.proc.pid)
        self.proc.send_signal(signal.SIGTERM)
        try:
            rc = self.proc.wait(timeout=self.policy.drain_timeout_s)
            self._close_sink()
            self._emit("stopped", rc=rc, escalated=False)
            return rc
        except subprocess.TimeoutExpired:
            self.proc.kill()
            rc = self.proc.wait(timeout=2.0)
            self._close_sink()
            self._emit("stopped", rc=rc, escalated=True)
            return rc


def roll_version(old: ManagedProcess, new: ManagedProcess) -> list[dict]:
    """Start `new`, gate on readiness (stopping `new` on failure), then drain and stop `old`."""
    transitions: list[dict] = []
    try:
        new.start()
    except BaseException:
        new.drain_and_stop()
        raise
    transitions.append({"transition": "new_ready", "active_version": new.version})
    old_rc = old.drain_and_stop()
    transitions.append({"transition": "old_drained", "old_version": old.version, "exit_code": old_rc})
    return transitions


def dump_events(procs: list[ManagedProcess]) -> str:
    rows = [ev for p in procs for ev in p.events]
    return "\n".join(json.dumps(r, sort_keys=True) for r in rows) + ("\n" if rows else "")
