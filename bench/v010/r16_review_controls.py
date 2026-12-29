#!/usr/bin/env python3
"""R16 review controls for the parked_readers driver's failure reports.

Runs parked_readers.py against this file as a fake server and checks the one
JSON failure line:

- queue-full: the listen queue is filled *before* the before_close probe gets
  its echo, so the after_close connect always meets a full queue. The driver
  must report a connect-phase SYN_SENT timeout at queue depth == limit with a
  handshake trace, independent of host load.
- bad-greeting: the after_close probe gets a wrong greeting byte. The driver
  must fail fast in the greeting phase, not time out.

Usage: python3 bench/v010/r16_review_controls.py
"""

import json
import os
import socket
import subprocess
import sys
import time
from pathlib import Path

DRIVER = Path(__file__).with_name("parked_readers.py")


def accept_ok(listener, greeting=b"!", before_reply=None):
    peer, _ = listener.accept()
    if peer.recv(1) != b"\xa5":
        raise ValueError("missing preface")
    peer.sendall(greeting)
    if greeting != b"!":
        time.sleep(30)
    if peer.recv(2) != b"OK":
        raise ValueError("missing token")
    if before_reply:
        before_reply()
    peer.sendall(b"OK")
    peer.close()


def fake_server(readers, mode):
    listener = socket.socket()
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", 0))
    listener.listen(1024)
    print(listener.getsockname()[1], flush=True)
    parked = []
    for _ in range(readers):
        peer, _ = listener.accept()
        if peer.recv(1) != b"\xa5":
            raise ValueError("missing preface")
        peer.sendall(b"!")
        parked.append(peer)
    accept_ok(listener)
    for peer in parked:
        peer.sendall(peer.recv(2))
        peer.close()
    print("drained", flush=True)
    blockers = []

    def fill_queue():
        while True:
            blocker = socket.socket()
            blocker.settimeout(1)
            try:
                blocker.connect(listener.getsockname())
            except OSError:
                blocker.close()
                return
            blockers.append(blocker)

    if mode == "queue-full":
        accept_ok(listener, before_reply=fill_queue)
        time.sleep(30)
    else:
        accept_ok(listener)
        accept_ok(listener, greeting=b"?")


def drive(mode):
    env = {**os.environ, "R16_FAKE_MODE": mode}
    result = subprocess.run(
        [sys.executable, str(DRIVER), str(Path(__file__).resolve()), "--readers", "2", "--label", mode],
        env=env, capture_output=True, text=True, timeout=120,
    )
    lines = [line for line in result.stdout.splitlines() if line.startswith("{")]
    assert result.returncode == 1 and len(lines) == 1, (result.returncode, result.stdout, result.stderr)
    return json.loads(lines[0])


def main():
    mode = os.environ.get("R16_FAKE_MODE")
    if mode:
        fake_server(int(sys.argv[1]), mode)
        return
    full = drive("queue-full")
    queue = full["listen_queue"]
    checks = {
        "outcome failed": full["outcome"] == "failed",
        "after_close probe": full["probe"] == "after_close",
        "connect phase": full["phase"] == "connect",
        "timed out": full["error"] == "timed out",
        "SYN_SENT": full["tcp_state"] == "SYN_SENT",
        "queue full": queue["queue_depth"] == queue["queue_limit"] > 0,
        "listener alive": full["server_running"] is True,
        "handshake trace": len(full["handshake_trace"]) >= 10,
        "~5 s timeout": 4900 <= full["elapsed_ms"] <= 6500,
    }
    bad = drive("bad-greeting")
    checks.update({
        "bad greeting phase": bad["phase"] == "greeting",
        "bad greeting error": bad["error"] == "missing greeting",
        "bad greeting fast": bad["elapsed_ms"] < 1000,
        "bad greeting connected": bad["tcp_state"] in ("ESTABLISHED", "CLOSE_WAIT"),
    })
    failed = [name for name, ok in checks.items() if not ok]
    print(json.dumps({"checks": len(checks), "failed": failed,
                      "queue_full_elapsed_ms": full["elapsed_ms"], "queue": queue,
                      "trace_samples": len(full["handshake_trace"])}))
    raise SystemExit(1 if failed else 0)


if __name__ == "__main__":
    main()
