#!/usr/bin/env python3
"""Blind adversarial review tests for PR #520 (S06 HTTP concurrency & error bodies).

Written before reading apps/slime_shop/tests/s06_http_concurrency.py.
"""
from __future__ import annotations

from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import shutil
import signal
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest


ROOT = Path(__file__).resolve().parents[3]
SLIME_BIN = Path(os.environ.get("SLIME_BIN", ROOT / "target" / "release" / "slime"))
SHOP_SRC = ROOT / "apps" / "slime_shop" / "server" / "main.slime"


def recv_http(sock: socket.socket, timeout: float = 5.0) -> tuple[int, dict[str, str], bytes, bool]:
    sock.settimeout(timeout)
    buf = bytearray()
    got_rst = False
    while True:
        try:
            chunk = sock.recv(4096)
        except ConnectionResetError:
            got_rst = True
            break
        if not chunk:
            break
        buf.extend(chunk)
    raw = bytes(buf)
    if not raw:
        return 0, {}, b"", got_rst
    head, _, body = raw.partition(b"\r\n\r\n")
    lines = head.decode("iso-8859-1").split("\r\n")
    parts = lines[0].split(" ")
    status = int(parts[1]) if len(parts) >= 2 and parts[1].isdigit() else 0
    headers = {}
    for line in lines[1:]:
        if ":" in line:
            k, v = line.split(":", 1)
            headers[k.strip().lower()] = v.strip()
    return status, headers, body, got_rst


