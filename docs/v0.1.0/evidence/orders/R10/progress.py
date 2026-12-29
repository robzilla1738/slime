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
def process(binary, args, workers, database=None):
    env = dict(os.environ, SLIME_GRANT_NET="loopback", SLIME_TASK_WORKERS=str(workers))
    if database:
        env["SLIME_GRANT_DB"] = str(database)
    with subprocess.Popen([binary, *args], stdout=subprocess.PIPE, env=env) as child:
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
def server(binary, workers):
    with socket.socket() as probe:
        probe.bind((LOCAL, 0))
        port = probe.getsockname()[1]
    with process(binary, [f"{LOCAL}:{port}"], workers) as child:
        until = monotonic() + 5
        while child.poll() is None and monotonic() < until:
            try:
                with connect(port):
                    break
            except ConnectionRefusedError:
                sleep(0.01)
        else:
            raise RuntimeError("HTTP server did not listen")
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


def verify_import(port, rid, total):
    payload = json.dumps({"req_id": rid, "csv": f"{rid},7"}).encode()
    with connect(port) as s:
        s.sendall(request("/import", payload))
        result = json.loads(reply(s, 200))
        require(result == {"req_id": rid, "decisions": [1], "total_cents": str(total)}, result)


def upload_boundaries(port):
    with connect(port) as idle:
        require(idle.recv(1) == b"", "idle connection received unsolicited reply")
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
                        require(b"deadline" in body and s.recv(1) == b"", "invalid or repeated reply")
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
        with server(args.server, 4) as port:
            with closing(HTTPConnection(LOCAL, port, timeout=2)) as client:
                fast(client, "/control")
            print("fast control passed", flush=True)
            slow_handlers(port)
    except Exception as error:
        failures.append(f"serve: {error!r}")
    try:
        uploads(args.order, args.directory / "orders.sqlite")
    except Exception as error:
        failures.append(f"orders: {error!r} cause={error.__cause__!r}")
    require(not failures, failures)


if __name__ == "__main__":
    main()
