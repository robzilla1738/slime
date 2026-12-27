"""Real SQLite change history, fallback and cross-process invalidation."""
import json
import os
from pathlib import Path
import struct
import subprocess

from record_perf_audit import frames, checksum


def rewind(slime, path, *args):
    raw = subprocess.check_output([slime, "rewind", path, "--json", *args], timeout=15)
    return json.loads(raw)["db_state"]


def changed(raw, before, after):
    """Rewrite a single value and checksum so readers must validate semantics."""
    assert len(before) == len(after)
    data = bytearray(raw)
    offset = 20 + struct.unpack_from("<I", raw, 8)[0]
    while offset < len(raw):
        length, = struct.unpack_from("<I", raw, offset)
        end = offset + 22 + length
        if before in raw[offset+22:end]:
            data[offset+22:end] = raw[offset+22:end].replace(before, after, 1)
            digest = checksum(data[offset+4:offset+14] + data[offset+22:end])
            struct.pack_into("<Q", data, offset+14, digest)
            return data
        offset = end
    raise AssertionError(before)


def check_handles(raw, pos):
    # Ambiguous fault injections cannot be replayed as exact state. Their
    # handle lifetimes must still be complete on the recorded wire.
    active = {}
    outcomes = {}
    while pos < len(raw):
        size, seq, kind, digest = struct.unpack_from("<IQHQ", raw, pos)
        end = pos + 22 + size
        assert end <= len(raw) and checksum(raw[pos+4:pos+14] + raw[pos+22:end]) == digest
        event = json.loads(raw[pos+22:end])
        assert (event["seq"], event["kind"]) == (seq, kind)
        name, payload = event["kind_name"], event["payload"]
        if name in ("HandleOpen", "HandleClose", "TxOutcome"):
            key = event["handle"]["packed"]
            if name == "HandleOpen":
                assert key not in active
                active[key] = payload["handle_kind"]
            elif name == "TxOutcome":
                assert active[key] == "DbTx" and key not in outcomes
                outcomes[key] = payload["outcome"]
            else:
                assert active.pop(key) == payload["handle_kind"]
                if payload["handle_kind"] == "DbTx":
                    assert outcomes[key] == payload["outcome"]
        pos = end
    assert not active
    return list(outcomes.values())


