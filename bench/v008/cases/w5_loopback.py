"""Probe a second loopback listener during the 30-second W5 accept diagnostic."""
import argparse
import json
from pathlib import Path
import socket
import subprocess
import sys
import time


def probe(listener):
    # TCP completes the handshake in the kernel. Accept only after connect
    # returns so the measured time excludes all application-level work.
    with socket.socket() as client:
        client.settimeout(5)
        target = listener.getsockname()
        wall = time.time_ns()
        start = time.monotonic_ns()
        client.connect(target)
        elapsed = time.monotonic_ns() - start
        with listener.accept()[0] as peer:
            peer.settimeout(5)
            if peer.getpeername() != client.getsockname():
                raise RuntimeError("Unexpected loopback peer")
            client.sendall(b"x")
            if peer.recv(1) != b"x":
                raise RuntimeError("Missing probe byte")
            peer.sendall(b"y")
            if client.recv(1) != b"y":
                raise RuntimeError("Missing reply")
        return dict(startMs=wall / 1e6, connectMs=elapsed / 1e6)


def collect(slime, out):
    out.mkdir(parents=True)
    cmd = [sys.executable, "-B", Path(__file__).with_name("w5_peers.py"),
           "--slime", slime, "--out", out / "native"]
    with socket.create_server(("127.0.0.1", 0)) as listener:
        listener.settimeout(5)
        with (out / "probe.jsonl").open("x") as stream, subprocess.Popen(cmd) as run:
            while run.poll() is None:
                sample = probe(listener)
                print(json.dumps(dict(sample, port=listener.getsockname()[1])), file=stream, flush=True)
                time.sleep(.025)
        return run.returncode


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    raise SystemExit(collect(args.slime, args.out))
