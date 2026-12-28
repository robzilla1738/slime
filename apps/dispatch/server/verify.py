"""Independent, loopback-only Dispatch client and durable-state oracle."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
import http.client
import json
import os
from pathlib import Path
import select
import socket
import sqlite3
import subprocess
import tempfile
import threading

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
BINARY = ROOT / "target/dispatch/dispatch"
A = dict(id=1, point=7, version=0, x=10, y=10, radius=1)
ORIGIN = "http://127.0.0.1:8790"


def line(p):
    if not select.select([p.stdout], [], [], 8)[0]:
        raise TimeoutError("missing server startup or transaction event")
    event = p.stdout.readline().strip()
    assert event, f"server stopped: {p.poll()}"
    return event


@contextmanager
def server(db, binary=BINARY, large=False):
    args = [binary, "--db", db, "--port", "0"]
    if large:
        args.append("--large")
    env = dict(os.environ, SLIME_GRANT_NET="loopback", SLIME_GRANT_DB=str(db))
    with subprocess.Popen(args, env=env, text=True, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE) as p:
        try:
            port = int(line(p))
            assert port > 1024, f"failed initialization, code {port}"
            yield p, port
        finally:
            if p.poll() is None:
                p.terminate()
                try:
                    p.wait(timeout=4)
                except subprocess.TimeoutExpired:
                    p.kill()
                    raise


def startup(tmp, binary=BINARY):
    db = tmp / "startup.sqlite"
    env = dict(os.environ, SLIME_GRANT_NET="loopback", SLIME_GRANT_DB=str(db))

    def rejected(status, *args, steps=()):
        child_env = dict(env, SLIME_TRACE_STARTUP="1" if steps else "0")
        result = subprocess.run([binary, *args], env=child_env, capture_output=True, timeout=5)
        assert result.returncode == status and not result.stdout, result
        assert [line for line in result.stderr.splitlines() if line.startswith(b"slime-startup ")] == [
            f"slime-startup {step}".encode() for step in steps
        ]

    rejected(2)
    rejected(2, "--db", db, "--port", "65536")
    denied = tmp / "ungranted.sqlite"
    rejected(13, "--db", denied, "--port", "0", steps=("main", "db_open"))
    assert not denied.exists()
    with socket.socket() as occupied:
        occupied.bind(("127.0.0.1", 0))
        occupied.listen()
        rejected(12, "--db", db, "--port", str(occupied.getsockname()[1]),
                 steps=("main", "db_open", "db_ready", "listen"))
    with server(db, binary) as (proc, port):
        assert request(port, "points")[0] == 200
    assert proc.returncode == 0


def request(port, route, data=None, origin=ORIGIN):
    body = data if data is None or isinstance(data, str) else json.dumps(data)
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=8)) as c:
        c.request("GET" if data is None else "POST", "/" + route, body,
                  {"Origin": origin, "Content-Type": "text/plain"})
        with c.getresponse() as r:
            assert r.getheader("Access-Control-Allow-Origin") == ORIGIN
            return r.status, r.read()


def verify_rows(db, state, keys, events):
    with closing(sqlite3.connect(f"file:{db}?mode=ro", uri=True)) as c:
        assert c.execute("pragma integrity_check").fetchone() == ("ok",)
        assert c.execute("select capacity,version from points where id=7").fetchone() == state
        assert c.execute("select id,cancelled from reservations order by id").fetchall() == keys
        assert c.execute("select reservation,kind from outbox order by rowid").fetchall() == events


def race(db):
    with server(db) as (_, left), server(db) as (_, right):
        assert request(left, "reserve", A, "https://example.invalid")[0] == 403
        for invalid in ['{}', '{"id":1,"id":2}', '{"id":01}', '{"id":1,}', '{"id":4294967296}']:
            assert request(left, "cancel", invalid)[0] == 400
        for fields in [dict(point=11), dict(point=3), dict(radius=0), dict(version=1)]:
            assert request(left, "reserve", A | fields)[0] == 409
        assert request(left, "reserve", A | dict(x=32768))[0] == 400
        gate = threading.Barrier(2)

        def reserve(item):
            idx, port = item
            gate.wait(timeout=3)
            return request(port, "reserve", A | dict(id=idx))

        with ThreadPoolExecutor(2) as workers:
            responses = list(workers.map(reserve, [(1, left), (2, right)]))
        assert sorted(status for status, _ in responses) == [201, 409], responses
        receipt = next(body for status, body in responses if status == 201)
        key = json.loads(receipt)["id"]
        assert json.loads(receipt) == dict(id=key, point=7, version=1)
        assert request(right, "reserve", A | dict(id=key, x=9))[0] == 409
        assert request(right, "reserve", A | dict(id=key)) == (201, receipt)
    verify_rows(db, (0, 1), [(key, 0)], [(key, "reserved")])
    with server(db) as (_, port):
        for _ in range(2):
            assert request(port, "cancel", {"id": key})[0] == 200
        assert request(port, "reserve", A | dict(id=key)) == (201, receipt)
        assert request(port, "reserve", A | dict(id=4))[0] == 409
    verify_rows(db, (1, 2), [(key, 1)], [(key, "reserved"), (key, "cancelled")])


def instrument(tmp):
    """Only the test build pauses at boundaries. No fault switches in the shipped app."""
    source = (HERE / "dispatch.slime").read_text()
    start = source.index("fn reserve(")
    end = source.index("fn serve(")
    before, body, after = source[:start], source[start:end], source[end:]
    body = body.replace("uses { Db }", "uses { Db, Process, Console }")
    body = body.replace("uses { Db, Clock }", "uses { Db, Clock, Process, Console }")
    body = body.replace("uses { Net, Http, Clock, Db }", "uses { Net, Http, Clock, Db, Process, Console }")
    markers = {
        "before_begin": "let tx = match conn.begin_tx(dl)",
        "after_begin": "let reply = transact(conn, cmd, cancel, dl)",
        "after_receipt": 'if !change_one(conn, "INSERT INTO outbox VALUES(?,\'reserved\')",',
        "before_commit": "match tx.commit()",
        "after_commit": "Ok(_) => reply,",
    }
    for stage, marker in markers.items():
        assert body.count(marker) == 1, stage
        pause = f'println("{stage}")\nlet _ = Process.stdin_readline()\n'
        replacement = pause + marker if stage != "after_commit" else "Ok(_) => {\n" + pause + "reply },"
        body = body.replace(marker, replacement)
    (tmp / "dispatch.slime").write_text(before + body + after)
    manifest = (HERE / "slime.toml").read_text().replace("../../../packages", str(ROOT / "packages"))
    (tmp / "slime.toml").write_text(manifest)
    command = [os.environ.get("SLIME_BIN", ROOT / "target/release/slime"), "build", tmp,
               "--backend", "native", "--release", "-o", tmp / "out"]
    subprocess.run(command, check=True, stdout=subprocess.DEVNULL)
    return tmp / "out/dispatch", list(markers)


def crash(tmp):
    binary, stages = instrument(tmp)
    for index, target in enumerate(stages):
        db = tmp / f"{target}.sqlite"
        with server(db, binary) as (p, port), ThreadPoolExecutor(1) as workers:
            result = workers.submit(request, port, "reserve", A)
            for stage in stages[:index + 1]:
                assert line(p) == stage
                if target == stage:
                    p.kill()
                    p.wait(timeout=3)
                else:
                    p.stdin.write("continue\n")
                    p.stdin.flush()
            assert isinstance(result.exception(timeout=4), ConnectionError)
        if target == "after_commit":
            verify_rows(db, (0, 1), [(1, 0)], [(1, "reserved")])
        else:
            verify_rows(db, (1, 0), [], [])
        with server(db) as (_, port):
            assert request(port, "reserve", A) == (201, b'{"id":1,"point":7,"version":1}')
        verify_rows(db, (0, 1), [(1, 0)], [(1, "reserved")])


def snapshot_stream(db, port):
    with closing(sqlite3.connect(db, timeout=1)) as writer:
        writer.row_factory = sqlite3.Row
        rows = writer.execute("SELECT id,x,y,capacity,version FROM points ORDER BY id")
        points = [dict(row) for row in rows]
        encoded = json.dumps({"points": points}, separators=(",", ":")).encode()

        # Stop reading after the first page. A WAL writer must be able to commit
        # while the service is backpressured, without changing the last page.
        with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as client:
            client.connect()
            client.sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 65536)
            client.request("GET", "/points", headers={"Origin": ORIGIN})
            with client.getresponse() as response:
                assert response.status == 200 and response.chunked
                assert response.getheader("Access-Control-Allow-Origin") == ORIGIN
                first = response.read(128)
                tail = points[-1]
                writer.execute("UPDATE points SET version=1 WHERE id=?", (tail["id"],))
                writer.commit()
                assert first + response.read() == encoded
        tail["version"] = 1
        assert request(port, "points") == (200, json.dumps({"points": points}, separators=(",", ":")).encode())
        writer.execute("UPDATE points SET version=0 WHERE id=?", (tail["id"],))
        writer.commit()

        # Abort a read and demand a clean retry from the same service.
        with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as client:
            client.request("GET", "/points")
            with client.getresponse() as response:
                assert response.read(128) == encoded[:128]
        assert request(port, "points") == (200, encoded)
        assert request(port, "points", origin="https://example.org")[0] == 403


def large_fixture(db):
    with server(db, large=True) as (_, port):
        snapshot_stream(db, port)
        status, raw = request(port, "points")
        assert status == 200
        points = json.loads(raw)["points"]
        assert len(points) == len({p["id"] for p in points}) == 100003
        for key, (x, y) in enumerate([(10, 10), (10, 10), (0, 0), (32767, 32767), (837, 2049)], 1):
            def rank(p):
                return (p["x"] - x)**2 + (p["y"] - y)**2, p["id"]
            point = min((p for p in points if p["capacity"]), key=rank)
            cmd = dict(id=key, point=point["id"], version=0, x=x, y=y, radius=65535)
            status, receipt = request(port, "reserve", cmd)
            assert status == 201 and json.loads(receipt)["point"] == point["id"], (cmd, status, receipt)
            point["capacity"] -= 1


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Verification requires assertions")
    with tempfile.TemporaryDirectory() as work:
        tmp = Path(work)
        startup(tmp)
        print("PASS Dispatch startup exit codes, grants, port conflict and clean restart")
        race(tmp / "race.sqlite")
        print("PASS two-process race, conflicts, strict commands, retry and cancellation")
        crash(tmp)
        print("PASS five process-death boundaries, restart and independent SQLite inspection")
        large_fixture(tmp / "large.sqlite")
        print("PASS exact streamed snapshot across a WAL write, disconnect/retry, CORS and independent ranking on 100,003 points")
