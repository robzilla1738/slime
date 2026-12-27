"""Independent native DB scope and W5 committed snapshot checks."""
from collections import Counter
from hashlib import sha256
import json

from record_perf_audit import require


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
    return result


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

    intents, committed, batches = {}, set(), []
    for event in events:
        data = event["payload"]
        if event["kind_name"] == "TxCommitIntent":
            require(data["tx"] not in intents and not data["incomplete"], "bad W5 commit intent")
            intents[data["tx"]] = data["tables"]
            continue
        if event["kind_name"] != "TxOutcome":
            continue
        tx = data["tx"]
        require(data["outcome"] == "committed" and tx in intents, f"W5 commit mismatch {tx}")
        snapshot = intents.pop(tx)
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
    require(not intents and committed == receipts.keys(), "missing W5 committed receipts")
    return batches