def check(slime, out, store):
    binary = out / "test-delta"
    subprocess.run(["cc", "-std=c11", "-O2", "-pthread", "-DSLIME_STORE_RECORDING",
                    "-DSLIME_STORE_FAULT_INJECT", "-DSLIME_CAP_DB_ACTIVE", "-I", store, Path(__file__).with_suffix(".c"),
                    store / "slime_store.c", store.parent / "slime-rt-record/slime_runtime_record.c",
                    "-lsqlite3", "-o", binary], check=True)
    check_edges(slime, out)
    gaps = dict(external="external_database_change", ddl="schema_changed", drop="schema_changed",
                update="untracked_table_write", stmt="untracked_table_write", query="untracked_table_write")
    for mode in ("normal", "fallback", *gaps, "cancel", "cleanup", "fault-full",
                 "fault-committed", "fault-rolled-back"):
        db = out / f"delta-{mode}.db"
        archive = db.with_suffix(".slimerun")
        env = {k: v for k, v in os.environ.items() if not k.startswith("SLIME_")}
        env["SLIME_RECORD_OUT"] = str(archive)
        with subprocess.Popen([binary, db, mode], env=env, stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE) as reader:
            if mode == "external":
                assert reader.stdout.readline() == b"ready\n"
                subprocess.run([binary, db, "writer"], env=env, timeout=10, check=True)
            reader.communicate(b"x", timeout=10)
            assert reader.returncode == 0
        raw = archive.read_bytes()
        end = 20 + struct.unpack_from("<I", raw, 8)[0]
        header = json.loads(raw[20:end])
        outcomes = check_handles(raw, end)
        if mode in ("fault-committed", "fault-rolled-back"):
            assert not header["complete"] and outcomes[-1] == "uncertain"
            continue
        if mode in ("cancel", "cleanup", "fault-full"):
            assert outcomes[-1] == "rolled_back" and len(outcomes) == 6
        if mode in gaps:
            reason = gaps[mode]
            assert not header["complete"] and header["incomplete_reason"] == reason
            info = json.loads(subprocess.check_output([slime, "open", archive, "--json"], timeout=10))
            assert not info["complete"] and info["gap_count"] > 0
            continue
        events = list(frames(raw))
        tables = [t for event in events for t in event["payload"].get("tables", [])]
        assert tables[0].get("snapshot") == "base" and tables[0]["rows"][0]["rowid"] == -7
        assert any(t.get("snapshot") == "ref" for t in tables)
        assert [t["table"] for t in tables[:2]] == ["t", "copies"]
        changes = [t for t in tables if t.get("snapshot") == "changes"]
        assert [v["op"] for v in changes[0]["delta"]] == ["remove", "put", "put"]
        assert changes[0]["delta"][0]["cols"]["n"]["v"] == 1
        assert changes[0]["delta"][1]["cols"]["n"]["v"] == 3
        assert changes[1]["rows"][0]["cols"]["n"]["v"] == 4
        final = rewind(slime, archive)
        assert final["t"] == [dict(pk="9", version=1,
            cols=dict(id=9, n=3, s="moved", r=1.25, b="0x00ff"))]
        assert final["copies"] == [dict(pk="5", version=1, cols=dict(id=5, n=4))]
        intent = next(e for e in events if e["kind_name"] == "TxCommitIntent" and e["payload"].get("tables"))
        rolled = next(e for e in events if e["kind_name"] == "TxOutcome"
                      and e["seq"] > intent["seq"] and e["payload"]["outcome"] == "rolled_back")
        before = rewind(slime, archive, "--at", str(intent["seq"]))
        after = rewind(slime, archive, "--at", str(rolled["seq"]))
        assert [r["pk"] for r in before["t"]] == ["-7"] and not before["copies"]
        assert [r["pk"] for r in after["t"]] == ["-7", "5"] and len(after["copies"]) == 1
        if mode == "normal":
            # Two released jobs must share one delta, including the intermediate value.
            assert all(t.get("delta_version") == 1 for t in tables)
            batches = [t["delta"] for t in changes if t["table"] == "t" and len(t["delta"]) == 4]
            jobs, = batches
            assert [(v["op"], v["cols"]["n"]["v"]) for v in jobs] == [
                ("remove", 3), ("put", 30), ("remove", 30), ("put", 3)]
            for index, (a, b) in enumerate(((b'"delta_version":1', b'"delta_version":2'),
                                             (b'"op":"remove"', b'"op":"bogus!"'),
                                             (b'"v":"original"', b'"v":"modified"'))):
                altered = archive.with_name(f"invalid-{index}.slimerun")
                altered.write_bytes(changed(raw, a, b))
                try:
                    list(frames(altered.read_bytes()))
                except ValueError:
                    pass
                else:
                    raise AssertionError("accepted inconsistent delta")
                result = subprocess.run([slime, "open", altered, "--json"], capture_output=True, timeout=10)
                assert result.returncode != 0, result


def check_edges(slime, out):
    db = out / "edges.db"
    archive = db.with_suffix(".slimerun")
    env = {k: v for k, v in os.environ.items() if not k.startswith("SLIME_")}
    env["SLIME_RECORD_OUT"] = str(archive)
    subprocess.run([out / "test-delta", db, "edges"], env=env, check=True, timeout=10)
    events = list(frames(archive.read_bytes()))
    # Compare both deltas with the original physical keys, including the
    # negative rowid removed in the second transaction.
    keys = [t for e in events for t in e["payload"].get("tables", []) if t["table"] == "keys"]
    assert [t["snapshot"] for t in keys] == ["base", "changes", "ref", "changes"]
    assert [[(r["op"], r["pk"]) for r in t["delta"]] for t in keys[1::2]] == [
        [("remove", "12"), ("put", "12")], [("put", "31"), ("remove", "-5")]]
    rolled, = [e for e in events if e["kind_name"] == "TxOutcome"
               and e["payload"]["outcome"] == "rolled_back"]
    after_rollback = rewind(slime, archive, "--at", str(rolled["seq"]))
    assert [r["pk"] for r in after_rollback["fallback"]] == ["last"]
    final = rewind(slime, archive)
    assert [(r["pk"], r["cols"]) for r in final["keys"]] == [
        ("12", {"k": "0xff", "n": 7}), ("31", {"k": "0x03", "n": 3})]
    assert [r["cols"]["id"] for r in final["totals"]] == [1, 2]
    assert not final["fallback"]
