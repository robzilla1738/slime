"""Drive a native parked_readers server on loopback and emit JSON lines."""

import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import random
import select
import socket
import subprocess
import sys
from time import perf_counter, sleep


def receive_line(server):
    deadline = perf_counter() + 5
    line = bytearray()
    while len(line) < 32:
        remaining = deadline - perf_counter()
        if remaining <= 0 or not select.select([server.stdout], [], [], remaining)[0]:
            raise TimeoutError("server did not report progress")
        byte = os.read(server.stdout.fileno(), 1)
        if byte == b"\n":
            return bytes(line)
        if not byte:
            raise RuntimeError(f"server exited early (status {server.wait(timeout=5)})")
        line.extend(byte)
    raise ValueError("invalid server progress line")


def receive_echo(peer, token):
    reply = bytearray()
    while len(reply) <= len(token):
        data = peer.recv(3)
        if not data:
            break
        reply.extend(data)
    if reply != token:
        raise ValueError(f"expected {token!r} and EOF, got {reply!r}")


def tcp_state(peer):
    # Read the socket before close. tcp_connection_info (Darwin) and
    # tcp_info (Linux) both put the kernel state in the first byte.
    if sys.platform == "darwin":
        option = getattr(socket, "TCP_CONNECTION_INFO", None)
        states = {2: "SYN_SENT", 4: "ESTABLISHED", 5: "CLOSE_WAIT"}
    else:
        option = getattr(socket, "TCP_INFO", None)
        states = {2: "SYN_SENT", 1: "ESTABLISHED", 8: "CLOSE_WAIT"}
    if option is None:
        return "unavailable"
    try:
        state = peer.getsockopt(socket.IPPROTO_TCP, option, 128)[0]
    except OSError as error:
        return str(error)
    return states.get(state, str(state))


def probe(server, address, name, used_ports, sample):
    with socket.socket() as peer:
        peer.settimeout(5)
        start = perf_counter()
        phase = "connect"
        try:
            peer.connect(address)
            sample[f"{name}_connect_ms"] = elapsed_ms(start)
            phase = "greeting"
            peer.sendall(b"\xa5")
            if peer.recv(1) != b"!":
                raise ValueError("missing greeting")
            phase = "echo and EOF"
            peer.sendall(b"OK")
            receive_echo(peer, b"OK")
        except (OSError, ValueError) as error:
            detail = {
                **sample, "probe": name, "phase": phase, "error": str(error),
                "elapsed_ms": elapsed_ms(start), "tcp_state": tcp_state(peer),
                "reused_port": peer.getsockname()[1] in used_ports,
                "server_running": server.poll() is None,
            }
            raise RuntimeError(json.dumps(detail)) from error
        sample[f"{name}_ms"] = elapsed_ms(start)
        port = peer.getsockname()[1]
        sample[f"{name}_reused_port"] = port in used_ports
        used_ports.add(port)


def rss_kib(pid):
    return int(subprocess.check_output(["ps", "-p", str(pid), "-o", "rss="], timeout=5))


def thread_count(pid):
    if sys.platform == "darwin":
        table = subprocess.check_output(["ps", "-M", "-p", str(pid)], timeout=5)
        return len(table.splitlines()) - 1
    return int(subprocess.check_output(["ps", "-p", str(pid), "-o", "nlwp="], timeout=5))


def elapsed_ms(start):
    return round(1000 * (perf_counter() - start), 3)


def measure(server, readers):
    address = ("127.0.0.1", int(receive_line(server)))
    with ExitStack() as clients:
        peers = []
        start = perf_counter()
        # Keep the listen backlog out of the measurement. Greeted peers
        # remain connected while subsequent batches enter their reads.
        for start_index in range(0, readers, 64):
            for i in range(start_index, min(start_index + 64, readers)):
                peer = clients.enter_context(socket.socket())
                peer.settimeout(5)
                peer.connect(address)
                peer.sendall(b"\xa5")
                peers.append((peer, i.to_bytes(2, "big")))
            for i, (peer, _) in enumerate(peers[start_index:], start_index):
                try:
                    greeting = peer.recv(1)
                except TimeoutError as error:
                    raise TimeoutError(f"reader {i} timed out after {elapsed_ms(start)} ms") from error
                if greeting != b"!":
                    raise ValueError(f"reader {i} missing greeting")
        sample = {
            "readers": readers,
            "park_ms": elapsed_ms(start),
            "parked_rss_kib": rss_kib(server.pid),
            "parked_threads": thread_count(server.pid),
        }
        used_ports = {peer.getsockname()[1] for peer, _ in peers}
        probe(server, address, "probe", used_ports, sample)

        random.Random(0).shuffle(peers)
        start = perf_counter()
        for peer, token in peers:
            peer.sendall(token)
        for peer, token in peers:
            receive_echo(peer, token)
        if receive_line(server) != b"drained":
            raise ValueError("first scope did not finish")
        sample["drain_ms"] = elapsed_ms(start)
        sample["reader_state_at_join"] = tcp_state(peers[0][0])
        probe(server, address, "before_close", used_ports, sample)
        start = perf_counter()
    sample["client_close_ms"] = elapsed_ms(start)
    sample["drained_rss_kib"] = rss_kib(server.pid)
    probe(server, address, "after_close", used_ports, sample)
    status = server.wait(timeout=5)
    if status:
        raise RuntimeError(f"server failed (status {status})")
    sample["verified_echoes"] = readers + 3
    return sample


def run(binary, readers):
    env = {**os.environ, "SLIME_GRANT_NET": "loopback"}
    with subprocess.Popen(
        [binary.resolve(), str(readers)], env=env, stdout=subprocess.PIPE
    ) as server:
        try:
            return measure(server, readers)
        finally:
            if server.poll() is None:
                server.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("server", type=Path)
    parser.add_argument("--readers", type=int, default=256)
    parser.add_argument("--baseline", type=Path, help="run four alternating pairs against this server")
    parser.add_argument("--pause", type=int, default=0, help="seconds between paired runs")
    args = parser.parse_args()
    if not 1 <= args.readers <= 4095:
        parser.error("--readers must be between 1 and 4095")
    if args.pause < 0 or (args.pause and not args.baseline):
        parser.error("--pause requires --baseline and a nonnegative interval")
    if not args.baseline:
        print(json.dumps(run(args.server, args.readers)))
        return

    builds = [("baseline", args.baseline), ("candidate", args.server)]
    for pair in range(1, 5):
        if pair > 1:
            sleep(args.pause)
        for label, binary in builds:
            sample = run(binary, args.readers)
            print(json.dumps({"pair": pair, "build": label, **sample}), flush=True)
        builds.reverse()


if __name__ == "__main__":
    main()
