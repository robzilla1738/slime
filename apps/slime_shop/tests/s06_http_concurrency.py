#!/usr/bin/env python3
"""Regression checks for S06 HTTP error body and Shop non-blocking accept loop."""

import argparse
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile
import time


ERR_PROBE_SLIME = """\
use std.http.{write_error_to_stream}

pub fn main() -> i32 uses { Net, Http, Clock, Console } {
    let l = match Net.tcp_listen(SockAddr.loopback(0u32)) {
        Ok(x) => x,
        Err(_) => { return 1i32 }
    }
    let port = match l.local_addr() {
        Ok(a) => a.port(),
        Err(_) => { let _ = l.close(); return 2i32 }
    }
    println(port)
    let (mut s, _) = match l.accept(Clock.deadline_after_ns(5000000000u64)) {
        Ok(p) => p,
        Err(_) => { let _ = l.close(); return 3i32 }
    }
    let mut rbuf = [0u8; 256]
    let _ = s.read(rbuf.as_slice(), Clock.deadline_after_ns(1000000000u64))
    write_error_to_stream(mut s, 400u32, 1000u64)
    let _ = s.shutdown_write()
    let _ = s.close()
    let _ = l.close()
    0i32
}
"""


def recv_all(sock: socket.socket) -> bytes:
    chunks: list[bytes] = []
    while True:
        data = sock.recv(4096)
        if not data:
            break
        chunks.append(data)
    return b"".join(chunks)


def check_write_error_body(slime_bin: Path, tmp: Path) -> None:
    src = tmp / "err_probe.slime"
    out_dir = tmp / "err_probe_out"
    src.write_text(ERR_PROBE_SLIME, encoding="utf-8")
    subprocess.run(
        [str(slime_bin), "build", str(src), "--target", "native", "--release", "--offline", "--out", str(out_dir)],
        check=True,
    )
    env = os.environ.copy()
    env["SLIME_GRANT_NET"] = "loopback"
    proc = subprocess.Popen(
        [str(out_dir / "err_probe")],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    try:
        port = int(proc.stdout.readline().strip())
        with socket.create_connection(("127.0.0.1", port), timeout=5) as sock:
            sock.sendall(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            raw = recv_all(sock)
        assert b"HTTP/1.1 400 Bad Request\r\n" in raw, raw
        assert b"Content-Type: text/plain; charset=utf-8\r\n" in raw, raw
        assert b"Content-Length: 12\r\n" in raw, raw
        assert raw.endswith(b"\r\n\r\nBad Request\n"), raw
    finally:
        proc.wait(timeout=5)
    print("PASS write_error_to_stream non-empty reason body")


def check_shop_concurrency(shop_bin: Path, tmp: Path) -> None:
    db = tmp / "shop.db"
    env = os.environ.copy()
    env["SLIME_GRANT_NET"] = "loopback"
    env["SLIME_GRANT_DB"] = f"{tmp}/"
    proc = subprocess.Popen(
        [str(shop_bin), "--db", str(db), "--port", "0", "--timeout", "0.6"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    try:
        port = int(proc.stdout.readline().strip())

        # Fast client must not block behind a stalled partial POST.
        with socket.create_connection(("127.0.0.1", port), timeout=5) as slow:
            slow.sendall(b"POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 50\r\n\r\n{\"id\":1")
            time.sleep(0.05)
            t0 = time.perf_counter()
            with socket.create_connection(("127.0.0.1", port), timeout=5) as fast:
                fast.sendall(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                resp = recv_all(fast)
            elapsed_ms = (time.perf_counter() - t0) * 1000.0
            assert resp.startswith(b"HTTP/1.1 200 OK\r\n"), resp
            assert elapsed_ms < 100.0, f"fast client blocked behind slow client: {elapsed_ms:.2f}ms"

            slow_resp = recv_all(slow)
            assert slow_resp.startswith(b"HTTP/1.1 504 "), slow_resp

        # Verify abandoned counter reflects the timed-out client and metrics stay exact.
        with socket.create_connection(("127.0.0.1", port), timeout=5) as met:
            met.sendall(b"GET /metrics HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            raw = recv_all(met)
        body = raw.split(b"\r\n\r\n", 1)[1]
        metrics = json.loads(body)
        assert metrics["accepted"] == 3 and metrics["abandoned"] == 1, metrics

        # Verify MAX_CONNS=64 cap returns 503 promptly to the 65th concurrent client.
        stalled: list[socket.socket] = []
        try:
            for _ in range(64):
                s = socket.create_connection(("127.0.0.1", port), timeout=5)
                s.sendall(b"POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 50\r\n\r\n{")
                stalled.append(s)
            time.sleep(0.05)
            with socket.create_connection(("127.0.0.1", port), timeout=5) as extra:
                extra.sendall(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                extra_resp = recv_all(extra)
            assert extra_resp.startswith(b"HTTP/1.1 503 "), extra_resp
        finally:
            for s in stalled:
                s.close()
        print(f"PASS shop Net.wait concurrency (fast={elapsed_ms:.2f}ms, slow=504, cap64+1=503)")
    finally:
        proc.terminate()
        proc.wait(timeout=5)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("shop_binary", type=Path)
    parser.add_argument("--slime-bin", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="s06-http-conc-") as raw_tmp:
        tmp = Path(raw_tmp)
        check_write_error_body(args.slime_bin.resolve(), tmp)
        check_shop_concurrency(args.shop_binary.resolve(), tmp)
    return 0


if __name__ == "__main__":
    sys.exit(main())
