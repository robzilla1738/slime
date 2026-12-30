#!/usr/bin/env python3
"""Independent blind adversarial HTTP + SQLite probe for apps/slime_shop (S06)."""

import http.client
import json
import os
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time


def start_shop(binary: str, db_path: str, timeout: str = "1.0"):
    env = os.environ.copy()
    env["SLIME_GRANT_DB"] = os.path.dirname(db_path) + "/"
    env["SLIME_GRANT_NET"] = "loopback"
    proc = subprocess.Popen(
        [binary, "--db", db_path, "--port", "0", "--timeout", timeout],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    port_line = proc.stdout.readline().strip()
    assert port_line.isdigit(), f"bad port line: {port_line!r}"
    return proc, int(port_line)


def req(port: int, method: str, path: str, body: bytes = b""):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    headers = {"Content-Length": str(len(body)), "Content-Type": "application/json"} if body else {}
    conn.request(method, path, body=body, headers=headers)
    resp = conn.getresponse()
    data = resp.read()
    conn.close()
    return resp.status, resp.getheader("Content-Type"), data


def main():
    binary = sys.argv[1]
    with tempfile.TemporaryDirectory(prefix="s06-rev-shop-") as tmp:
        db = os.path.join(tmp, "shop.db")
        proc, port = start_shop(binary, db, timeout="0.8")
        try:
            # 1. Exact idempotent replay with reordered whitespace/keys + conflict 409.
            st, ct, b1 = req(port, "POST", "/checkout", b'{"id": 1, "sku": 101, "qty": 3}')
            assert st == 201 and "application/json" in (ct or ""), (st, ct, b1)
            st, _, b2 = req(port, "POST", "/checkout", b'{ "qty":3, "id":1, "sku":101 }')
            assert st == 201 and b2 == b1, (st, b1, b2)
            st, _, _ = req(port, "POST", "/checkout", b'{"id":1,"sku":101,"qty":2}')
            assert st == 409, st

            # 2. Extra field rejected (json_decode_struct_strict / parse_order_strict) + 413 JSON body.
            st, _, b400 = req(port, "POST", "/checkout", b'{"id":2,"sku":101,"qty":1,"extra":9}')
            assert st == 400 and json.loads(b400)["status"] == 400, (st, b400)
            st, ct413, b413 = req(port, "POST", "/checkout", b"{" + b" " * 5000 + b"}")
            assert st == 413 and "application/json" in (ct413 or "") and json.loads(b413)["status"] == 413, (st, ct413, b413)

            # 3. Half-close / premature disconnect probe + independent SQLite check.
            s = socket.create_connection(("127.0.0.1", port), timeout=5)
            s.sendall(b"POST /checkout HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 27\r\n\r\n")
            s.shutdown(socket.SHUT_WR)
            s.close()
            time.sleep(0.05)

            # 4. Drop receipts table: GET /orders/1 MUST return 503, and GET /state MUST NOT lie with 200 receipts:0!
            con = sqlite3.connect(db)
            assert con.execute("PRAGMA integrity_check").fetchone()[0] == "ok"
            assert con.execute("SELECT stock, reserved, ledger FROM balance WHERE singleton=1").fetchone() == (7, 0, 4500)
            con.execute("DROP TABLE receipts")
            con.commit()
            con.close()

            st_ord, _, _ = req(port, "GET", "/orders/1")
            assert st_ord == 503, f"expected 503 on dropped receipts for GET /orders/1, got {st_ord}"

            st_state, _, b_state = req(port, "GET", "/state")
            assert st_state == 503, (
                f"expected 503 on dropped receipts for GET /state, got {st_state} ({b_state!r})"
            )

            print("PASS s06_review_adversarial (shop HTTP/SQLite)")
        finally:
            proc.terminate()
            proc.wait(timeout=5)


if __name__ == "__main__":
    main()
