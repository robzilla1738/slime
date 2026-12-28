"""Check native Shop process status, readiness and shutdown over HTTP and TLS."""

import argparse
from contextlib import closing
import json
import os
from pathlib import Path
import select
import socket
import sqlite3
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "bench/v007/shop_demo"))
from verify_extras import _gen_cert_pair, _tls_http_request
from http_client import send_request


def events(stderr):
    return [json.loads(line)["event"] for line in stderr.splitlines() if line.startswith("{")]


def rejected(command, env, code):
    result = subprocess.run(command, env=env, capture_output=True, text=True, timeout=5)
    assert result.returncode == code, result
    # The launcher interprets the first stdout line as the bound port.
    assert not result.stdout and "listening" not in events(result.stderr), result
    if code == 2:
        assert "usage_error" in events(result.stderr), result


def healthy(command, env, ca):
    with subprocess.Popen(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          text=True) as child:
        try:
            assert select.select([child.stdout], [], [], 5)[0], "no Shop readiness line"
            port = int(child.stdout.readline())
            if ca:
                response = _tls_http_request(port, ca, "localhost", b"", "/health", "GET")
            else:
                response = send_request(port, b"", path="/health", method="GET")
            assert response == (200, b'{"ok":true}'), response
            child.terminate()
            _, stderr = child.communicate(timeout=5)
            assert child.returncode == 0, (child.returncode, stderr)
            assert events(stderr) == ["listening", "shutdown"], stderr
            steps = ["main", "db_open", "db_ready", "listen", "listening"] if env.get("SLIME_TRACE_STARTUP") == "1" else []
            assert [line for line in stderr.splitlines() if line.startswith("slime-startup ")] == [
                f"slime-startup {step}" for step in steps
            ]
        finally:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=5)


def verify(binary, work, tls):
    db = work / "orders.db"
    environment = {key: value for key, value in os.environ.items()
                   if not key.startswith(("SLIME_GRANT_", "SLIME_RECORD_"))}
    environment.pop("SLIME_TRACE_STARTUP", None)
    allowed = dict(environment, SLIME_GRANT_DB=str(db), SLIME_GRANT_NET="loopback")
    flags = [binary]
    ca = None
    if tls:
        ca, cert, key = _gen_cert_pair(work, "ca", "server", "localhost")
        flags.extend(["--tls-cert", cert, "--tls-key", key])
    command = [*flags, "--db", db]
    rejected([*command, "--port", "65536"], allowed, 2)
    rejected([*command, "--unknown"], allowed, 2)
    rejected([*flags, "--db", ""], allowed, 2)
    rejected(command, dict(environment, SLIME_GRANT_NET="loopback"), 13)
    assert not db.exists(), "startup created a database without a grant"

    invalid = work / "wrong-schema.db"
    with closing(sqlite3.connect(invalid)) as conn:
        conn.execute("CREATE TABLE balance(wrong_column INTEGER)")
    rejected([*flags, "--db", invalid], dict(allowed, SLIME_GRANT_DB=str(invalid)), 11)
    if tls:
        rejected([binary, "--db", db, "--tls-cert", work / "absent.pem", "--tls-key", key],
                 allowed, 16)
    rejected(command, dict(environment, SLIME_GRANT_DB=str(db)), 13)
    with socket.socket() as occupied:
        occupied.bind(("127.0.0.1", 0))
        occupied.listen()
        rejected([*command, "--port", str(occupied.getsockname()[1])], allowed, 12)

    # Reopen the same store after listener failures and a normal shutdown.
    healthy([*command, "--port", "0"], allowed, ca)
    restart = allowed if tls else dict(allowed, SLIME_TRACE_STARTUP="1")
    healthy([*command, "--port", "0"], restart, ca)
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        assert conn.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
        assert conn.execute("SELECT stock, reserved, ledger FROM balance").fetchall() == [(10, 0, 0)]
    print("PASS", "TLS" if tls else "HTTP", "startup failures, health, SIGTERM and restart")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with Python assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("http", type=Path)
    parser.add_argument("tls", type=Path)
    args = parser.parse_args()
    for binary, tls in [(args.http, False), (args.tls, True)]:
        with tempfile.TemporaryDirectory(prefix="shop-startup-") as directory:
            verify(binary.resolve(), Path(directory).resolve(), tls)
