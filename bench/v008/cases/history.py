"""Replay real Dispatch writes that ordinary final-state and receipt checks miss."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from hashlib import sha256
import http.client
import json
import os
from pathlib import Path
import sqlite3
import struct
import subprocess
import tempfile
from unittest.mock import patch

from dispatch import A, APP, HERE, ROOT, server
from native_matrix import check, retain

REQUESTS = [
    ("reserve", "/reserve", A),
    ("rival", "/reserve", A | {"id": 2}),
    ("retry", "/reserve", A),
    ("cancel", "/cancel", {"id": 1}),
    ("repeat", "/cancel", {"id": 1}),
]
RECEIPT = b'{"id":1,"point":7,"version":1}'
CANCELLED = b'{"cancelled":true}'
RESERVED = (0, 1, 0, ("reserved",))
RESTORED = (1, 2, 1, ("reserved", "cancelled"))


def replace_once(source, needle, replacement):
    if source.count(needle) != 1:
        raise ValueError(f"Dispatch changed. Review {needle!r}")
    return source.replace(needle, replacement)


def programs():
    source = (APP / "dispatch.slime").read_text()
    rollback = "        let _ = tx.rollback()\n        if Clock.is_expired(dl)"
    commit = rollback.replace("tx.rollback()", "tx.commit()")
    stage = '''        if reply.status == 409u32 {
            let _ = exec_sql(conn, "UPDATE points SET version=version+1 WHERE id=7", dl)
        }
'''
    staged = replace_once(source, rollback, stage + rollback)
    masked = replace_once(staged, rollback, commit)
    masked = replace_once(masked, "        return prior\n", '''        let _ = exec_sql(conn, "UPDATE points SET version=version-1 WHERE id=7 AND version=2", dl)
        return prior
''')
    # Corrupt the successful retry, then skip a version increment at cancellation.
    early = replace_once(source, "        return prior\n", '''        let _ = exec_sql(conn, "UPDATE points SET version=version+1 WHERE id=7", dl)
        return prior
''')
    early = replace_once(early, "capacity=capacity+1, version=version+1",
                         "capacity=capacity+1, version=version")
    duplicate = replace_once(source, "        if cancelled == 0i64 {", '''        if cancelled == 1i64 {
            let _ = exec_sql(conn, "UPDATE points SET capacity=capacity+1 WHERE id=7", dl)
        }
        if cancelled == 0i64 {''')
    # Force the same service failure after staging the capacity, flag and outbox.
    # The two candidates return identical error bytes on both cancellation attempts.
    success = "        return HttpReply { status: 200u32, body: str_to_bytes("
    fail_cancel = replace_once(source, success,
                               "        if cmd.id == 1u32 { return err_reply(503u32) }\n" + success)
    commit_cancel = rollback.replace("let _ = tx.rollback()",
                                     "if cancel { let _ = tx.commit() } else { let _ = tx.rollback() }")
    begin = "    let tx = match conn.begin_tx(dl) {\n"
    split = replace_once(source, begin, '''    let extra = match conn.begin_tx(dl) {
        Ok(t) => t,
        Err(_) => { return err_reply(503u32) }
    }
    let _ = exec_sql(conn, "UPDATE points SET capacity=capacity WHERE id=7", dl)
    let _ = extra.commit()
''' + begin)
    return {
        "healthy": source,
        "staged_rollback": staged,
        "masked_rival": masked,
        "early_version": early,
        "double_restore": duplicate,
        "failed_cancel_rollback": fail_cancel,
        "failed_cancel_commit": replace_once(fail_cancel, rollback, commit_cancel),
        "split_commit": split,
    }


def build(slime, work, name, source):
    project = work / name
    project.mkdir()
    manifest = (APP / "slime.toml").read_text().replace("../../../packages", str(ROOT / "packages"))
    (project / "slime.toml").write_text(manifest)
    (project / "dispatch.slime").write_text(source)
    subprocess.run([slime, "build", project, "--backend", "native", "--dev",
                    "--record-runtime", "--out", project / "bin"],
                   check=True, stdout=subprocess.DEVNULL, timeout=120)
    return project / "bin/dispatch"


def snapshot(db):
    # Reopen SQLite read-only after every HTTP response and again after process exit.
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        capacity, version = conn.execute("SELECT capacity,version FROM points WHERE id=7").fetchone()
        reservations = conn.execute("SELECT id,point,cancelled,response FROM reservations").fetchall()
        assert len(reservations) == 1 and reservations[0][:2] == (1, 7), reservations
        assert reservations[0][3] == RECEIPT, reservations
        events = conn.execute("SELECT reservation,kind FROM outbox ORDER BY rowid").fetchall()
        assert all(key == 1 for key, _ in events), events
        return capacity, version, reservations[0][2], tuple(event for _, event in events)


def outcomes(archive):
    # Independently read the native outcome frames, without the proof evaluator.
    data = archive.read_bytes()
    assert data[:8] == b"SLMRUN02"
    start = 20 + struct.unpack_from("<I", data, 8)[0]
    found = {rid: [] for rid, *_ in REQUESTS}
    while start < len(data):
        length, seq, kind, _ = struct.unpack_from("<IQHQ", data, start)
        start += 22
        frame = json.loads(data[start:start + length])
        start += length
        assert frame["seq"] == seq and frame["kind"] == kind
        if frame["kind_name"] == "TxOutcome" and frame["request_id"] in found:
            found[frame["request_id"]].append(frame["payload"]["outcome"])
    assert start == len(data)
    return found


def observe(binary, name):
    db = binary.parent / "service.db"
    archive = binary.parent / "incident.slimerun"
    states = {}
    responses = {}
    failed = name.startswith("failed_cancel")
    cancel = (503, b'{"status":503}') if failed else (200, CANCELLED)
    expected = [(201, RECEIPT), (409, b'{"status":409}'), (201, RECEIPT), cancel, cancel]
    with patch.dict(os.environ, SLIME_RECORD_OUT=str(archive)), server(db, binary) as (_, port):
        for (rid, route, body), reply in zip(REQUESTS, expected, strict=True):
            with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as client:
                client.request("POST", route, json.dumps(body), {"X-Request-Id": rid})
                with client.getresponse() as response:
                    actual = (response.status, response.read())
                    assert actual == reply, (name, rid, actual, reply)
                    responses[rid] = {"status": actual[0], "body_sha256": sha256(actual[1]).hexdigest()}
            states[rid] = snapshot(db)
    assert snapshot(db) == states["repeat"]
    expected_states = dict(reserve=RESERVED, rival=RESERVED, retry=RESERVED,
                           cancel=RESTORED, repeat=RESTORED)
    if name == "masked_rival":
        expected_states["rival"] = (0, 2, 0, ("reserved",))
    elif name == "early_version":
        expected_states["retry"] = (0, 2, 0, ("reserved",))
    elif name == "double_restore":
        expected_states["repeat"] = (2, 2, 1, ("reserved", "cancelled"))
    elif name == "failed_cancel_rollback":
        expected_states.update(cancel=RESERVED, repeat=RESERVED)
    assert states == expected_states, (name, states)
    tx = outcomes(archive)
    expected_tx = {rid: ["committed"] for rid, *_ in REQUESTS}
    if name != "masked_rival":
        expected_tx["rival"] = ["rolled_back"]
    if name == "failed_cancel_rollback":
        expected_tx.update(cancel=["rolled_back"], repeat=["rolled_back"])
    if name == "split_commit":
        expected_tx = {rid: ["committed", *events] for rid, events in expected_tx.items()}
    assert tx == expected_tx, (name, tx)
    return archive, states, tx, responses


def contract(path, cancelled):
    text = (HERE / "dispatch.contract").read_text()
    text = replace_once(text, "[after_i64]", """[after_i64]
