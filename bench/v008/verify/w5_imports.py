"""Reconstruct one-cent imports from HTTP observations and a closed SQLite snapshot."""
import argparse
import hashlib
import json
import sqlite3
from contextlib import closing
from pathlib import Path


def check(ok, detail):
    if not ok:
        raise ValueError(f"W5 import evidence mismatch: {detail}")


def unique(pairs):
    result = dict(pairs)
    check(len(result) == len(pairs), "duplicate JSON field")
    return result


def sha(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def receipt(text, key, position):
    data = json.loads(text, object_pairs_hook=unique)
    check(data == {"req_id": key, "decisions": [1], "total_cents": str(position)}
          and type(data["decisions"][0]) is int, f"receipt {key}")


def batch_number(key, end):
    """The load client awaits each 16-request group, then an 80-request burst every tenth cycle."""
    offset = int(key) - 1
    if offset < end:
        return offset // 16
    block, within = divmod(offset - end, 10 * 16 + 80)
    return end // 16 + block * 11 + min(within // 16, 10)


def inspect(folder, phase, binary, *, load=None):
    snapshot = folder / f"{phase}.sqlite"
    report = json.loads((folder / f"{phase}.json").read_bytes(), object_pairs_hook=unique)
    check(report["schema"] == "slime-w5-imports/1" and report["phase"] == phase
          and report["binary"] == binary and report["database"] == sha(snapshot), "provenance")
    sent = report["issued"]
    check(type(sent) is int and sent > 0 and len(report["clients"]) == sent, "submission count")
    seen, rejected, replies, errors = set(), set(), {}, {}
    for key, status, *body in report["clients"]:
        check(type(key) is str and key.isascii() and key.isdecimal() and not key.startswith("0")
              and int(key) <= sent and key not in seen, f"request ID {key}")
        seen.add(key)
        if type(status) is int and status == 200:
            check(len(body) == 1 and isinstance(body[0], str), f"HTTP body {key}")
            replies[key] = body[0]
            continue
        check(not body, f"extra receipt {key}")
        if type(status) is int and status in (429, 503):
            rejected.add(key)
        elif phase == "soak" and type(status) is int and status == 504:
            continue  # A deadline may race the commit.
        elif phase == "shutdown" and status in ("after-signal/ECONNREFUSED",
                                                "after-signal/ECONNRESET", "after-signal/EPIPE"):
            continue
        else:
            errors[key] = status
    if load is not None:
        # IDs are assigned before issuing each batch. A total across the
        # entire run cannot establish when the prewarm target was reached.
        end = load["prewarm_attempts"]
        # retainImports stores failures and successes separately. Completion
        # order within either list cannot cross an awaited batch boundary.
        latest = {False: -1, True: -1}
        for key, status, *_ in report["clients"]:
            group = batch_number(key, end)
            ok = status == 200
            check(group >= latest[ok], "out-of-order client batch")
            latest[ok] = group
        acknowledged = sum(int(key) <= end for key in replies)
        previous = sum(int(key) <= end - 16 for key in replies)
        check(acknowledged == load["prewarm_ok"] and previous < 50000, "prewarm acknowledgements")
    # Node captured a SQLite online backup after shutdown. Open that one file
    # independently, without modifying the evidence or consulting adjacent WALs.
    uri = snapshot.resolve().as_uri() + "?immutable=1&mode=ro"
    with closing(sqlite3.connect(uri, uri=True)) as db:
        check(db.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "integrity")
        orders = dict(db.execute("SELECT id, cents FROM orders"))
        total = len(orders)
        check(db.execute("SELECT count(*) FROM orders").fetchone() == (total,), "duplicate order")
        check(db.execute("SELECT id, total FROM ledger").fetchall() == [(1, total)], "ledger")
        rows = db.execute("SELECT req_id, payload_hash, outcome FROM requests ORDER BY rowid")
        previous_batch = -1
        missing = set(replies)
        for pos, (key, payload, outcome) in enumerate(rows, 1):
            check(key in seen and key not in rejected and orders.pop(key, None) == 1,
                  f"order {key}")
            check(hashlib.sha256(f"{key},1\n".encode()).hexdigest() == payload, f"payload {key}")
            receipt(outcome, key, pos)
            if key in replies:
                if load is not None:
                    # Only acknowledged imports must have committed before
                    # a later batch was issued. A 504 may race the writer.
                    group = batch_number(key, end)
                    check(group >= previous_batch, "out-of-order durable batch")
                    previous_batch = group
                receipt(replies[key], key, pos)
                missing.remove(key)
        check(not missing and not orders, "missing durable receipt")
    return {
        "issued": sent,
        "checked": len(replies),
        "committed": total,
        "unacknowledged": total - len(replies),
        "unexpected": len(errors),
    }


def audit(folder, binary, report):
    for phase in ("shutdown", "soak"):
        row = report[phase]
        sent = (row["submitted"] if phase == "shutdown" else
                row["prewarm_attempts"] + row["bursts"]["cycles"] * 16 + row["bursts"]["attempted"])
        observed = inspect(folder, phase, binary, load=row if phase == "soak" else None)
        if phase == "shutdown":
            raw = json.loads((folder / "shutdown.json").read_bytes(), object_pairs_hook=unique)
            signal = row["signal"]
            check(raw.get("signal") == signal, "shutdown signal mismatch")
            outcomes = {key: status for key, status, *_ in raw["clients"]}
            # The client retains two independent completion orders (responses
            # other than 200, then the insertion-ordered acknowledgement map).
            # Neither pre-signal prefix can include an ID submitted later.
            limit = signal["submitted"]
            successes = signal["acknowledged"]
            failures = limit - signal["pending"] - successes
            ok = [key for key, status in outcomes.items() if status == 200]
            other = [key for key, status in outcomes.items() if status != 200]
            check(0 <= successes <= len(ok) and 0 <= failures <= len(other)
                  and all(int(key) <= limit for key in ok[:successes])
                  and all(int(key) <= limit and outcomes[key] in (429, 503)
                          for key in other[:failures]), "shutdown completion prefixes")
            completed = set(ok[:successes] + other[:failures])
            for client, submissions in zip(signal["initial"], signal["submissions"], strict=True):
                check((client["id"] in completed) == (submissions > 1), "shutdown first completion")
                status = client.get("status") or "after-signal/" + client["error"]
                check(outcomes.get(client["id"]) == status, "shutdown first wave")
        check(observed == {**row["receipts"], "issued": sent, "unexpected": 0}
              and observed["checked"] > 0, f"{phase} outcomes")


def phase_summary(folder, phase, binary):
    """Keep partial workload evidence useful without counting it as a pass."""
    required = [binary, folder / f"{phase}.json", folder / f"{phase}.sqlite"]
    try:
        missing = [path.name for path in required if not path.is_file()]
        if missing:
            return {"failure": "missing evidence", "missing": missing}
        summary = inspect(folder, phase, sha(binary))
    except (OSError, sqlite3.Error, ValueError, KeyError, TypeError, IndexError, RecursionError) as error:
        return {"failure": f"{type(error).__name__}: {error}"}
    reasons = []
    if summary["unexpected"] > 0:
        reasons.append("unexpected client outcomes")
    if summary["checked"] == 0:
        reasons.append("no acknowledged imports")
    if reasons:
        summary["failure"] = ", ".join(reasons)
    return summary


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    failed = False
    for phase in ("shutdown", "soak"):
        summary = phase_summary(args.folder, phase, args.binary)
        print(phase, json.dumps(summary))
        failed |= "failure" in summary
    raise SystemExit(int(failed))
