"""Exercise per-message body quotas and a stalled PATCH after a valid reply."""

from pathlib import Path
import os
import socket
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "docs/v0.1.0/evidence/orders/R10"))
from review_pipeline import exchange


def main(slime: str) -> None:
    with tempfile.TemporaryDirectory(prefix="slime-r10-post-pipeline-") as folder_name:
        folder = Path(folder_name)
        with socket.socket() as reservation:
            reservation.bind(("127.0.0.1", 0))
            port = reservation.getsockname()[1]
        fixture = (ROOT / "docs/v0.1.0/evidence/orders/R08/srv1000.slime").read_text()
        fixture = fixture.replace(":18123", f":{port}").replace("60000u64", "350u64")
        fixture = fixture.replace("max_header_bytes = 4096", "max_header_bytes = 256")
        fixture = fixture.replace("max_body_bytes = 4096", "max_body_bytes = 32")
        source = folder / "post_pipeline.slime"
        source.write_text(fixture)
        subprocess.run([slime, "build", source, "--target", "native", "--release",
                        "--out", folder / "out"], check=True, stdout=subprocess.DEVNULL)
        env = dict(os.environ, SLIME_GRANT_NET=f"listen:127.0.0.1:{port}", SLIME_TASK_WORKERS="2")
        app = subprocess.Popen([folder / "out/post_pipeline"], env=env)
        try:
            for _ in range(200):
                try:
                    with socket.create_connection(("127.0.0.1", port), timeout=1):
                        break
                except ConnectionRefusedError:
                    time.sleep(0.02)
            requests = []
            for i in range(12):
                path = f"/body-{i}".encode()
                close = b"close" if i == 11 else b"keep-alive"
                requests.append(b"POST " + path + b" HTTP/1.1\r\nHost: local\r\n"
                                + b"Content-Length: 5\r\nConnection: " + close
                                + b"\r\n\r\nhello")
            replies = exchange(port, b"".join(requests))
            assert replies == [(200, f"/body-{i}".encode()) for i in range(12)], replies
            valid = b"GET /before HTTP/1.1\r\nHost: local\r\nConnection: keep-alive\r\n\r\n"
            partial = b"PATCH /hang HTTP/1.1\r\nHost: local\r\nContent-Length: 5\r\n\r\npart"
            replies = exchange(port, valid + partial)
            assert [status for status, _ in replies] == [200, 504], replies
            assert replies[0][1] == b"/before", replies
            print("12 valid POST bodies, then GET followed by timed-out PATCH: PASS")
        finally:
            app.terminate()
            assert app.wait(timeout=5) == 0


if __name__ == "__main__":
    main(sys.argv[1])
