"""Independent Shop ledger model, canonical fixtures, and SQLite inspector."""

import json
import sqlite3
from contextlib import closing
from pathlib import Path

SKU = 101
OPENING_STOCK = 10
PRICE_CENTS = 1500
MAX_BODY_BYTES = 4096
DEFAULT_TIMEOUT_S = 3.0
BOUNDARIES = (
    "before_begin",
    "after_begin",
    "after_receipt",
    "before_commit",
    "after_commit",
)
ORDER_A = {"id": 1, "sku": SKU, "qty": 3}
ORDER_B = {"id": 2, "sku": SKU, "qty": 2}
REORDERED_A_BYTES = b'{ "qty":3, "id":1, "sku":101 }'
INDENTED_A_BYTES = b'{\n  "sku": 101,\n  "qty": 3,\n  "id": 1\n}\n'


class InspectionError(AssertionError):
    """Raised when durable SQLite state diverges from the independent ledger."""


def wire(value: dict) -> bytes:
    return json.dumps(value, separators=(",", ":")).encode("utf-8")


def _no_duplicate_keys(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result: dict[str, object] = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key: {key}")
        result[key] = value
    return result


def normalize_order_payload(raw: bytes) -> tuple[int, int, int]:
    """Parse an order JSON object strictly regardless of field order/whitespace."""
    parsed = json.loads(raw.decode("utf-8"), object_pairs_hook=_no_duplicate_keys)
    if not isinstance(parsed, dict) or set(parsed.keys()) != {"id", "sku", "qty"}:
        raise ValueError(f"unexpected order fields: {parsed!r}")
    values = []
    for field in ("id", "sku", "qty"):
        val = parsed[field]
        if isinstance(val, bool) or not isinstance(val, int) or not (0 <= val < 2**32):
            raise ValueError(f"invalid u32 field {field}: {val!r}")
        values.append(val)
    if values[0] == 0 or values[2] == 0:
        raise ValueError("id and qty must be positive")
    return values[0], values[1], values[2]


def canonical_receipt_bytes(order: dict, stock: int, reserved: int, ledger: int) -> bytes:
    return wire({
        "order": order,
        "amount": order["qty"] * PRICE_CENTS,
        "balance": {"stock": stock, "reserved": reserved, "ledger": ledger},
    })


class LedgerModel:
    """Derives expected balances solely from committed orders, never from replies."""

    def __init__(self) -> None:
        self.receipts: dict[int, tuple[int, int, bytes]] = {}

    def balance(self) -> tuple[int, int, int]:
        sold = sum(qty for _, qty, _ in self.receipts.values())
        return OPENING_STOCK - sold, 0, sold * PRICE_CENTS

    def post(self, request: dict) -> tuple[int, bytes]:
        key, sku, qty = request["id"], request["sku"], request["qty"]
        prior = self.receipts.get(key)
        if prior and prior[:2] == (sku, qty):
            return 201, prior[2]
        if prior or sku != SKU or qty > self.balance()[0]:
            return 409, wire({"status": 409})
        self.receipts[key] = (sku, qty, b"")
        stock, reserved, ledger = self.balance()
        payload = canonical_receipt_bytes(request, stock, reserved, ledger)
        self.receipts[key] = (sku, qty, payload)
        return 201, payload

    def check(self, database: Path) -> None:
        inspect_db(database, self.receipts)


def inspect_db(database: Path, expected_receipts: dict[int, tuple[int, int, bytes]]) -> None:
    """Verify SQLite integrity, WAL mode, balance invariants, and receipt rows."""
    if not database.exists():
        raise InspectionError(f"database missing: {database}")
    uri = database.resolve().as_uri() + "?mode=ro"
    with closing(sqlite3.connect(uri, uri=True, timeout=5.0)) as db:
        db.execute("BEGIN")
        integrity = db.execute("PRAGMA integrity_check").fetchall()
        if integrity != [("ok",)]:
            raise InspectionError(f"integrity_check failed: {integrity!r}")

        journal_mode = db.execute("PRAGMA journal_mode").fetchone()
        if journal_mode != ("wal",):
            raise InspectionError(f"journal_mode must be wal, got {journal_mode!r}")

        balances = db.execute(
            "SELECT singleton, stock, reserved, ledger FROM balance"
        ).fetchall()
        if len(balances) != 1 or balances[0][0] != 1:
            raise InspectionError(f"expected single balance row with singleton=1, got {balances!r}")
        _, stock, reserved, ledger = balances[0]

        rows = db.execute(
            "SELECT id, sku, qty, response FROM receipts ORDER BY id"
        ).fetchall()

        seen_ids: set[int] = set()
        receipt_qty_sum = 0
        receipt_cents_sum = 0
        for req_id, sku, qty, response in rows:
            if req_id in seen_ids:
                raise InspectionError(f"duplicate receipt id in database: {req_id}")
            seen_ids.add(req_id)
            if req_id <= 0 or qty <= 0:
                raise InspectionError(f"invalid receipt row id={req_id} sku={sku} qty={qty}")
            receipt_qty_sum += qty
            receipt_cents_sum += qty * PRICE_CENTS
            try:
                decoded = json.loads(bytes(response).decode("utf-8"), object_pairs_hook=_no_duplicate_keys)
            except (UnicodeDecodeError, ValueError) as exc:
                raise InspectionError(f"corrupt receipt JSON for id={req_id}: {exc}") from exc
            if decoded.get("order") != {"id": req_id, "sku": sku, "qty": qty}:
                raise InspectionError(f"receipt order mismatch for id={req_id}: {decoded!r}")
            if decoded.get("amount") != qty * PRICE_CENTS:
                raise InspectionError(
                    f"receipt amount mismatch for id={req_id}: {decoded.get('amount')!r} != {qty * PRICE_CENTS}"
                )

        if reserved != 0:
            raise InspectionError(f"leaked pending reservation: reserved={reserved}")

        if ledger != receipt_cents_sum:
            kind = "receipt_without_debit" if ledger < receipt_cents_sum else "duplicate_or_extra_debit"
            raise InspectionError(
                f"{kind}: db ledger={ledger} expected_from_receipts={receipt_cents_sum} "
                f"(stock={stock}, reserved={reserved}, receipts={len(rows)})"
            )

        if stock + reserved + receipt_qty_sum != OPENING_STOCK:
            raise InspectionError(
                f"inventory conservation failed: stock={stock} + reserved={reserved} + "
                f"sold={receipt_qty_sum} != {OPENING_STOCK}"
            )

        expected_sold = sum(qty for _, qty, _ in expected_receipts.values())
        expected_balance = (OPENING_STOCK - expected_sold, 0, expected_sold * PRICE_CENTS)
        actual_balance = (stock, reserved, ledger)
        if actual_balance != expected_balance:
            raise InspectionError(
                f"balance mismatch: db={actual_balance} expected={expected_balance} "
                f"(ledger_cents={ledger} expected_cents={expected_balance[2]})"
            )

        expected_rows = [(key, *val) for key, val in sorted(expected_receipts.items())]
        if rows != expected_rows:
            raise InspectionError(f"receipt rows mismatch:\n  db={rows!r}\n  expected={expected_rows!r}")
