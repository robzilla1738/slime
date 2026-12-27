"""Prepared statements must survive rollback and rebind every order field."""
import argparse
from contextlib import closing
from pathlib import Path
import shlex
import sqlite3
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "bench/v007/shop"))
from http_client import send_request
from launcher import ServerSpec, launch_server
from model import LedgerModel, ORDER_A, ORDER_B


def verify(binary, tls):
    db = Path(tempfile.mkdtemp(prefix="shop-reuse-")) / "orders.db"
    flags = ""
    request = send_request
    if tls:
        sys.path.insert(0, str(ROOT / "bench/v007/shop_demo"))
        from verify_extras import _gen_cert_pair, _tls_http_request
        ca, crt, key = _gen_cert_pair(db.parent, "ca", "server", "localhost")
        flags = shlex.join(["--tls-cert", str(crt), "--tls-key", str(key), "--tls-ca", str(ca)])

        def request(port, order):
            return _tls_http_request(port, ca, "localhost", order)

    spec = ServerSpec.from_command(
        f"env SLIME_GRANT_NET=loopback SLIME_GRANT_DB={{db}} {shlex.quote(str(binary))} --db {{db}} --port {{port}} {flags}")
    model = LedgerModel()
    with launch_server(spec, db) as server:
        def check(order):
            reply = request(server.port, order)
            expected = model.post(order)
            if reply != expected:
                raise AssertionError((order, reply, expected))
            model.check(db)

        check(ORDER_A)
        # Change the schema on a second connection, forcing SQLite's
        # automatic reprepare. A skipped write is not a successful order.
        with closing(sqlite3.connect(db, isolation_level=None)) as admin:
            for operation, failure in [
                ("INSERT ON receipts", "IGNORE"),
                ("UPDATE ON balance", "IGNORE"),
                ("UPDATE ON balance", "ABORT, 'forced failure'"),
            ]:
                admin.execute(f"CREATE TRIGGER reject BEFORE {operation} BEGIN SELECT RAISE({failure}); END")
                status, payload = request(server.port, ORDER_B)
                if status != 503:
                    raise AssertionError((operation, failure, status, payload))
                model.check(db)
                admin.execute("DROP TRIGGER reject")
                check(ORDER_A)
        check(ORDER_B)
        check({**ORDER_A, "qty": 1})
        check(ORDER_A)
        check(ORDER_B)
        server.proc.terminate()
        if server.proc.wait(timeout=5):
            raise RuntimeError("Shop did not exit cleanly")
    model.check(db)
    print("PASS statement reuse after schema changes, ignored writes, abort, conflict and retry", db)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--tls", action="store_true")
    args = parser.parse_args()
    verify(args.binary.resolve(), args.tls)
