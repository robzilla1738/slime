"""Even when totals agree, every acknowledged W5 request must be durable."""
import json
import sqlite3
import subprocess
import sys
import unittest
from contextlib import closing
from hashlib import sha256
from pathlib import Path
from tempfile import TemporaryDirectory

from w5_imports import audit, batch_number, inspect, sha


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
        report = {
            "schema": "slime-w5-imports/1",
            "phase": "soak",
            "issued": 2,
            "clients": clients,
            "binary": "a" * 64,
            "database": sha(self.db),
        }
        (self.folder / "soak.json").write_text(json.dumps(report))

    def observe(self):
        return inspect(self.folder, "soak", "a" * 64)

    def test_http(self):
        self.save(self.clients)
        self.assertEqual(
            self.observe(), {"issued": 2, "checked": 1, "committed": 1, "unacknowledged": 0, "unexpected": 0}
        )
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

    def test_awaited_batches(self):
        lanes = [16] * 2 + ([16] * 10 + [80]) * 2
        expected = [i for i, size in enumerate(lanes) for _ in range(size)]
        self.assertEqual([batch_number(str(i+1), 32) for i in range(sum(lanes))], expected)
        # Isolate the import verifier on two 16-request batches. The full
        # load audit separately enforces the 50,000-success prewarm.
        load = dict(prewarm_attempts=16, prewarm_ok=1)
        with closing(sqlite3.connect(self.db)) as db:
            body = json.dumps(dict(req_id="17", decisions=[1], total_cents="2"))
            db.execute("INSERT INTO requests VALUES('17', ?, ?)", (sha256(b"17,1\n").hexdigest(), body))
            db.execute("INSERT INTO orders VALUES('17', 1)")
            db.execute("UPDATE ledger SET total=2")
            db.commit()
        clients = [[str(i), 429] for i in range(1, 33) if i not in (1, 17)]
        clients.extend([["1", 200, self.body], ["17", 200, body]])

        def check(observed):
            self.prepare_phase("soak", observed)
            return inspect(self.folder, "soak", sha(self.db), load=load)

        self.assertEqual(check(clients)["checked"], 2)
        # Replies within the same group can be reordered freely.
        self.assertEqual(check([clients[1], clients[0], *clients[2:]])["checked"], 2)
        for i, j in [(0, 15), (-2, -1)]:
            altered = clients.copy()
            altered[i], altered[j] = altered[j], altered[i]
            with self.assertRaisesRegex(ValueError, "client batch"):
                check(altered)
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("UPDATE requests SET rowid=-rowid")
            for key, total in [("17", "1"), ("1", "2")]:
                reply = json.dumps(dict(req_id=key, decisions=[1], total_cents=total))
                db.execute("UPDATE requests SET outcome=? WHERE req_id=?", (reply, key))
                clients[-1 if key == "17" else -2][2] = reply
            db.commit()
        with self.assertRaisesRegex(ValueError, "durable batch"):
            check(clients)

    def test_lost_reply(self):
        self.save([["1", 504], ["2", 503]])
        self.assertEqual(self.observe()["unacknowledged"], 1)
        self.save([["1", 200, self.body], ["2", "error/burst/ECONNRESET/fresh"]])
        self.assertEqual(self.observe()["unexpected"], 1)
        self.save([["1", 200, self.body], ["2", "after-signal/EPIPE"]])
        self.assertEqual(self.observe()["unexpected"], 1)

    def prepare_phase(self, phase, clients=None):
        snapshot = self.folder / f"{phase}.sqlite"
        if snapshot != self.db:
            snapshot.write_bytes(self.db.read_bytes())
        report = {
            "schema": "slime-w5-imports/1",
            "phase": phase,
            "issued": len(clients if clients is not None else self.clients),
            "clients": clients if clients is not None else self.clients,
            "binary": sha(self.db),
            "database": sha(snapshot),
        }
        (self.folder / f"{phase}.json").write_text(json.dumps(report))

    def standalone(self, status):
        # Reuse the fixture as the binary hash input. The audit never executes it.
        command = [sys.executable, "-B", Path(__file__).with_name("w5_imports.py"), self.folder, self.db]
        result = subprocess.run(command, capture_output=True, text=True, timeout=5, check=False)
        self.assertEqual(result.stderr, "")
        self.assertEqual(result.returncode, status)
        lines = [line.split(" ", 1) for line in result.stdout.splitlines()]
        self.assertEqual([phase for phase, _ in lines], ["shutdown", "soak"])
        return [json.loads(text) for _, text in lines]

    def test_standalone_partial(self):
        self.prepare_phase("soak")
        shutdown, soak = self.standalone(1)
        self.assertEqual(shutdown["missing"], ["shutdown.json", "shutdown.sqlite"])
        self.assertEqual(soak["checked"], 1)
        (self.folder / "shutdown.json").write_text("{}")
        self.assertEqual(self.standalone(1)[0]["missing"], ["shutdown.sqlite"])

    def test_standalone_missing_soak(self):
        self.prepare_phase("shutdown")
        shutdown, soak = self.standalone(1)
        self.assertEqual(shutdown["checked"], 1)
        self.assertEqual(soak["missing"], ["soak.json"])

    def test_standalone_bad_snapshot(self):
        self.prepare_phase("shutdown")
        self.prepare_phase("soak")
        snapshot = self.folder / "shutdown.sqlite"
        snapshot.write_bytes(b"broken snapshot")
        path = self.folder / "shutdown.json"
        report = json.loads(path.read_bytes())
        report["database"] = sha(snapshot)
        path.write_text(json.dumps(report))
        shutdown, soak = self.standalone(1)
        self.assertIn("DatabaseError", shutdown["failure"])
        self.assertEqual(soak["checked"], 1)

    def test_standalone_failed_and_success(self):
        self.prepare_phase("shutdown")
        self.prepare_phase("soak")
        shutdown, soak = self.standalone(0)
        self.assertEqual(shutdown, soak)
        self.assertEqual(soak["checked"], 1)
        (self.folder / "shutdown.json").write_text("{")
        self.prepare_phase("soak", [["1", 504], ["2", "error/burst/ECONNRESET/fresh"]])
        shutdown, soak = self.standalone(1)
        self.assertIn("JSONDecodeError", shutdown["failure"])
        self.assertIn("unexpected client outcomes", soak["failure"])
        self.assertIn("no acknowledged imports", soak["failure"])
        self.assertEqual(soak["committed"], 1)
        self.assertEqual(soak["unexpected"], 1)
        self.prepare_phase("shutdown", [["1", 429], ["2", 503]])
        self.prepare_phase("soak")
        shutdown, soak = self.standalone(1)
        self.assertIn("order 1", shutdown["failure"])
        self.assertEqual(soak["checked"], 1)

    def test_both_phases_required(self):
        self.save(self.clients)
        report = {"receipts": {"checked": 1, "committed": 1, "unacknowledged": 0}}
        load = {
            "shutdown": dict(report, submitted=2, signal={"submitted": 3, "pending": 2, "acknowledged": 1,
                                                       "submissions": [2, 1], "initial": [
                {"id": "1", "status": 200}, {"id": "2", "error": "EPIPE"}
            ]}),
            "soak": dict(report, prewarm_attempts=2, prewarm_ok=1, bursts={"cycles": 0, "attempted": 0}),
        }
        with self.assertRaises(FileNotFoundError):
            audit(self.folder, "a" * 64, load)
        doc = json.loads((self.folder / "soak.json").read_text())
        load["shutdown"]["submitted"] = 3
        doc.update(phase="shutdown", issued=3, signal=load["shutdown"]["signal"],
                   clients=[self.clients[0], ["2", "after-signal/EPIPE"], ["3", 503]])
        (self.folder / "shutdown.json").write_text(json.dumps(doc))
        (self.folder / "shutdown.sqlite").write_bytes(self.db.read_bytes())
        audit(self.folder, "a"*64, load)
        for change in (dict(submissions=[1, 2]), dict(acknowledged=0)):
            altered = dict(doc["signal"], **change)
            (self.folder / "shutdown.json").write_text(json.dumps(dict(doc, signal=altered)))
            with self.assertRaisesRegex(ValueError, "shutdown"):
                audit(self.folder, "a"*64, dict(load, shutdown=dict(load["shutdown"], signal=altered)))
        (self.folder / "shutdown.json").write_text(json.dumps(doc))
        load["soak"]["prewarm_ok"] = 2
        with self.assertRaisesRegex(ValueError, "prewarm"):
            audit(self.folder, "a"*64, load)
        load["soak"]["prewarm_ok"] = 1
        with self.assertRaisesRegex(ValueError, "signal mismatch"):
            load["shutdown"]["signal"]["initial"][0]["status"] = 429
            audit(self.folder, "a"*64, load)
        load["shutdown"]["signal"]["initial"][0]["status"] = 200
        with self.assertRaises(ValueError):
            audit(self.folder, "b"*64, load)
        self.save([self.clients[0], ["2", "error/burst/ECONNRESET/fresh"]])
        with self.assertRaises(ValueError):
            audit(self.folder, "a"*64, load)


if __name__ == "__main__":
    unittest.main()