def start_shop(binary: Path, db_path: Path, timeout_s: float = 1.5) -> tuple[subprocess.Popen[str], int]:
    env = os.environ.copy()
    env["SLIME_GRANT_NET"] = "loopback"
    env["SLIME_GRANT_DB"] = f"{db_path.parent}/"
    proc = subprocess.Popen(
        [str(binary), "--db", str(db_path), "--port", "0", "--timeout", str(timeout_s)],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    assert proc.stdout is not None
    port_line = proc.stdout.readline().strip()
    if not port_line.isdigit():
        err = proc.stderr.read() if proc.stderr else ""
        proc.kill()
        proc.wait(timeout=5.0)
        if proc.stdout:
            proc.stdout.close()
        if proc.stderr:
            proc.stderr.close()
        raise RuntimeError(f"shop failed to print port: {port_line!r} stderr={err!r}")
    return proc, int(port_line)


def stop_shop(proc: subprocess.Popen[str]) -> tuple[int, str]:
    if proc.poll() is None:
        proc.send_signal(signal.SIGTERM)
    try:
        _, stderr = proc.communicate(timeout=5.0)
    except subprocess.TimeoutExpired:
        proc.kill()
        _, stderr = proc.communicate(timeout=5.0)
    return proc.returncode, stderr


class ReviewCedarS06Adversarial(unittest.TestCase):
    tmp_dir: Path
    shop_bin: Path

    @classmethod
    def setUpClass(cls) -> None:
        if not SLIME_BIN.is_file():
            raise RuntimeError(f"SLIME_BIN not found: {SLIME_BIN}")
        cls.tmp_dir = Path(tempfile.mkdtemp(prefix="s06-cedar-"))
        out_dir = cls.tmp_dir / "shop_out"
        out_dir.mkdir()
        cache_dir = cls.tmp_dir / "cache"
        cache_dir.mkdir()
        env = os.environ.copy()
        env["SLIME_CACHE_DIR"] = str(cache_dir)
        res = subprocess.run(
            [
                str(SLIME_BIN),
                "build",
                "apps/slime_shop/server/main.slime",
                "--target",
                "native",
                "--release",
                "--out",
                str(out_dir),
            ],
            cwd=ROOT,
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        if res.returncode != 0:
            raise RuntimeError(f"shop build failed:\n{res.stderr}\n{res.stdout}")
        bins = [p for p in out_dir.iterdir() if p.is_file() and os.access(p, os.X_OK)]
        if not bins:
            raise RuntimeError("shop build produced no executable")
        cls.shop_bin = bins[0]

    @classmethod
    def tearDownClass(cls) -> None:
        shutil.rmtree(cls.tmp_dir, ignore_errors=True)

    def test_write_error_to_stream_all_codes_exact_content_length(self) -> None:
        prog = self.tmp_dir / "err_probe.slime"
        prog.write_text(
            """use std.http.{write_error_to_stream}

pub fn main() -> i32 uses { Net, Http, Clock, Process, Console } {
    let listener = match Net.tcp_listen(SockAddr.loopback(0u32)) {
        Ok(l) => l,
        Err(_) => { return 1i32 }
    }
    let port = match listener.local_addr() {
        Ok(a) => a.port(),
        Err(_) => { let _ = listener.close(); return 2i32 }
    }
    println(port)
    let codes = [400u32, 404u32, 413u32, 429u32, 503u32, 504u32, 599u32]
    let mut i = 0usize
    while i < codes.len() {
        match listener.accept(Clock.deadline_after_ns(5000000000u64)) {
            Ok(pair) => {
                let (mut s, _) = pair
                write_error_to_stream(mut s, codes[i], 1000u64)
                let _ = s.shutdown_write()
                let _ = s.close()
            }
            Err(_) => { let _ = listener.close(); return 3i32 }
        }
        i = i + 1usize
    }
    let _ = listener.close()
    0i32
}
""",
            encoding="utf-8",
        )
        out_dir = self.tmp_dir / "err_probe_out"
        out_dir.mkdir(exist_ok=True)
        res = subprocess.run(
            [str(SLIME_BIN), "build", str(prog), "--target", "native", "--release", "--out", str(out_dir)],
            cwd=ROOT,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res.returncode, 0, res.stderr + res.stdout)
        probe_bin = [p for p in out_dir.iterdir() if p.is_file() and os.access(p, os.X_OK)][0]
        env = os.environ.copy()
        env["SLIME_GRANT_NET"] = "loopback"
        proc = subprocess.Popen([str(probe_bin)], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env)
        assert proc.stdout is not None
        port = int(proc.stdout.readline().strip())
        expected = [
            (400, b"Bad Request\n"),
            (404, b"Not Found\n"),
            (413, b"Payload Too Large\n"),
            (429, b"Too Many Requests\n"),
            (503, b"Service Unavailable\n"),
            (504, b"Gateway Timeout\n"),
            (599, b"Error\n"),
        ]
        try:
            for code, want_body in expected:
                with socket.create_connection(("127.0.0.1", port), timeout=5.0) as s:
                    status, headers, body, got_rst = recv_http(s)
                    self.assertFalse(got_rst, f"RST on status {code}")
                    self.assertEqual(status, code)
                    self.assertEqual(headers.get("content-type"), "text/plain; charset=utf-8")
                    self.assertEqual(int(headers.get("content-length", "-1")), len(want_body))
                    self.assertEqual(body, want_body)
        finally:
            _, err = proc.communicate(timeout=5.0)
        self.assertEqual(proc.returncode, 0, err)

    def test_slowloris_fast_path_and_cap_64_overflow_including_large_body(self) -> None:
        db = self.tmp_dir / "cap.db"
        proc, port = start_shop(self.shop_bin, db, timeout_s=2.0)
        slow_socks: list[socket.socket] = []
        try:
            for i in range(64):
                s = socket.create_connection(("127.0.0.1", port), timeout=5.0)
                s.sendall(b"POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\n")
                slow_socks.append(s)
            # Let the reactor admit all 64 slots.
            time.sleep(0.15)

            # 65th small GET must return 503 cleanly without RST.
            t0 = time.monotonic()
            with socket.create_connection(("127.0.0.1", port), timeout=5.0) as extra:
                extra.sendall(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                status, _, body, got_rst = recv_http(extra)
                elapsed_ms = (time.monotonic() - t0) * 1000.0
            self.assertEqual(status, 503, f"expected 503 at cap 64+1, got {status} body={body!r} rst={got_rst}")
            self.assertFalse(got_rst, "small 65th request must not get TCP RST")
            self.assertLess(elapsed_ms, 500.0, f"65th request blocked behind slowloris: {elapsed_ms:.1f}ms")

            # 65th large POST (> 2048 B drain buffer!) must still deliver full 503 without RST.
            big_body = b'{"id":999,"sku":101,"qty":1}' + (b" " * 3500)
            req = (
                f"POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {len(big_body)}\r\n\r\n".encode()
                + big_body
            )
            with socket.create_connection(("127.0.0.1", port), timeout=5.0) as extra_big:
                extra_big.sendall(req)
                status_b, _, body_b, got_rst_b = recv_http(extra_big)
            self.assertEqual(
                status_b,
                503,
                f"expected 503 for 65th large POST, got {status_b} body={body_b!r} rst={got_rst_b}",
            )
            self.assertFalse(got_rst_b, "65th large POST (>2048B) must not trigger TCP RST on 503 close")

            # Wait for slowloris deadlines to expire -> all 64 must receive 504!
            got_504 = 0
            for s in slow_socks:
                st, _, _, _ = recv_http(s, timeout=4.0)
                if st == 504:
                    got_504 += 1
                s.close()
            slow_socks.clear()
            self.assertEqual(got_504, 64, f"expected 64 slowloris sockets to receive 504, got {got_504}")
        finally:
            for s in slow_socks:
                s.close()
            rc, stderr = stop_shop(proc)
        self.assertEqual(rc, 0, stderr)
        self.assertIn('"event":"shutdown"', stderr)

    def test_partial_headers_half_close_overflow_and_concurrent_checkout_consistency(self) -> None:
        db = self.tmp_dir / "conc.db"
        proc, port = start_shop(self.shop_bin, db, timeout_s=3.0)
        slow_socks: list[socket.socket] = []
        try:
            # Keep 12 slowloris connections open throughout the entire test.
            for _ in range(12):
                s = socket.create_connection(("127.0.0.1", port), timeout=5.0)
                s.sendall(b"GET /health HTTP/1.1\r\n")
                slow_socks.append(s)

            # Fast /health must not stall behind slowloris.
            t0 = time.monotonic()
            with socket.create_connection(("127.0.0.1", port), timeout=5.0) as s:
                s.sendall(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                s.shutdown(socket.SHUT_WR)
                st, _, body, rst = recv_http(s)
            self.assertEqual(st, 200)
            self.assertFalse(rst)
            self.assertEqual(json.loads(body), {"ok": True})
            self.assertLess((time.monotonic() - t0) * 1000.0, 250.0)

            # 1-byte-at-a-time partial header + body request must succeed.
            one_order = b'{"id":1,"sku":101,"qty":1}'
            raw_one = (
                f"POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {len(one_order)}\r\n\r\n".encode()
                + one_order
            )
            with socket.create_connection(("127.0.0.1", port), timeout=5.0) as s:
                for i in range(0, len(raw_one), 7):
                    s.sendall(raw_one[i : i + 7])
                    time.sleep(0.002)
                st, _, body, _ = recv_http(s)
            self.assertEqual(st, 201, body)

            # Half-closed POST /checkout must return 499 and NOT commit order 2.
            hc_body = b'{"id":2,"sku":101,"qty":1}'
            hc_req = (
                f"POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {len(hc_body)}\r\n\r\n".encode()
                + hc_body
            )
            with socket.create_connection(("127.0.0.1", port), timeout=5.0) as s:
                s.sendall(hc_req)
                s.shutdown(socket.SHUT_WR)
                st, _, _, _ = recv_http(s)
            self.assertEqual(st, 499)

            # Oversized body (> MAX_RAW_REQ + 1024) must return 413 cleanly.
            with socket.create_connection(("127.0.0.1", port), timeout=5.0) as s:
                s.sendall(b"POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 15000\r\n\r\n" + (b"x" * 15000))
                st, _, _, _ = recv_http(s)
            self.assertEqual(st, 413)

            # 20 concurrent orders (ids 10..29) competing for remaining stock=9.
            def submit(oid: int) -> int:
                payload = json.dumps({"id": oid, "sku": 101, "qty": 1}).encode()
                req = (
                    f"POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {len(payload)}\r\n\r\n".encode()
                    + payload
                )
                with socket.create_connection(("127.0.0.1", port), timeout=5.0) as cs:
                    cs.sendall(req)
                    code, _, _, _ = recv_http(cs)
                    return code

            with ThreadPoolExecutor(max_workers=20) as ex:
                codes = list(ex.map(submit, range(10, 30)))
            self.assertEqual(codes.count(201), 9, f"expected 9 commits, got {sorted(codes)}")
            self.assertEqual(codes.count(409), 11, f"expected 11 conflicts, got {sorted(codes)}")

            with socket.create_connection(("127.0.0.1", port), timeout=5.0) as s:
                s.sendall(b"GET /state HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                st, _, body, _ = recv_http(s)
            self.assertEqual(st, 200)
            self.assertEqual(json.loads(body), {"stock": 0, "reserved": 0, "ledger": 15000, "receipts": 10})

            with socket.create_connection(("127.0.0.1", port), timeout=5.0) as s:
                s.sendall(b"GET /metrics HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
                st, _, body, _ = recv_http(s)
            self.assertEqual(st, 200)
            metrics = json.loads(body)
            self.assertEqual(metrics["committed"], 10)
            self.assertEqual(metrics["abandoned"], 1)  # half-closed order 2
        finally:
            for s in slow_socks:
                s.close()
            rc, stderr = stop_shop(proc)
        self.assertEqual(rc, 0, stderr)
        self.assertIn('"event":"shutdown"', stderr)

        # Verify SQLite directly agrees.
        conn = sqlite3.connect(str(db))
        try:
            bal = conn.execute("SELECT stock, reserved, ledger FROM balance WHERE singleton=1").fetchone()
            cnt = conn.execute("SELECT COUNT(*) FROM receipts").fetchone()[0]
            order2 = conn.execute("SELECT COUNT(*) FROM receipts WHERE id=2").fetchone()[0]
        finally:
            conn.close()
        self.assertEqual(bal, (0, 0, 15000))
        self.assertEqual(cnt, 10)
        self.assertEqual(order2, 0)


if __name__ == "__main__":
    unittest.main()
