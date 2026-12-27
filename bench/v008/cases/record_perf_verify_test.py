"""Small offline controls for the recording-cost verifier."""
from hashlib import sha256
import json
import sqlite3
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from record_perf_verify import check_receipts, timing, verify, wire


class VerifyControls(unittest.TestCase):
    def test_w5_receipt_order(self):
        # Keep each HTTP reply equal to the corresponding database row.
        # A permutation of totals still violates the sole writer order.
        with TemporaryDirectory() as scratch:
            db = Path(scratch) / "service.db"
            exchanges = []
            with closing(sqlite3.connect(db)) as writer:
                writer.executescript("""
                    PRAGMA journal_mode=WAL;
                    CREATE TABLE ledger(id INTEGER, total INTEGER);
                    CREATE TABLE orders(id TEXT, cents INTEGER);
                    CREATE TABLE requests(req_id TEXT, payload_hash TEXT, outcome TEXT);
                    INSERT INTO ledger VALUES (1,2);
                    INSERT INTO orders VALUES ('1',1),('2',1);
                """)
                for key in ("1", "2"):
                    body = wire(dict(req_id=key, csv=f"{key},1"))
                    reply = wire(dict(req_id=key, decisions=[1], total_cents=key))
                    exchanges.append((body, 200, reply))
                    digest = sha256(f"{key},1\n".encode()).hexdigest()
                    writer.execute("INSERT INTO requests VALUES(?,?,?)", (key, digest, reply.decode()))
                writer.commit()
            check_receipts(db, "w5", exchanges)
            with closing(sqlite3.connect(db)) as writer:
                writer.execute("UPDATE requests SET rowid=-rowid")
                writer.commit()
            with self.assertRaisesRegex(ValueError, "receipt order"):
                check_receipts(db, "w5", exchanges)

    def test_raw_timings(self):
        metrics = dict(elapsed_ns=10000, shutdown_ns=10, samples_ns=list(range(1, 101)),
                       p99_ns=99, rps=1e7)
        timing(metrics, 100, 1)
        for change in (dict(p99_ns=100), dict(rps=9999999), dict(elapsed_ns=5000, rps=2e7),
                       dict(samples_ns=[1]*99), dict(samples_ns=[-1]*100)):
            with self.assertRaises(ValueError):
                timing(metrics | change, 100, 1)

    def test_missing_arm_and_altered_control(self):
        with TemporaryDirectory() as scratch:
            root = Path(scratch)
            binaries = {name: root / name for name in ("default", "record")}
            binaries["default"].write_bytes(b"stub")
            binaries["record"].write_bytes(b"SLIME_RECORD_OUT")
            plan = dict(service="w5", pairs=5, ladder=[1, 4, 16, 32], smoke=False,
                        warmup=32, measured=1000, binary_sha256={
                            arm: sha256(path.read_bytes()).hexdigest() for arm, path in binaries.items()})
            # A parser that keeps only the last value would accept both plans.
            for key in ("service", "default"):
                raw = json.dumps(plan).replace(f'"{key}":', f'"{key}": "wrong", "{key}":')
                (root / "plan.json").write_text(raw)
                with self.assertRaisesRegex(ValueError, "duplicate recording field"):
                    verify(root, binaries, root / "log")
            (root / "plan.json").write_text(json.dumps(plan | dict(measured=100)))
            with self.assertRaisesRegex(ValueError, "paired protocol"):
                verify(root, binaries, root / "log")
            (root / "plan.json").write_text(json.dumps(plan))
            with self.assertRaisesRegex(ValueError, "missing .*c1-p1-default"):
                verify(root, binaries, root / "log")
            binaries["default"].write_bytes(b"altered")
            with self.assertRaisesRegex(ValueError, "binary hashes"):
                verify(root, binaries, root / "log")


if __name__ == "__main__":
    unittest.main()
