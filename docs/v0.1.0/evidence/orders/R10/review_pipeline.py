"""Independent checks for per-message quotas and default body timeouts."""
from pathlib import Path
import os
import socket
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[5]


def exchange(port, wire):
    with socket.create_connection(("127.0.0.1", port), timeout=4) as conn:
        conn.sendall(wire)
        data = bytearray()
        while part := conn.recv(4096):
            data.extend(part)
    replies = []
    while data:
        header, sep, rest = data.partition(b"\r\n\r\n")
        assert sep, "truncated HTTP headers"
        status = int(header.split()[1])
        lengths = [int(h.split(b":")[1]) for h in header.lower().splitlines()
                   if h.startswith(b"content-length:")]
        assert len(lengths) == 1 and len(rest) >= lengths[0], (header, rest)
        n = lengths[0]
        replies.append((status, bytes(rest[:n])))
        data = rest[n:]
    return replies


def verify(port):
    paths = [f"/piece-{i}".encode() for i in range(12)]
    requests = [b"GET " + p + b" HTTP/1.1\r\nHost: local\r\nConnection: "
                + (b"close" if p == paths[-1] else b"keep-alive") + b"\r\n\r\n" for p in paths]
    assert all(len(r) < 256 for r in requests)
    assert sum(map(len, requests)) > 256 + 32 + 16
    assert exchange(port, requests[-1]) == [(200, paths[-1])]
    body = b"POST /partial HTTP/1.1\r\nHost: local\r\nContent-Length: 5\r\n\r\npart"
    late = exchange(port, requests[0] + body)
    group = exchange(port, b"".join(requests))
    print("partial second request", late, "pipelined reads", group, flush=True)
    assert group == [(200, p) for p in paths], "quota charged to unrelated requests"
    assert [s for s, _ in late] == [200, 504] and late[0][1] == paths[0], "wrong timeout"
    assert exchange(port, requests[-1]) == [(200, paths[-1])]


def main():
    with tempfile.TemporaryDirectory(prefix="slime-r10-pipeline-") as tmp:
        folder = Path(tmp)
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
        fixture = (ROOT / "docs/v0.1.0/evidence/orders/R08/srv1000.slime").read_text()
        fixture = fixture.replace(":18123", f":{port}").replace("60000u64", "350u64")
        fixture = fixture.replace("max_header_bytes = 4096", "max_header_bytes = 256")
        fixture = fixture.replace("max_body_bytes = 4096", "max_body_bytes = 32")
        source = folder / "pipeline.slime"
        source.write_text(fixture)
        subprocess.run([sys.argv[1], "build", source, "--target", "native", "--release",
                        "--out", folder / "out"], check=True, stdout=subprocess.DEVNULL)
        env = dict(os.environ, SLIME_GRANT_NET=f"listen:127.0.0.1:{port}", SLIME_TASK_WORKERS="2")
        app = subprocess.Popen([folder / "out/pipeline"], env=env)
        try:
            for _ in range(200):
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=1):
                        break
                except ConnectionRefusedError:
                    time.sleep(.02)
            verify(port)
        finally:
            app.terminate()
            try:
                assert app.wait(timeout=5) == 0
            except subprocess.TimeoutExpired:
                app.kill()
                app.wait()
                raise


if __name__ == "__main__":
    main()
