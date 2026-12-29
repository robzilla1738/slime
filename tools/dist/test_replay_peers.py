"""Check that only the isolated replay listener excludes unrelated traffic."""
import http.client
import os
from pathlib import Path
import select
import socket
import subprocess
import sys
import tempfile

HOST = "127.0.0.1"
GET = b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"


def response(client, port):
    client.settimeout(5)
    client.connect((HOST, port))
    client.sendall(GET)
    with http.client.HTTPResponse(client) as reply:
        reply.begin()
        return reply.status, reply.read()


def exercise(binary, work, mode):
    db = work / (mode + ".db")
    recording = work / (mode + ".slimerun")
    with socket.socket() as reserve:
        reserve.bind((HOST, 0))
        port = reserve.getsockname()[1]
    env = dict(PATH=os.environ["PATH"], SLIME_GRANT_NET="loopback", SLIME_GRANT_DB=str(db))
    if mode != "ordinary":
        env["SLIME_RECORD_OUT"] = str(recording)
    if mode in ("private", "other-listener"):
        env["SLIME_REPLAY_LISTENER"] = str(port if mode == "private" else 1)

    with socket.socket() as client:
        client.bind((HOST, 0))
        Path(str(recording) + ".peer").write_bytes(client.getsockname()[1].to_bytes(2, "big"))
        args = [binary, "--port", str(port), "--db", db]
        with subprocess.Popen(args, stdout=subprocess.PIPE, env=env, cwd=work) as server:
            try:
                if not select.select([server.stdout], [], [], 10)[0] or int(server.stdout.readline()) != port:
                    raise RuntimeError(f"{mode} listener did not start")
                with socket.socket() as stray:
                    try:
                        other = response(stray, port)
                    except (ConnectionResetError, BrokenPipeError, http.client.RemoteDisconnected):
                        other = None
                expected = (404, b'{"status":404}')
                if other != (None if mode == "private" else expected):
                    raise AssertionError(f"{mode}: unrelated client received {other}")
                actual = response(client, port)
                if actual != expected:
                    raise AssertionError(f"{mode}: registered client received {actual}")
            finally:
                server.terminate()
                server.wait(timeout=5)
    print(f"Dispatch peer control passed for {mode}", flush=True)


def main(slime):
    with tempfile.TemporaryDirectory(prefix="slime-replay-peers-") as temp:
        work = Path(temp)
        subprocess.run([slime, "new", "example", "--template", "dispatch"], cwd=work, check=True)
        subprocess.run([slime, "build", "example/apps/dispatch/server", "--offline", "--release",
                        "--record-runtime", "--out", "build"], cwd=work, check=True,
                       stdout=subprocess.DEVNULL)
        for mode in ("ordinary", "recorded", "other-listener", "private"):
            exercise(work / "build/dispatch", work, mode)


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
