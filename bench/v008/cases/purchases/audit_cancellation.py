"""Read-only audit of the late purchases cancellation experiment."""

import argparse
import itertools
import json
import sqlite3
import struct
from contextlib import closing
from pathlib import Path

from cancel_variant import POLICY, variant
from run import digest

IDS = ["4101", "4102", "4102_2", "4102_3"]
PRIOR = [(4101, 379)]
FINAL = [*PRIOR, (4102, 379)]


def checksum(data):
    value = 0xCBF29CE484222325
    for byte in data:
        value = (value ^ byte) * 0x100000001B3 & 0xFFFFFFFFFFFFFFFF
    return value


def events(path):
    data = path.read_bytes()
    assert data[:8] == b"SLMRUN02"
    size, expected = struct.unpack_from("<IQ", data, 8)
    offset = 20 + size
    assert checksum(data[20:offset]) == expected
    header = json.loads(data[20:offset])
    assert (
        header["complete"] and header["fidelity"] == "exact" and header["schema_id"] == "native_http_sql_v1"
    )
    assert not any(
        header[k] for k in ("dropped_bytes", "dropped_events", "excluded_requests", "redacted_fields")
    )
    result = []
    while offset < len(data):
        size, seq, kind, expected = struct.unpack_from("<IQHQ", data, offset)
        payload = data[offset + 22 : offset + 22 + size]
        assert checksum(data[offset + 4 : offset + 14] + payload) == expected
        event = json.loads(payload)
        assert event["seq"] == seq == len(result) + 1 and event["kind"] == kind
        assert not result or result[-1]["monotonic_ns"] <= event["monotonic_ns"]
        result.append(event)
        offset += 22 + size
    assert offset == len(data)
    return result


def select(records, kind, **fields):
    return [
        e
        for e in records
        if e["kind_name"] == kind and all(e["payload"].get(k) == v for k, v in fields.items())
    ]


def exchange(records, rid, status, body):
    (request,) = select(records, "RequestStart")
    (reply,) = select(records, "ResponseSent")
    assert request["seq"] < reply["seq"] and request["handle"] == reply["handle"] is not None
    payload = request["payload"]
    assert payload["method"] == "POST" and payload["path"] == "/purchases"
    assert payload["headers"]["X-Request-Id"] == rid and payload["body"] == '{"cents":379}'
    assert reply["payload"]["status"] == status and reply["payload"]["body"] == body
    return request, reply


def transaction(records, rid, previous, write, rollback, blind=False):
    cancel = rid == "4102"
    body = "{}" if cancel else '{"purchase":' + rid.split("_")[0] + ',"cents":379}'
    start, reply = exchange(records, rid, 499 if cancel else 201, body)
    (begin,) = select(records, "HandleOpen", handle_kind="DbTx")
    (prestate,) = select(records, "TxPrestate")
    (outcome,) = select(records, "TxOutcome")
    assert start["seq"] < begin["seq"] < prestate["seq"] < outcome["seq"] < reply["seq"]
    assert begin["handle"] == prestate["handle"] == outcome["handle"] is not None
    assert outcome["payload"]["db_err"] == 0 and not outcome["payload"]["incomplete"]
    assert begin["payload"]["detail"] == "begin_immediate"
    assert outcome["payload"]["outcome"] == ("rolled_back" if rollback else "committed")
    (table,) = prestate["payload"]["tables"]
    assert table["table"] == "purchases"
    assert [(r["cols"]["id"]["v"], r["cols"]["cents"]["v"]) for r in table["rows"]] == previous
    writes = select(records, "CapCall", detail="stmt_exec")
    assert len(writes) == int(write), rid
    if write:
        (insert,) = select(records, "HandleOpen", detail="INSERT INTO purchases(id,cents) VALUES(?,?)")
        (action,) = writes
        assert prestate["seq"] < insert["seq"] < action["seq"] < outcome["seq"]
        assert action["handle"] == insert["handle"] and action["payload"]["changes"] == 1
        assert action["payload"]["tx"] == begin["handle"]["packed"] and action["payload"]["db_err"] == 0
    if cancel and blind:
        assert not select(records, "ClientDisconnect")
        return action["monotonic_ns"], outcome["monotonic_ns"]
    if cancel:
        (eof,) = select(records, "ClientDisconnect")
        assert eof["handle"] == start["handle"] and eof["payload"]["reason"] == "peer_write_eof"
        assert action["seq"] < eof["seq"] < outcome["seq"]
        return action["monotonic_ns"], eof["monotonic_ns"]
    assert not select(records, "ClientDisconnect")


def contention(main, peer, fault, blind):
    assert [e["request_id"] for e in select(main, "RequestStart")] == IDS
    assert [e["request_id"] for e in select(peer, "RequestStart")] == ["4103"]
    assert len(select(main, "ClientDisconnect")) == int(not blind)
    assert len(select(main, "TxOutcome")) == len(select(main, "ResponseSent")) == 4
    assert not select(peer, "TxOutcome") and not select(peer, "HandleOpen", handle_kind="DbTx")
    competing = [e for e in peer if e["request_id"] == "4103"]
    request, reply = exchange(competing, "4103", 503, "{}")
    (busy,) = select(competing, "CapCall", detail="begin_err", sqlite_ext_err=5)
    assert request["seq"] < busy["seq"] < reply["seq"]
    requests = [[e for e in main if e["request_id"] == rid] for rid in IDS]
    assert all(left[-1]["seq"] < right[0]["seq"] for left, right in itertools.pairwise(requests))
    transaction(requests[0], IDS[0], [], True, False)
    staged, boundary = transaction(requests[1], IDS[1], PRIOR, True, not fault, blind)
    # The peer must have attempted its write during this exact transaction.
    assert staged < request["monotonic_ns"] <= reply["monotonic_ns"] < boundary
    transaction(requests[2], IDS[2], FINAL if fault else PRIOR, not fault, False)
    transaction(requests[3], IDS[3], FINAL, False, False)


