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


def check(slime, out, store):
    binary = out / "test-delta"
    subprocess.run(["cc", "-std=c11", "-O2", "-pthread", "-DSLIME_STORE_RECORDING",
                    "-DSLIME_CAP_DB_ACTIVE", "-I", store, Path(__file__).with_suffix(".c"),
                    store / "slime_store.c", store.parent / "slime-rt-record/slime_runtime_record.c",
                    "-lsqlite3", "-o", binary], check=True)
    for mode in ("normal", "fallback", "external", "ddl"):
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
        if mode in ("external", "ddl"):
            reason = "external_database_change" if mode == "external" else "schema_changed"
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
