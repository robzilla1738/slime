"""Even when totals agree, every acknowledged W5 request must be durable."""
from contextlib import closing
import json
from pathlib import Path
import sqlite3
from tempfile import TemporaryDirectory
import unittest

from w5_imports import audit, inspect, sha


class ImportEvidence(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = Path(tmp.name)
        self.body = '{"req_id":"1","decisions":[1],"total_cents":"1"}'
        self.clients = [["1", 200, self.body], ["2", 429]]
        self.db = self.folder / "soak.sqlite"
        with closing(sqlite3.connect(self.db)) as db:
            db.executescript("""
                CREATE TABLE requests(req_id TEXT, payload_hash TEXT, outcome TEXT);
                CREATE TABLE orders(id TEXT, cents INTEGER);
                CREATE TABLE ledger(id INTEGER, total INTEGER);
                INSERT INTO orders VALUES('1', 1);
                INSERT INTO ledger VALUES(1, 1);
            """)
            db.execute("INSERT INTO requests VALUES('1', ?, ?)",
                       ("660d27866c015bac26537ee8c3f4d4bd0822c690b976244961d61951e88520fb", self.body))
            db.commit()

    def save(self, clients):
        report = dict(schema="slime-w5-imports/1", phase="soak", issued=2,
                      clients=clients, binary="a"*64, database=sha(self.db))
        (self.folder / "soak.json").write_text(json.dumps(report))

    def observe(self):
        return inspect(self.folder, "soak", "a"*64)

    def test_http(self):
        self.save(self.clients)
        self.assertEqual(self.observe(), dict(issued=2, checked=1, committed=1,
                                              unacknowledged=0, unexpected=0))
        for clients in (
            [["2", 200, self.body], ["1", 429]],
            [["1", 200, self.body], ["1", 503]],
            [["1", 200, self.body]],
            [["1", 200, self.body.replace("[1]", "[true]")], ["2", 504]],
            [["1", 200, self.body.replace("[1]", "[2]")], ["2", 429]],
            [["1", 200, '{"req_id":"3",' + self.body[1:]], ["2", 429]],
        ):
            with self.subTest(clients=clients), self.assertRaises(ValueError):
                self.save(clients)
                self.observe()

    def test_independent_storage(self):
        for statement in ("UPDATE orders SET cents=2", "UPDATE orders SET id='2'",
                          "UPDATE requests SET payload_hash='wrong'",
                          "UPDATE requests SET outcome='{}'", "DELETE FROM ledger"):
            with self.subTest(statement=statement), closing(sqlite3.connect(self.db)) as db:
                backup = self.db.read_bytes()
                db.execute(statement)
                db.commit()
                self.save(self.clients)  # Even with a fresh hash, reject bad facts.
                with self.assertRaises(ValueError):
                    self.observe()
            self.db.write_bytes(backup)

    def test_lost_reply(self):
        self.save([["1", 504], ["2", 503]])
        self.assertEqual(self.observe()["unacknowledged"], 1)
        self.save([["1", 200, self.body], ["2", "error/burst/ECONNRESET/fresh"]])
        self.assertEqual(self.observe()["unexpected"], 1)
        self.save([["1", 200, self.body], ["2", "after-signal/EPIPE"]])
        self.assertEqual(self.observe()["unexpected"], 1)

    def test_both_phases_required(self):
        self.save(self.clients)
        report = dict(receipts=dict(checked=1, committed=1, unacknowledged=0))
        load = dict(shutdown=dict(report, submitted=2),
                    soak=dict(report, prewarm_attempts=2, bursts=dict(cycles=0, attempted=0)))
        with self.assertRaises(FileNotFoundError):
            audit(self.folder, "a"*64, load)
        doc = json.loads((self.folder / "soak.json").read_text())
        doc.update(phase="shutdown", clients=[self.clients[0], ["2", "after-signal/EPIPE"]])
        (self.folder / "shutdown.json").write_text(json.dumps(doc))
        (self.folder / "shutdown.sqlite").write_bytes(self.db.read_bytes())
        audit(self.folder, "a"*64, load)
        with self.assertRaises(ValueError):
            audit(self.folder, "b"*64, load)
        self.save([self.clients[0], ["2", "error/burst/ECONNRESET/fresh"]])
        with self.assertRaises(ValueError):
            audit(self.folder, "a"*64, load)


if __name__ == "__main__":
    unittest.main()
