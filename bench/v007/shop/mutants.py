"""Negative-control mutant servers matching every HTTP response byte exactly."""

import argparse
import sys
from contextlib import closing
from http.server import ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "apps/slime_shop"))

import host  # noqa: E402

PRICE_CENTS = 1500


class MutantLedger(host.Ledger):
    def __init__(self, path: str, slime: host.Slime, checkpoint, mutant: str) -> None:
        super().__init__(path, slime, checkpoint)
        self.mutant = mutant

    def checkout(self, order, gate, remaining):
        with closing(self.connect(max(0, remaining()))) as db:
            self.checkpoint("before_begin")
            db.execute("BEGIN IMMEDIATE")
            self.checkpoint("after_begin")
            if (status := gate()) != 200:
                return self.slime.error(status)
            prior = db.execute(
                "SELECT sku,qty,response FROM receipts WHERE id=?", (order.id,)
            ).fetchone()
            balance = host.Balance(*db.execute("SELECT stock,reserved,ledger FROM balance").fetchone())
            sku, qty, response = prior or (0, 0, None)
            previous = balance.ledger
            status = self.slime.apply(order.id, order.sku, order.qty, sku, qty, balance)
            if status == 200:
                if response is None:
                    raise RuntimeError("Slime requested a missing receipt")
                if self.mutant == "duplicate_charge":
                    # Returns original 201 receipt bytes while debiting ledger again.
                    extra = order.qty * PRICE_CENTS
                    db.execute("UPDATE balance SET ledger=ledger+?", (extra,))
                    db.commit()
                return 201, response
            if status != 201:
                return self.slime.error(status)

            result = self.slime.render(status, order, balance, previous)
            db.execute(
                "INSERT INTO receipts VALUES (?,?,?,?)",
                (order.id, order.sku, order.qty, result[1]),
            )
            self.checkpoint("after_receipt")
            if self.mutant != "receipt_without_debit":
                db.execute(
                    "UPDATE balance SET stock=?,reserved=?,ledger=?",
                    balance.values(),
                )
            self.checkpoint("before_commit")
            if (status := gate()) != 200:
                return self.slime.error(status)
            db.commit()
            self.checkpoint("after_commit")
            return result


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--library", required=True)
    parser.add_argument("--db", required=True)
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--timeout", type=float, default=3.0)
    parser.add_argument("--stop", default="none")
    parser.add_argument("--recovery-stop", default="none")
    parser.add_argument(
        "--mutant",
        required=True,
        choices=("duplicate_charge", "receipt_without_debit"),
    )
    args = parser.parse_args()

    def checkpoint(stage: str) -> None:
        if stage == args.stop:
            print(stage, flush=True)
            sys.stdin.readline()

    ledger = MutantLedger(args.db, host.Slime(args.library), checkpoint, args.mutant)
    with ThreadingHTTPServer(("127.0.0.1", args.port), host.Transport) as server:
        server.ledger = ledger
        server.timeout_seconds = args.timeout
        print(server.server_port, flush=True)
        server.serve_forever()


if __name__ == "__main__":
    main()
