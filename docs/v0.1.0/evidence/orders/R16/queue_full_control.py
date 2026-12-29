#!/usr/bin/env python3
"""Demonstrate the macOS loopback listen-queue limit without Slime."""

import json
import os
from pathlib import Path
import socket
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[5] / "bench" / "v010"))
from parked_readers import server_diagnostics, tcp_state


def main():
    listener = socket.socket()
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("127.0.0.1", 0))
    listener.listen(1024)
    port = listener.getsockname()[1]
    clients = []
    results = []
    boundary = []
    timeouts = 0
    for attempt in range(1, 513):
        client = socket.socket()
        client.settimeout(0.2)
        try:
            client.connect(("127.0.0.1", port))
            outcome = "connected"
        except (TimeoutError, OSError) as error:
            outcome = type(error).__name__
            timeouts += 1
        clients.append(client)
        state = tcp_state(client)
        results.append({"attempt": attempt, "outcome": outcome, "client_state": state})
        diagnostics = server_diagnostics(os.getpid(), port)
        if attempt in (1, 126, 127, 128, 129, 130) or outcome != "connected":
            boundary.append({
                "attempt": attempt, "outcome": outcome, "client_state": state,
                "listener": diagnostics["listener"],
                "server_endpoint_states": diagnostics["server_endpoint_states"],
            })
        if timeouts >= 2:
            break
    output = {
        "readers": len(results),
        "connected": sum(1 for row in results if row["outcome"] == "connected"),
        "timeouts": timeouts,
        "boundary": boundary,
        "host_abort_symptom": "client remains SYN_SENT; listener stays alive with full queue",
    }
    print(json.dumps(output))
    for client in clients:
        client.close()
    listener.close()


if __name__ == "__main__":
    main()
