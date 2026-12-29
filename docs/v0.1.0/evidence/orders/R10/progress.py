"""Loopback-only, process-level checks for public HTTP serving and W5 timeouts."""
import argparse
from contextlib import closing, contextmanager, ExitStack
from http.client import HTTPConnection, HTTPResponse
import json
import os
from pathlib import Path
import select
import socket
import sqlite3
import subprocess
from time import monotonic, sleep

LOCAL = "127.0.0.1"
DEADLINE_MS = 150


def require(ok, detail):
    if not ok:
        raise AssertionError(detail)


def connect(port):
    return socket.create_connection((LOCAL, port), timeout=10)


@contextmanager
def process(binary, args, workers, database=None, cpus=()):
    env = dict(os.environ, SLIME_GRANT_NET="loopback", SLIME_TASK_WORKERS=str(workers))
    if database:
        env["SLIME_GRANT_DB"] = str(database)
    cmd = [binary, *args]
    if cpus:
        cmd = ["taskset", "-c", ",".join(map(str, cpus)), *cmd]
    with subprocess.Popen(cmd, stdout=subprocess.PIPE, env=env) as child:
        try:
            yield child
        finally:
            child.terminate()
            try:
                child.wait(10)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
                raise
            require(child.returncode == 0, f"unclean shutdown {child.returncode}")


@contextmanager
def server(binary, workers, cpus=(), mode=None):
    with socket.socket() as probe:
        probe.bind((LOCAL, 0))
        port = probe.getsockname()[1]
    args = [f"{LOCAL}:{port}"]
    if mode:
        args.append(mode)
    with process(binary, args, workers, cpus=cpus) as child:
        until = monotonic() + 5
        while child.poll() is None and monotonic() < until:
            try:
                with connect(port):
                    break
            except ConnectionRefusedError:
                sleep(0.01)
        else:
            raise RuntimeError("HTTP server did not listen")
        if cpus:
            tasks = Path(f"/proc/{child.pid}/task")
            for task in tasks.iterdir():
                require(os.sched_getaffinity(int(task.name)) <= set(cpus), "unexpected CPU affinity")
        yield port


def request(path, payload=b"", keep=False):
    mode = "keep-alive" if keep else "close"
    return (
        f"POST {path} HTTP/1.1\r\nHost: {LOCAL}\r\nConnection: {mode}\r\n"
        f"Content-Type: application/json\r\nContent-Length: {len(payload)}\r\n\r\n"
    ).encode() + payload


def reply(sock, expected):
    with HTTPResponse(sock) as response:
        response.begin()
        data = response.read()
        require(response.status == expected, (response.status, expected, data[:100]))
        require(len(data) == int(response.getheader("Content-Length")), "short response")
        return data


def fast(client, path):
    before = monotonic()
    client.request("GET", path)
    response = client.getresponse()
    data = response.read()
    require(response.status == 200 and data == path.encode(), (path, response.status, data[:64]))
    return (monotonic() - before) * 1000