def snapshots(folder, fault):
    stages = {
        "prior": PRIOR,
        "contended": PRIOR,
        "cancelled": FINAL if fault else PRIOR,
        "retry_2": FINAL,
        "retry_3": FINAL,
        "register": FINAL,
    }
    for stage, expected in stages.items():
        path = folder / f"{stage}.sqlite"
        uri = path.as_uri() + "?mode=ro&immutable=1"
        with closing(sqlite3.connect(uri, uri=True)) as db:
            assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
            assert db.execute("SELECT id,cents FROM purchases ORDER BY id").fetchall() == expected, stage


def proof(folder):
    fault = folder.name == "commit"
    blind = folder.name in {"blind", "missing"}
    direct, case, wrapper = (
        json.loads((folder / f"{stem}.json").read_bytes()) for stem in ["direct", "case", "companion"]
    )
    for result in [direct, case, wrapper["proof"]]:
        result.pop("next_command", None)
    assert direct == case == wrapper["proof"]
    assert wrapper["executed"] is (not blind)
    assert wrapper["exit_code"] == direct["exit_code"] and wrapper["verdict"] == direct["verdict"]
    verdict = direct["exit_code"], direct["verdict"], direct["error_code"]
    scope = direct["confidence_scope"]
    assert scope["replay_mode"] == "isolated_loopback_sqlite"
    if blind:
        assert verdict == (4, "inconclusive", "E_INCONCLUSIVE_MISSING_INPUT")
        assert direct["request_id"] == "4102" and direct["missing_evidence"] == ["half_close_evidence"]
        detail = (
            "inconsistent cancellation sequence for 4102"
            if folder.name == "blind"
            else "expected request 4102 to record an in-transaction peer EOF and 499"
        )
        assert direct["detail"] == detail and not scope["contract_checked"]
        return
    assert direct["candidate_sha256"] == digest(folder / "service") and not direct["missing_evidence"]
    assert scope["contract_checked"] and scope["covered_requests"] == IDS
    assert {"ClientDisconnect", "TxOutcome", "Db", "Http", "Handle"} <= set(scope["covered_effects"])
    ownership = direct["ownership"]
    assert ownership["complete"] and ownership["opened"] == ownership["closed"] > 3
    assert not ownership["violations"] and not ownership["leaked"]
    if fault:
        assert verdict == (1, "fail", "E_CANCELLED_COMMIT") and direct["request_id"] == "4102"
        assert direct["expected"] == "rolled_back" and direct["actual"] == "committed"
        assert direct["first_wrong_effect"] == {"kind": "TxOutcome"}
    else:
        assert verdict == (0, "pass", "OK") and direct["first_wrong_effect"] is None
        assert [(r["cols"]["id"], r["cols"]["cents"]) for r in direct["actual"]["purchases"]] == FINAL


def evidence_files(out):
    return {
        str(path.relative_to(out)): digest(path)
        for path in sorted(out.rglob("*"))
        if path.is_file()
        and path.name != "cancellation.json"
        and (
            path.name == "service" or path.suffix in {".json", ".sqlite", ".slimerun", ".slimecase", ".slime"}
        )
    }


def retained(case, archive, policy):
    data = case.read_bytes()
    assert data[:8] == b"SLMCASE1" and int.from_bytes(data[8:12], "little") == policy.stat().st_size
    assert data[44:] == policy.read_bytes() + archive.read_bytes()
    template = POLICY.with_name("purchases.slime").read_text()
    original = digest(POLICY.with_name("purchases.slimecase"))
    assert original in template and case.with_suffix(".slime").read_text() == template.replace(
        original, digest(case)
    )


def audit(slime, out):
    manifest = json.loads((out / "cancellation.json").read_bytes())
    assert manifest["compiler"] == digest(slime) and manifest["contract"] == digest(POLICY)
    retained(out / "cancellation.slimecase", out / "commit/register.slimerun", POLICY)
    retained(out / "missing/cancellation.slimecase", out / "blind/register.slimerun", POLICY)
    proof(out / "missing")
    names = ("commit", "rollback", "blind")
    assert len({digest(out / name / "service") for name in names}) == 3
    for name in names:
        folder = out / name
        assert (folder / "service.slime").read_text() == variant(name)
        proof(folder)
        contention(
            events(folder / "register.slimerun"),
            events(folder / "peer.slimerun"),
            name == "commit",
            name == "blind",
        )
        snapshots(folder, name == "commit")
    assert manifest["files"] == evidence_files(out)
    print("Verified later cancellation, SQLite contention, retry writes and retained CLI outcomes.")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    audit(args.slime.resolve(), args.out.resolve())
