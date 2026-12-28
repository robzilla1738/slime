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

    def test_protocol_loads_compatibility(self):
        with TemporaryDirectory() as scratch:
            root = Path(scratch)
            binaries = {name: root / name for name in ("default", "record")}
            binaries["default"].write_bytes(b"stub")
            binaries["record"].write_bytes(b"SLIME_RECORD_OUT")
            hashes = {arm: sha256(path.read_bytes()).hexdigest() for arm, path in binaries.items()}
            w5_loads_15 = {str(c): dict(warmup=128, measured=2000 if c in (16, 32) else 1000) for c in (1, 4, 16, 32)}
            w5_loads_30 = {str(c): dict(warmup=128, measured=2000 if c in (16, 32) else (1500 if c == 4 else 1000))
                           for c in (1, 4, 16, 32)}
            shop_loads_30 = {str(c): dict(warmup=100, measured=2000 if c in (1, 32) else 1000)
                             for c in (1, 4, 16, 32)}
            base = dict(service="w5", ladder=[1, 4, 16, 32], smoke=False, binary_sha256=hashes)
            # Legacy n=5, prior n=15 (with or without loads), and current n=30 pass protocol check.
            for plan in (
                base | dict(pairs=5, warmup=32, measured=1000),
                base | dict(pairs=15, warmup=32, measured=1000),
                base | dict(pairs=15, warmup=128, measured=1000, loads=w5_loads_15),
                base | dict(pairs=30, warmup=128, measured=1000, loads=w5_loads_30),
                base | dict(service="shop", pairs=30, warmup=100, measured=1000, loads=shop_loads_30),
            ):
                (root / "plan.json").write_text(json.dumps(plan))
                with self.assertRaisesRegex(ValueError, "missing .*c1-p1-"):
                    verify(root, binaries, root / "log")
            # Mixed/tampered loads keys or legacy counts with loads present are rejected.
            for bad in (
                base | dict(pairs=15, warmup=32, measured=1000, loads=None),
                base | dict(pairs=15, warmup=128, measured=1000, loads=w5_loads_15 | {"32": dict(warmup=128, measured=1000)}),
                base | dict(pairs=30, warmup=128, measured=1000, loads=w5_loads_15),
                base | dict(pairs=30, warmup=128, measured=1000, loads=w5_loads_30 | {"4": dict(warmup=128, measured=1000)}),
            ):
                (root / "plan.json").write_text(json.dumps(bad))
                with self.assertRaisesRegex(ValueError, "paired protocol"):
                    verify(root, binaries, root / "log")

    def test_verify_ignores_tw_drain_stderr_lines(self):
        from unittest.mock import patch
        with TemporaryDirectory() as temp:
            root = Path(temp)
            binaries = {}
            for arm in ("default", "record"):
                p = root / arm
                p.write_bytes(b"SLIME_RECORD_OUT" if arm == "record" else b"plain")
                binaries[arm] = p
            hashes = {arm: sha256(p.read_bytes()).hexdigest() for arm, p in binaries.items()}
            plan = dict(service="shop", binary_sha256=hashes, pairs=5, ladder=[1, 4, 16, 32],
                        warmup=100, measured=1000, smoke=False, shop_phases=False, client="c")
            (root / "plan.json").write_text(json.dumps(plan))
            # Create empty log with only a tw_drain diagnostic line to verify it is filtered out cleanly
            # before JSONL decoding (other rows are asserted in full by the existing test above).
            metric = dict(elapsed_ns=1000, rps=1e9, p99_ns=10, shutdown_ns=1)
            results = {}
            entries = []
            for offset, c in enumerate(plan["ladder"]):
                rows = []
                for pair in range(1, 6):
                    row = {}
                    for arm in (hashes if (offset + pair) % 2 else reversed(hashes)):
                        d = root / f"c{c}-p{pair}-{arm}"
                        d.mkdir()
                        row[arm] = dict(metric, archive=dict(sha256=f"{c:02d}{pair:02d}" + "0" * 60)) if arm == "record" else dict(metric)
                    entries.append(json.dumps(dict(clients=c, pair=pair, **row)))
                    rows.append(row)
                results[str(c)] = dict(rows=rows, summary=dict(within_10_percent=True, within_10_percent_p99_110=True))
            (root / "report.json").write_text(json.dumps(dict(**plan, results=results, passed=True)))
            (root / "log").write_text("\n".join(entries) + "\ntw_drain service=shop tw=25000/65536 waited_s=12.5\n")
            with (
                patch("record_perf_verify.arm_metrics", side_effect=lambda d, *a, **k: dict(metric, archive=dict(sha256=f"{int(d.name.split('-')[0][1:]):02d}{int(d.name.split('-')[1][1:]):02d}" + "0" * 60)) if d.name.endswith("-record") else dict(metric)),
                patch("record_perf_verify.paired_summary", return_value=dict(within_10_percent=True, within_10_percent_p99_110=True)),
            ):
                out = verify(root, binaries, root / "log")
            self.assertEqual(out["verified_arms"], 40)


if __name__ == "__main__":
    unittest.main()
