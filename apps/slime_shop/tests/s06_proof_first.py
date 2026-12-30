"""S06 proof-first tests for standalone native apps/slime_shop.

Control: GET /orders/1 returns 200 after checkout; GET /orders/999 returns 404.
Proof 1: GET /orders/1 returns 503 (not 404) when the underlying receipts table errors.
Proof 2: GET /metrics increments `rejected` for 400/404/405/409 responses.
"""
import argparse
import json
import sqlite3
import sys
import tempfile
from contextlib import closing
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "bench/v007/shop"))
from http_client import send_request
from launcher import ServerSpec, launch_server
from model import ORDER_A


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve()

    work = Path(tempfile.mkdtemp(prefix="shop-s06-proof-"))
    db = work / "shop.db"
    spec = ServerSpec.from_command(
        f"env SLIME_GRANT_NET=loopback SLIME_GRANT_DB={{db}} {binary} --db {{db}} --port {{port}}"
    )
    failures = []
    with launch_server(spec, db) as server:
        # Control: valid order + missing order
        st, _ = send_request(server.port, ORDER_A)
        assert st == 201, f"control checkout expected 201, got {st}"
        st, _ = send_request(server.port, b"", path="/orders/1", method="GET")
        assert st == 200, f"control GET /orders/1 expected 200, got {st}"
        st, _ = send_request(server.port, b"", path="/orders/999", method="GET")
        assert st == 404, f"control GET /orders/999 expected 404, got {st}"

        # Proof 2: bad payload (400), unknown path (404), wrong method (405), conflict (409)
        assert send_request(server.port, b"{bad")[0] == 400
        assert send_request(server.port, b"", path="/nope", method="GET")[0] == 404
        assert send_request(server.port, b"", path="/checkout", method="GET")[0] == 405
        assert send_request(server.port, {**ORDER_A, "qty": 9})[0] == 409
        st, raw = send_request(server.port, b"", path="/metrics", method="GET")
        assert st == 200
        metrics = json.loads(raw)
        print(f"metrics after 5 rejections: {metrics}")
        if metrics.get("rejected", 0) < 5:
            failures.append(f"proof2: metrics.rejected={metrics.get('rejected')} expected >= 5")

        # Proof 1: schema error on receipts table must return 503, not 404
        with closing(sqlite3.connect(db, isolation_level=None)) as admin:
            admin.execute("DROP TABLE receipts")
        st, body = send_request(server.port, b"", path="/orders/1", method="GET")
        print(f"GET /orders/1 after DROP TABLE receipts: status={st} body={body}")
        if st != 503:
            failures.append(f"proof1: expected 503 on DB error, got {st} ({body})")
        st_state, body_state = send_request(server.port, b"", path="/state", method="GET")
        print(f"GET /state after DROP TABLE receipts: status={st_state} body={body_state}")
        if st_state != 503:
            failures.append(f"proof3: expected 503 on GET /state DB error, got {st_state} ({body_state})")

        server.proc.terminate()
        server.proc.wait(timeout=5)

    if failures:
        for f in failures:
            print("FAIL:", f)
        sys.exit(1)
    print("PASS: all S06 Shop proof-first assertions green")


if __name__ == "__main__":
    main()
