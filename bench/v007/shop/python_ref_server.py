"""Thin launch adapter around the unchanged apps/slime_shop/host.py reference."""

import argparse
import sys
from contextlib import closing
from http.server import ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "apps/slime_shop"))

import host  # noqa: E402


def _pause(stage: str) -> None:
    print(stage, flush=True)
    sys.stdin.readline()


def open_ledger_with_recovery_stop(db_path: str, slime: host.Slime, checkpoint, recovery_stop: str) -> host.Ledger:
    if recovery_stop == "none":
        return host.Ledger(db_path, slime, checkpoint)
    ledger = object.__new__(host.Ledger)
    ledger.path = db_path
    ledger.slime = slime
    ledger.checkpoint = checkpoint
    with closing(ledger.connect(5)) as db:
        if db.execute("PRAGMA journal_mode=WAL").fetchone() != ("wal",):
            raise RuntimeError("SQLite WAL required")
        db.executescript("""
            BEGIN IMMEDIATE;
            CREATE TABLE IF NOT EXISTS balance(
                singleton INTEGER PRIMARY KEY CHECK(singleton=1),
                stock INTEGER NOT NULL CHECK(stock>=0),
                reserved INTEGER NOT NULL CHECK(reserved>=0),
                ledger INTEGER NOT NULL CHECK(ledger>=0)
            );
            CREATE TABLE IF NOT EXISTS receipts(
                id INTEGER PRIMARY KEY CHECK(id>0),
                sku INTEGER NOT NULL,
                qty INTEGER NOT NULL CHECK(qty>0),
                response BLOB NOT NULL
            );
        """)
        initial = host.Balance()
        slime.open(initial)
        db.execute("INSERT OR IGNORE INTO balance VALUES (1,?,?,?)", initial.values())
        if recovery_stop == "recovery_before_commit":
            _pause("recovery_before_commit")
        db.commit()
    return ledger


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--library", required=True)
    parser.add_argument("--db", required=True)
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--timeout", type=float, default=3.0)
    parser.add_argument("--stop", default="none")
    parser.add_argument("--recovery-stop", default="none")
    args = parser.parse_args()

    def checkpoint(stage: str) -> None:
        if stage == args.stop:
            _pause(stage)

    slime = host.Slime(args.library)
    ledger = open_ledger_with_recovery_stop(args.db, slime, checkpoint, args.recovery_stop)
    with ThreadingHTTPServer(("127.0.0.1", args.port), host.Transport) as server:
        server.ledger = ledger
        server.timeout_seconds = args.timeout
        print(server.server_port, flush=True)
        server.serve_forever()


if __name__ == "__main__":
    main()