def p99(samples):
    return sorted(samples)[(99 * len(samples) - 1) // 100]


def slow_handlers(port):
    with ExitStack() as stack:
        notices = stack.enter_context(socket.socket())
        notices.bind((LOCAL, 0))
        notices.listen()
        notices.settimeout(4)
        mark = notices.getsockname()[1].to_bytes(2, "big")
        clients = [stack.enter_context(connect(port)) for _ in range(2)]
        for client in clients:
            client.sendall(request("/slow", mark))
        # Both handlers must signal from inside handle() before any fast call.
        start = monotonic()
        for _ in clients:
            notices.accept()[0].close()
        latency = []
        with closing(HTTPConnection(LOCAL, port, timeout=8)) as client:
            for i in range(100):
                latency.append(fast(client, f"/fast-{i}"))
        elapsed = monotonic() - start
        ready = select.select(clients, [], [], 0)[0]
        print(f"two slow handlers: fast p99={p99(latency):.3f} ms, all fast={elapsed:.3f}s", flush=True)
        require(not ready and p99(latency) < 100, "fast requests overtaken by slow replies")
        for client in clients:
            require(reply(client, 200) == b"/slow", "slow reply corrupted")
        require(3 <= monotonic() - start + 0.005, "slow handlers returned early")


def first_byte_deadline(port):
    with connect(port) as client:
        sleep(0.06)
        start = monotonic()
        client.sendall(b"P")
        reply(client, 504)
        elapsed = (monotonic() - start) * 1000
        require(elapsed >= DEADLINE_MS - 1, f"idle consumed upload budget: {elapsed:.2f} ms")
        print(f"deadline from first byte={elapsed:.2f} ms after 60 ms of idle", flush=True)


def shared_handler(port):
    # Another connection must be able to signal a waiting handler through
    # state retained by a non-Copy App even with one worker.
    for _ in range(50):
        with connect(port) as waiting, connect(port) as signal:
            waiting.sendall(request("/wait"))
            signal.sendall(request("/signal"))
            require(reply(signal, 200) == b"/signal", "signal not delivered")
            require(reply(waiting, 200) == b"/wait", "shared handler starved")
    print("shared channel handoffs=50 workers=1", flush=True)


def admission(port):
    # Hold a full admission window open. A socket past the limit must get
    # explicit backpressure and the window must recover after disconnects.
    with ExitStack() as stack:
        for i in range(1100):
            s = stack.enter_context(connect(port))
            s.sendall(b"GET /pending HTTP/1.1\r\n")
            if i == 999:
                with closing(HTTPConnection(LOCAL, port, timeout=2)) as client:
                    times = [fast(client, f"/bulk-{j}") for j in range(100)]
                    print(f"1000 slow clients: fast p99={p99(times):.3f} ms", flush=True)
                    require(p99(times) < 100, "slow clients held up new requests")
        with connect(port) as excess:
            reply(excess, 503)
    until = monotonic() + 2
    while True:
        with connect(port) as recovered:
            recovered.sendall(request("/recovered"))
            with HTTPResponse(recovered) as response:
                response.begin()
                if response.status == 200:
                    require(response.read() == b"/recovered", "slot reuse corrupted response")
                    break
                require(response.status == 503 and monotonic() < until, "admissions not restored")
        sleep(0.01)
    with connect(port) as pipeline:
        pipeline.sendall(request("/first", keep=True) + request("/second"))
        data = pipeline.makefile("rb")
        with data:
            wire = data.read()
        require(wire.count(b"HTTP/1.1 200 ") == 2 and b"/firstHTTP/1.1" in wire
                and wire.endswith(b"/second"), "pipelined replies out of order")


def verify_import(port, rid, total):
    payload = json.dumps({"req_id": rid, "csv": f"{rid},7"}).encode()
    with connect(port) as s:
        s.sendall(request("/import", payload))
        result = json.loads(reply(s, 200))
        require(result == {"req_id": rid, "decisions": [1], "total_cents": str(total)}, result)


def upload_boundaries(port):
    with connect(port) as idle:
        require(idle.recv(1) == b"", "idle connection received unsolicited reply")
    with connect(port) as peer:
        peer.settimeout(1)
        health = b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: keep-alive\r\n\r\n"
        body = request("/import", b'{"req_id":"2","csv":"2,7"}')
        peer.sendall(health + body[:-1])
        with peer.makefile("rb") as wire:
            response = wire.read()
        require(response.startswith(b"HTTP/1.1 200 ") and response.count(b"HTTP/1.1 504 ") == 1
                and b"deadline" in response, "buffered upload must expire after health reply")
    with connect(port) as peer:
        # New body bytes must not extend the first-byte deadline.
        start = monotonic()
        peer.sendall(body[:-20])
        for byte in body[-20:-1]:
            if select.select([peer], [], [], 0.02)[0]:
                break
            peer.sendall(bytes([byte]))
        require(reply(peer, 504) and peer.recv(1) == b"", "trickle timeout")
        require((monotonic() - start) * 1000 < 2 * DEADLINE_MS, "upload deadline restarted")
    partial_uploads(port, orders=True)


def partial_uploads(port, orders):
    latencies = []
    for keep in (False, True):
        packet = request("/import", b'{"req_id":"2","csv":"2,7"}', keep)
        for base in range(1, len(packet), 24):
            with ExitStack() as stack:
                pending = []
                for stop in range(base, min(len(packet), base + 24)):
                    s = stack.enter_context(connect(port))
                    before = monotonic()
                    s.sendall(packet[:stop])
                    pending.append((stop, s, before))
                for stop, s, before in pending:
                    try:
                        body = reply(s, 504)
                        require(not orders or b"deadline" in body, "missing deadline")
                        require(s.recv(1) == b"", "invalid or repeated reply")
                        latencies.append((monotonic() - before) * 1000)
                    except Exception as error:
                        raise AssertionError(f"keep={keep} stopped after {stop} bytes") from error
    print(f"partial uploads={len(latencies)} deadline={DEADLINE_MS} ms observed min/max="
          f"{min(latencies):.2f}/{max(latencies):.2f} ms", flush=True)
    require(min(latencies) >= DEADLINE_MS - 1, "premature timeout")


def uploads(binary, db):
    args = ["--db", db, "--port", "0", "--timeout-ms", str(DEADLINE_MS)]
    with process(binary, args, 4, db) as child:
        require(select.select([child.stdout], [], [], 5)[0], "startup timeout")
        port = json.loads(child.stdout.readline())["port"]
        verify_import(port, "1", 7)
        print("complete import passed", flush=True)
        upload_boundaries(port)
        verify_import(port, "3", 14)
    with closing(sqlite3.connect(f"file:{db}?mode=ro", uri=True)) as conn:
        require(conn.execute("SELECT req_id FROM requests ORDER BY req_id").fetchall()
                == [("1",), ("3",)], "timed-out request stored")
        require(conn.execute("SELECT id FROM orders ORDER BY id").fetchall()
                == [("1",), ("3",)], "unexpected orders")
        require(conn.execute("SELECT total FROM ledger").fetchall() == [(14,)], "ledger changed")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("server", type=Path)
    parser.add_argument("order", type=Path)
    parser.add_argument("directory", type=Path)
    args = parser.parse_args()
    args.directory.mkdir(parents=True)
    failures = []
    try:
        with server(args.server, 1, mode="automatic") as port:
            first_byte_deadline(port)
            shared_handler(port)
            partial_uploads(port, orders=False)
            with connect(port) as client:
                client.sendall(b"GET / HTTP/1.1\r\n")
                reply(client, 408)
        with server(args.server, 1, mode="custom") as port:
            with connect(port) as client:
                client.sendall(request("/partial", b"hello")[:-1])
                reply(client, 408)
        with server(args.server, 4) as port:
            with closing(HTTPConnection(LOCAL, port, timeout=2)) as client:
                fast(client, "/control")
            print("fast control passed", flush=True)
            slow_handlers(port)
            admission(port)
    except Exception as error:
        failures.append(f"serve: {error!r}")
    try:
        uploads(args.order, args.directory / "orders.sqlite")
    except Exception as error:
        failures.append(f"orders: {error!r} cause={error.__cause__!r}")
    require(not failures, failures)


if __name__ == "__main__":
    main()
