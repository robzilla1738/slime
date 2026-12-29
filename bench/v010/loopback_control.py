"""Time loopback connects before and after closing many clients, without Slime."""

import argparse
from contextlib import ExitStack
import json
import socket
from time import perf_counter

from parked_readers import elapsed_ms, tcp_state


def accept_own(listener, client, sample):
    # Ignore local programs that discover and connect to the temporary port.
    source = client.getsockname()
    deadline = perf_counter() + 5
    while (remaining := deadline - perf_counter()) > 0:
        listener.settimeout(remaining)
        peer, address = listener.accept()
        if address == source:
            return peer
        peer.close()
        sample["unrelated"] += 1
    raise TimeoutError("listener did not accept the expected client")


def measure(readers):
    sample = {"clients": readers, "unrelated": 0}
    used_ports = set()
    with socket.socket() as listener:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        listener.bind(("127.0.0.1", 0))
        listener.listen(1024)
        address = listener.getsockname()

        def probe(phase):
            with socket.socket() as client:
                client.settimeout(5)
                start = perf_counter()
                try:
                    client.connect(address)
                except OSError as error:
                    detail = {
                        **sample,
                        "phase": phase,
                        "elapsed_ms": elapsed_ms(start),
                        "tcp_state": tcp_state(client),
                        "reused_port": client.getsockname()[1] in used_ports,
                        "error": str(error),
                    }
                    raise RuntimeError(json.dumps(detail)) from error
                sample[f"{phase}_connect_ms"] = elapsed_ms(start)
                sample[f"{phase}_state"] = tcp_state(client)
                port = client.getsockname()[1]
                sample[f"{phase}_reused_port"] = port in used_ports
                used_ports.add(port)
                # No server application code runs until connect has returned.
                with accept_own(listener, client, sample) as peer:
                    peer.sendall(b"!")
                if client.recv(1) != b"!" or client.recv(1):
                    raise ValueError(f"invalid {phase} diagnostic reply")

        with ExitStack() as clients:
            readers_open = []
            with ExitStack() as connections:
                for _ in range(readers):
                    client = clients.enter_context(socket.socket())
                    client.settimeout(5)
                    client.connect(address)
                    used_ports.add(client.getsockname()[1])
                    connections.enter_context(accept_own(listener, client, sample))
                    readers_open.append(client)
                probe("parked")
            for client in readers_open:
                if client.recv(1):
                    raise ValueError("expected server EOF")
            probe("before_close")
            start = perf_counter()
        sample["client_close_ms"] = elapsed_ms(start)
        probe("after_close")
    return sample


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--readers", type=int, default=256)
    args = parser.parse_args()
    if not 1 <= args.readers <= 4095:
        parser.error("--readers must be between 1 and 4095")
    print(json.dumps(measure(args.readers)))
