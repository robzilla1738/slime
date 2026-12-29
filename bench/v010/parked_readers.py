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
    if not select.select([server.stdout], [], [], 5)[0]:
        raise TimeoutError("server did not report progress")
    line = server.stdout.readline()
    if not line:
        raise RuntimeError(f"server exited early (status {server.wait(timeout=5)})")
    return line.strip()


def receive_echo(peer, token):
    reply = bytearray()
    while len(reply) <= len(token):
        data = peer.recv(3)
        if not data:
            break
        reply.extend(data)
    if reply != token:
        raise ValueError(f"expected {token!r} and EOF, got {reply!r}")


def connect(peer, address):
    peer.settimeout(5)
    peer.connect(address)
    peer.sendall(b"\xa5")


def probe(address):
    with socket.socket() as peer:
        connect(peer, address)
        if peer.recv(1) != b"!":
            raise ValueError("probe missing greeting")
        peer.sendall(b"OK")
        receive_echo(peer, b"OK")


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
                connect(peer, address)
                peers.append((peer, i.to_bytes(2, "big")))
            for i, (peer, _) in enumerate(peers[start_index:], start_index):
                try:
                    greeting = peer.recv(1)
                except TimeoutError as error:
                    raise TimeoutError(f"reader {i} timed out after {elapsed_ms(start)} ms") from error
                if greeting != b"!":
                    raise ValueError(f"reader {i} missing greeting")
        park_ms = elapsed_ms(start)

        parked_rss = rss_kib(server.pid)
        threads = thread_count(server.pid)
        start = perf_counter()
        probe(address)
        probe_ms = elapsed_ms(start)

        random.Random(0).shuffle(peers)
        start = perf_counter()
        for peer, token in peers:
            peer.sendall(token)
        for peer, token in peers:
            receive_echo(peer, token)
        if receive_line(server) != b"drained":
            raise ValueError("first scope did not finish")
        drain_ms = elapsed_ms(start)
    drained_rss = rss_kib(server.pid)
    probe(address)
    status = server.wait(timeout=5)
    if status:
        raise RuntimeError(f"server failed (status {status})")
    return {
        "readers": readers,
        "verified_echoes": readers + 2,
        "parked_threads": threads,
        "parked_rss_kib": parked_rss,
        "drained_rss_kib": drained_rss,
        "park_ms": park_ms,
        "probe_ms": probe_ms,
        "drain_ms": drain_ms,
    }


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
