"""Process launch & kill-barrier controller decoupled from black-box assertions."""

import json
import os
import select
import shlex
import subprocess
import sys
from collections import deque
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path
import threading
from typing import Iterator

from model import DEFAULT_TIMEOUT_S

HERE = Path(__file__).resolve().parent


@dataclass(frozen=True)
class ServerSpec:
    """Command template for launching either the Python reference or a native binary."""

    argv_template: tuple[str, ...]
    supports_barriers: bool = True
    supports_recovery_stop: bool = True

    @classmethod
    def python_reference(cls, library: Path) -> "ServerSpec":
        return cls(
            argv_template=(
                sys.executable,
                "-B",
                str(HERE / "python_ref_server.py"),
                "--library",
                str(library.resolve()),
                "--db",
                "{db}",
                "--port",
                "{port}",
                "--timeout",
                "{timeout}",
                "--stop",
                "{stop}",
                "--recovery-stop",
                "{recovery_stop}",
            ),
        )

    @classmethod
    def from_command(cls, command: str) -> "ServerSpec":
        parts = tuple(shlex.split(command))
        if not parts:
            raise ValueError("empty --server-cmd")
        return cls(argv_template=parts)

    def render(self, db: Path, port: int, timeout: float, stop: str, recovery_stop: str) -> tuple[list[str], dict[str, str]]:
        mapping = {
            "db": str(db),
            "port": str(port),
            "timeout": str(timeout),
            "stop": stop,
            "recovery_stop": recovery_stop,
        }
        argv = [part.format(**mapping) for part in self.argv_template]
        env = dict(
            os.environ,
            SLIME_SHOP_DB=str(db),
            SLIME_SHOP_PORT=str(port),
            SLIME_SHOP_TIMEOUT=str(timeout),
            SLIME_SHOP_STOP=stop,
            SLIME_SHOP_RECOVERY_STOP=recovery_stop,
        )
        return argv, env


class RunningServer:
    def __init__(self, proc: subprocess.Popen[str], port: int, stderr_tail: deque[str]) -> None:
        self.proc = proc
        self.port = port
        self._stderr_tail = stderr_tail

    def wait_event(self, timeout_s: float = 10.0) -> str:
        if self.proc.stdout is None:
            raise RuntimeError("server stdout pipe missing")
        if not select.select([self.proc.stdout], [], [], timeout_s)[0]:
            raise TimeoutError(f"timed out waiting for server barrier event after {timeout_s}s")
        line = self.proc.stdout.readline()
        if not line:
            stderr = "".join(self._stderr_tail)
            raise RuntimeError(f"server exited unexpectedly with code {self.proc.poll()}\n{stderr}")
        return line.strip()

    def release(self) -> None:
        if self.proc.stdin is None:
            raise RuntimeError("server stdin pipe missing")
        self.proc.stdin.write("go\n")
        self.proc.stdin.flush()

    def kill(self) -> int:
        if self.proc.poll() is None:
            self.proc.kill()
        return self.proc.wait(timeout=5)


def _parse_port(line: str) -> int:
    if line.startswith("{"):
        payload = json.loads(line)
        return int(payload["port"])
    return int(line)


@contextmanager
def launch_server(
    spec: ServerSpec,
    db: Path,
    stop: str = "none",
    recovery_stop: str = "none",
    timeout: float = DEFAULT_TIMEOUT_S,
    port: int = 0,
) -> Iterator[RunningServer]:
    argv, env = spec.render(db, port, timeout, stop, recovery_stop)
    proc = subprocess.Popen(
        argv,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    stderr_tail: deque[str] = deque(maxlen=64)

    def _drain_stderr() -> None:
        if proc.stderr is None:
            return
        for line in proc.stderr:
            stderr_tail.append(line)

    stderr_reader = threading.Thread(target=_drain_stderr, daemon=True)
    stderr_reader.start()
    server = RunningServer(proc, 0, stderr_tail)
    try:
        if recovery_stop == "none":
            line = server.wait_event()
            server.port = _parse_port(line)
        yield server
    except Exception:
        if proc.poll() is None:
            proc.kill()
        proc.wait(timeout=5)
        stderr_reader.join(timeout=1.0)
        raise
    finally:
        if proc.poll() is None:
            proc.kill()
        proc.wait(timeout=5)
        stderr_reader.join(timeout=1.0)
