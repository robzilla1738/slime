"""Time loopback connects before and after closing many clients, without Slime."""

import argparse
from contextlib import ExitStack
import json
import os
import socket
from time import perf_counter, sleep

from parked_readers import elapsed_ms, server_diagnostics, tcp_info, tcp_state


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
        port = address[1]
        sample["load_average_before"] = [round(value, 2) for value in os.getloadavg()]

        def probe(phase):
            before = server_diagnostics(os.getpid(), port)
            sample[f"{phase}_listen_queue"] = before["listener"]
            sample[f"{phase}_server_endpoint_states"] = before["server_endpoint_states"]
            with socket.socket() as client:
                client.settimeout(5)
                start = perf_counter()
                try:
                    client.connect(address)
                except OSError as error:
                    try:
                        local_port = client.getsockname()[1] or None
                    except OSError:
                        local_port = None
                    detail = {
                        **sample,
                        "phase": phase,
                        "elapsed_ms": elapsed_ms(start),
                        "tcp_state": tcp_state(client),
                        "tcp_info": tcp_info(client),
                        "reused_port": local_port in used_ports if local_port is not None else None,
                        "listen_queue": server_diagnostics(os.getpid(), port)["listener"],
                        "error": str(error),
                    }
                    raise RuntimeError(json.dumps(detail)) from error
                sample[f"{phase}_connect_ms"] = elapsed_ms(start)
                sample[f"{phase}_state"] = tcp_state(client)
                port_used = client.getsockname()[1]
                sample[f"{phase}_reused_port"] = port_used in used_ports
                used_ports.add(port_used)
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
        sample["verified_eofs"] = readers + 3
        sample["fresh_connections"] = readers + 3
        sample["load_average_after"] = [round(value, 2) for value in os.getloadavg()]
    return sample


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--readers", type=int, default=256)
    parser.add_argument("--repetitions", type=int, default=1)
    parser.add_argument("--pause", type=int, default=0)
    args = parser.parse_args()
    if not 1 <= args.readers <= 4095:
        parser.error("--readers must be between 1 and 4095")
    if args.repetitions < 1 or args.pause < 0:
        parser.error("--repetitions must be positive and --pause nonnegative")
    for repetition in range(1, args.repetitions + 1):
        if repetition > 1:
            sleep(args.pause)
        sample = measure(args.readers)
        print(json.dumps({
            "repetition": repetition, "pause_s": args.pause, **sample,
        }), flush=True)
