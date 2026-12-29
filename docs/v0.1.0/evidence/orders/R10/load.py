"""Matched HTTP latency and sustained CPU throughput on a pinned Linux server."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import select
import socket
from statistics import median
from threading import Barrier
from time import monotonic

from progress import LOCAL, connect, fast, p99, reply, request, require, server


def latency(port, blocked):
    with closing(HTTPConnection(LOCAL, port, timeout=3)) as client:
        for _ in range(50):
            fast(client, "/warm")
        with socket.socket() as notices, connect(port) as peer:
            notices.bind((LOCAL, 0))
            notices.listen()
            notices.settimeout(2)
            payload = notices.getsockname()[1].to_bytes(2, "big")
            if blocked:
                peer.sendall(request("/block", payload))
                notices.accept()[0].close()
            start = monotonic()
            times = [fast(client, f"/fast-{i}") for i in range(100)]
            if blocked:
                require(not select.select([peer], [], [], 0)[0], "blocking handler overtook burst")
                require(reply(peer, 200) == b"/block", "bad blocked response")
                require(monotonic() - start >= 0.99, "handler did not wait for one second")
            return times


def compare_latency(binary, cpus):
    samples = {False: [], True: []}
    ratios = []
    with server(binary, 4, cpus) as port:
        for pair in range(10):
            values = {}
            for blocked in ((False, True) if pair % 2 == 0 else (True, False)):
                times = latency(port, blocked)
                values[blocked] = p99(times)
                samples[blocked].extend(times)
            ratios.append(values[True] / values[False])
            print(json.dumps(dict(pair=pair, p99_ms=values, ratio=ratios[-1])), flush=True)
    normal, blocked = p99(samples[False]), p99(samples[True])
    print(json.dumps(dict(pooled_p99=[normal, blocked], ratio=blocked / normal,
                          median_ratio=median(ratios))), flush=True)
    return blocked <= 1.10 * normal and median(ratios) <= 1.10


def sustained(port, seconds):
    # Keep the same request mix and concurrency independent of server cores.
    clients = 16
    start = []
    barrier = Barrier(clients, action=lambda: start.append(monotonic()), timeout=10)

    def load(client):
        payload = bytes(client)
        packet = request("/work", payload, keep=True)
        expected = bytes([((client + 1) * pow(48271, 180000, 2147483647) % 2147483647) % 256])
        count = 0
        with connect(port) as stream, stream.makefile("rb") as reader:
            def exchange():
                stream.sendall(packet)
                require(reader.readline(4096).startswith(b"HTTP/1.1 200 "), "bad status")
                length = None
                while True:
                    field = reader.readline(4096)
                    if field == b"\r\n":
                        break
                    require(field.endswith(b"\r\n"), "short header")
                    if field.lower().startswith(b"content-length:"):
                        length = int(field.split(b":")[1])
                require(length == 1 and reader.read(1) == expected, "bad HTTP work result")

            for _ in range(4):
                exchange()
            barrier.wait()
            until = start[0] + seconds
            while monotonic() < until:
                exchange()
                count += 1
            return count, monotonic()

    with ThreadPoolExecutor(max_workers=clients) as pool:
        rows = list(pool.map(load, range(clients)))
    duration = max(time for _, time in rows) - start[0]
    count = sum(done for done, _ in rows)
    return dict(seconds=duration, completed=count, rps=count/duration)


def scale(binary, cpus):
    results = {cores: [] for cores in range(1, 5)}
    for run in range(3):
        for cores in (range(1, 5) if run % 2 == 0 else range(4, 0, -1)):
            with server(binary, cores, cpus[:cores]) as port:
                row = sustained(port, 5)
                print(json.dumps(dict(run=run, cores=cores, **row)), flush=True)
                results[cores].append(row["rps"])
    rates = {cores: median(values) for cores, values in results.items()}
    ratio = rates[4] / rates[1]
    print(json.dumps(dict(median_rps=rates, speedup=ratio)), flush=True)
    return ratio >= 3


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    available = sorted(os.sched_getaffinity(0))
    require(len(available) >= 4, f"need four available cores, found {available}")
    passed = compare_latency(args.binary, available[:4])
    scaled = scale(args.binary, available)
    require(passed and scaled, f"latency passed={passed} scaling passed={scaled}")
