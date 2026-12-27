"""Independent native DB scope and W5 committed snapshot checks."""
from collections import Counter
from hashlib import sha256
import json

from record_perf_audit import packed, require


def db_scopes(events):
    """Verify recorder labels from frame order, without inferring transaction members."""
    active = set()
    overlap = False
    counts, outcomes = Counter(), Counter()
    serial_outcomes = set()
    for event in events:
        name, rid, data = event["kind_name"], event["request_id"], event["payload"]
        if name == "RequestStart":
            active.add(rid)
            overlap |= len(active) > 1
            continue
        if name == "ResponseSent":
            require(overlap or rid in serial_outcomes, f"missing serial transaction for {rid}")
            active.remove(rid)
            if not active:
                overlap = False
            continue
        if (name not in {"TxPrestate", "TxCommitIntent", "TxOutcome", "CapCall"}
                and data.get("handle_kind") not in {"DbStmt", "DbTx", "DbConn"}):
            continue

        if overlap:
            scope = "overlap"
            valid = rid == "" and data.get("request_scope") == "overlap"
        else:
            scope = "serial" if active else "native"
            valid = rid == next(iter(active), "native") and "request_scope" not in data
        require(valid, f"incorrect {scope} DB attribution at frame {event['seq']}")
        counts[scope] += 1
        if name == "TxOutcome":
            outcomes[scope] += 1
            if scope == "serial":
                serial_outcomes.add(rid)
    require(outcomes["serial"] + outcomes["overlap"] > 0, "no request transaction outcomes")
    return dict(events=dict(counts), outcomes=dict(outcomes), ambiguous_events=counts["overlap"],
                serial_requests_with_outcomes=len(serial_outcomes))


def rows(table):
    result = {row["pk"]: row["cols"] for row in table["rows"]}
    require(len(result) == len(table["rows"]), "duplicate primary key in W5 snapshot")
    for cells in result.values():
        for cell in cells.values():
            require((cell["t"] == "i64" and type(cell["v"]) is int)
                    or (cell["t"] == "text" and type(cell["v"]) is str),
                    "incorrect W5 cell type")
    return result


def w5_transactions(events, *, receipt_reads=frozenset()):
    """W5 uses one writer. Bind every prestate to a single observed transaction."""
    active = intent = outcome = None
    used = set()
    before = {}
    for event in events:
        name, data = event["kind_name"], event["payload"]
        lifecycle = name in {"HandleOpen", "HandleClose"} and data.get("handle_kind") == "DbTx"
        if not lifecycle and name not in {"TxPrestate", "TxCommitIntent", "TxOutcome"}:
            continue
        tx = packed(event)
        if name != "TxPrestate":
            require(data.get("tx") == tx and data.get("incomplete") is False
                    and data.get("db_err") == 0, "incomplete or mismatched W5 transaction")
        if name == "HandleOpen":
            require(active is None and tx not in used, "overlapping or reused W5 transaction")
            used.add(tx)
            active = tx
            continue
        require(active == tx, "unmatched W5 transaction")
        if name == "TxPrestate":
            tables = data["tables"]
            require(intent is None and len(tables) == 1 and tables[0]["table"] not in before,
                    "late, duplicate or ambiguous W5 prestate")
            before[tables[0]["table"]] = rows(tables[0])
        elif name == "TxCommitIntent":
            # Only explicitly identified retries may read just the receipt.
            # The import benchmark requires all three tables on every commit.
            expected = {"requests"} if tx in receipt_reads else {"orders", "requests", "ledger"}
            require(intent is None and before.keys() == expected,
                    "missing W5 prestate or duplicate intent")
            intent = data["tables"]
        elif name == "TxOutcome":
            require(intent is not None and outcome is None and data["outcome"] == "committed",
                    "bad W5 transaction outcome")
            outcome = data["outcome"]
        else:
            require(outcome == "committed" and data["outcome"] == outcome,
                    "missing W5 transaction outcome or incorrect close")
            yield tx, before, intent
            active = intent = outcome = None
            before = {}
    require(active is None, "unclosed W5 transaction")


def w5_batches(events, exchanges):
    """Derive membership only from committed, append-only receipt deltas."""
    receipts, orders = {}, {}
    for body, _, reply in exchanges:
        request = json.loads(body)
        key = request["req_id"]
        digest = sha256((request["csv"] + "\n").encode()).hexdigest()
        receipts[key] = dict(req_id=dict(t="text", v=key), payload_hash=dict(t="text", v=digest),
                             outcome=dict(t="text", v=reply.decode()))
        orders[key] = dict(id=dict(t="text", v=key), cents=dict(t="i64", v=1))
    require(len(receipts) == len(exchanges), "duplicate W5 client receipt")

    committed, batches = set(), []
    previous = {"orders": {}, "requests": {},
                "ledger": {"1": dict(id=dict(t="i64", v=1), total=dict(t="i64", v=0))}}
    for tx, before, snapshot in w5_transactions(events):
        require(before == previous, f"incorrect W5 prestate {tx}")
        tables = {table["table"]: rows(table) for table in snapshot}
        require(len(snapshot) == 3 and tables.keys() == {"orders", "requests", "ledger"},
                f"incomplete W5 snapshot {tx}")
        keys = tables["requests"].keys()
        require(committed < keys <= receipts.keys(), f"invalid W5 receipt delta {tx}")
        require(tables["orders"] == {key: orders[key] for key in keys}
                and tables["requests"] == {key: receipts[key] for key in keys},
                f"wrong W5 order or receipt {tx}")
        ledger = {"1": dict(id=dict(t="i64", v=1), total=dict(t="i64", v=len(keys)))}
        require(tables["ledger"] == ledger, f"wrong W5 running ledger {tx}")
        delta = keys - committed
        totals = {int(json.loads(receipts[k]["outcome"]["v"])["total_cents"]) for k in delta}
        require(totals == set(range(len(committed)+1, len(keys)+1)), f"wrong W5 batch totals {tx}")
        batches.append(dict(tx=tx, req_ids=sorted(delta)))
        committed.update(delta)
        previous = tables
    require(committed == receipts.keys(), "missing W5 committed receipts")
    return batches