"rival.points.7.capacity" = 0
"retry.points.7.capacity" = 0
"reserve.reservations.1.cancelled" = 0
"rival.reservations.1.cancelled" = 0
"retry.reservations.1.cancelled" = 0
"cancel.points.7.capacity" = 1
"repeat.points.7.capacity" = 1
"cancel.reservations.1.cancelled" = 1
"repeat.reservations.1.cancelled" = 1""")
    if not cancelled:
        # Both attempts failed. The reservation and its outbox event must remain intact.
        for rid in ("cancel", "repeat"):
            text = replace_once(text, f"{rid} = 200", f"{rid} = 503")
        text = replace_once(text, 'cancel = ' + json.dumps(CANCELLED.decode()),
                            'cancel = ' + json.dumps('{"status":503}'))
        text = replace_once(text, "outbox = 2", "outbox = 1")
        for prefix in ("", "cancel.", "repeat."):
            for column, old, new in [("points.7.version", 2, 1), ("points.7.capacity", 1, 0),
                                     ("reservations.1.cancelled", 1, 0)]:
                key = f'"{prefix}{column}" = '
                text = replace_once(text, key + str(old), key + str(new))
    path.write_text(text)
    return path


# Every fault is captured from its own compiled server. A repaired server then
# executes that exact incident rather than a second self-recorded "good" input.
CASES = [
    ("masked_rival", "staged_rollback", "rival", "version", 1, 2),
    ("early_version", "healthy", "retry", "version", 1, 2),
    ("double_restore", "healthy", "repeat", "capacity", 1, 2),
    ("failed_cancel_commit", "failed_cancel_rollback", "cancel", "capacity", 0, 1),
    ("split_commit", "healthy", "reserve", None, None, None),
]


def qualify(slime, binaries, evidence, case):
    fault, fix, rid, column, expected, actual = case
    archive, states, tx, replies = evidence[fault]
    assert replies == evidence[fix][3], "the two binaries must have identical HTTP observations"
    if fault in {"masked_rival", "early_version", "split_commit"}:
        assert states["repeat"] == evidence[fix][1]["repeat"]
    contract_path = contract(archive.parent / (fault + ".contract"), not fault.startswith("failed_cancel"))
    retained = retain(slime, archive, contract_path, archive.parent)
    bad = check(slime, archive, contract_path, retained, binaries[fault], 1)
    assert bad["request_id"] == rid, bad
    effect = bad["first_wrong_effect"]
    if column is None:
        assert bad["error_code"] == "E_TX_ATOMICITY" and effect["kind"] == "split_commit", bad
    else:
        assert bad["error_code"] == "E_DURABLE_MISMATCH", bad
        assert (effect["table"], effect["pk"], effect["column"]) == ("points", "7", column), bad
        assert (bad["expected"], bad["actual"]) == (expected, actual), bad
    good = check(slime, archive, contract_path, retained, binaries[fix], 0)
    assert bad["candidate_sha256"] == sha256(binaries[fault].read_bytes()).hexdigest()
    assert good["candidate_sha256"] == sha256(binaries[fix].read_bytes()).hexdigest()
    assert bad["candidate_sha256"] != good["candidate_sha256"]
    return dict(fault=fault, repair=fix, first_request=rid, first_wrong_effect=effect,
                candidate=bad["candidate_sha256"], repaired=good["candidate_sha256"],
                incident_sha256=sha256(archive.read_bytes()).hexdigest(),
                contract_sha256=sha256(contract_path.read_bytes()).hexdigest(),
                case_sha256=sha256(retained.read_bytes()).hexdigest(), replies=replies,
                observations=states, transactions=tx, repair_observations=evidence[fix][1],
                repair_transactions=evidence[fix][2])


def run(slime, work, jobs):
    sources = programs()
    with ThreadPoolExecutor(max_workers=jobs) as pool:
        builds = {name: pool.submit(build, slime, work, name, text)
                  for name, text in sources.items()}
        binaries = {name: result.result() for name, result in builds.items()}
    # Serial server launches keep SLIME_RECORD_OUT isolated for each process.
    evidence = {name: observe(binary, name) for name, binary in binaries.items()}
    assert len({sha256(b.read_bytes()).digest() for b in binaries.values()}) == len(sources)
    return [qualify(slime, binaries, evidence, case) for case in CASES]


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with Python assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, default=ROOT / "target/release/slime")
    parser.add_argument("--jobs", type=int, choices=range(1, 9), default=2)
    parser.add_argument("--out", type=Path, help="Write a new JSON observation report")
    options = parser.parse_args()
    if options.out and options.out.exists():
        parser.error("choose a new output file")
    with tempfile.TemporaryDirectory(prefix="dispatch-history-") as temp:
        rows = run(options.slime.resolve(), Path(temp), options.jobs)
    if options.out:
        with options.out.open("x") as file:
            json.dump(rows, file, indent=2)
    print(f"Verified {len(rows)} faulty captures and their independent repairs")
