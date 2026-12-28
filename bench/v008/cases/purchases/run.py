"""Two purchases, one body. Exercise a native register and its independent contract."""
import argparse
from contextlib import closing, contextmanager
import hashlib
import http.client
import json
import os
from pathlib import Path
import select
import sqlite3
import struct
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
POLICY = HERE / "purchases.contract"
REQUEST = b'{"cents":379}'
IDS = (4101, 4102)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def build(slime, folder, source):
    folder.mkdir()
    file = folder / "service.slime"
    file.write_text(source)
    subprocess.run([slime, "build", file, "--release", "--backend", "native", "--record-runtime",
                    "--out", folder], check=True, timeout=120, stdout=subprocess.DEVNULL)
    return folder / "service"


@contextmanager
def server(binary, db, archive=None, policy=None, *, stderr=None):
    env = {"PATH": os.environ["PATH"], "SLIME_GRANT_DB": str(db), "SLIME_GRANT_NET": "loopback"}
    if archive:
        env["SLIME_RECORD_OUT"] = str(archive)
    if policy:
        env["SLIME_RECORD_POLICY"] = str(policy)
    with subprocess.Popen([binary, "--db", db, "--port", "0"], env=env, cwd=db.parent,
                          text=True, stdout=subprocess.PIPE, stderr=stderr) as child:
        try:
            assert select.select([child.stdout], [], [], 8)[0], "register startup timeout"
            port = int(child.stdout.readline())
            assert 0 < port <= 65535
            yield port
        finally:
            if child.poll() is None:
                child.terminate()
            try:
                assert child.wait(timeout=5) == 0
            except subprocess.TimeoutExpired:
                child.kill()
                raise


def post(port, key, body):
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as client:
        client.request("POST", "/purchases", body, {"X-Request-Id": str(key), "Content-Type": "application/json"})
        with client.getresponse() as response:
            return response.status, response.read()


def snapshot(db):
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
        assert conn.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
        return conn.execute("SELECT id,cents FROM purchases ORDER BY id").fetchall()


def receipt(key):
    return json.dumps({"purchase": key, "cents": 379}, separators=(",", ":")).encode()


def trace(archive):
    raw = archive.read_bytes()
    assert raw[:8] == b"SLMRUN02"
    pos = 20 + struct.unpack_from("<I", raw, 8)[0]
    header = json.loads(raw[20:pos])
    assert header["complete"] and not header["dropped_events"] and not header["dropped_bytes"]
    events = []
    while pos < len(raw):
        length, seq, kind, _ = struct.unpack_from("<IQHQ", raw, pos)
        pos += 22
        frame = json.loads(raw[pos:pos+length])
        pos += length
        assert frame["seq"] == seq and frame["kind"] == kind
        name, rid, data = frame["kind_name"], frame["request_id"], frame["payload"]
        if name == "RequestStart":
            assert data["path"] == "/purchases" and data["method"] == "POST"
            events.append((name, rid, data["body"]))
        elif name == "ResponseSent":
            events.append((name, rid, data["status"], data["body"]))
        elif name == "TxOutcome" and rid != "native":
            events.append((name, rid, data["outcome"]))
    assert pos == len(raw)
    return events


def observe(binary, folder, lost, cosmetic=False):
    db, archive = folder / "register.db", folder / "register.slimerun"
    expected, rows = [], []
    with server(binary, db, archive) as port:
        for i, key in enumerate(IDS):
            result = post(port, key, REQUEST)
            want = receipt(IDS[0] if lost and not cosmetic else key)
            assert result == (201, want), result
            expected.extend([("RequestStart", str(key), REQUEST.decode()),
                             ("TxOutcome", str(key), "committed"),
                             ("ResponseSent", str(key), 201, want.decode())])
            if not lost or not i:
                rows.append((key,379))
            assert snapshot(db) == rows
    assert snapshot(db) == rows
    events = trace(archive)
    assert events == expected, events
    if not lost:
        # Real retries and conflicts after process restart are separate from
        # the held-out two-purchase case. These never change its recording.
        with server(binary, db) as port:
            assert post(port, 4101, REQUEST) == (201, receipt(4101))
            assert post(port, 4101, b'{"cents":380}') == (409, b"{}")
            assert post(port, 4103, b'{"cents":0}') == (400, b"{}")
            assert post(port, 4103, b'{"cents":801}') == (201, b'{"purchase":4103,"cents":801}')
        assert snapshot(db) == rows + [(4103,801)]
    return archive, {"events": events, "rows": rows, "capture_sha256": digest(archive)}


def proof_call(slime, candidate, path, code, mcp=False, policy=POLICY):
    direct = path.suffix == ".slimerun"
    if mcp:
        args = dict(path=str(path), candidate=str(candidate))
        if direct:
            args["expect"] = str(policy)
        request = dict(jsonrpc="2.0", id=1, method="tools/call",
                       params=dict(name="slime_prove", arguments=args))
        proc = subprocess.run([slime, "mcp"], input=json.dumps(request) + "\n", capture_output=True,
                              check=True, text=True, timeout=30)
        reply = json.loads(proc.stdout)["result"]
        assert reply.get("isError", False) == (code != 0), reply
        data = json.loads(reply["content"][0]["text"])
    else:
        command = ["prove", path, "--expect", policy] if direct else ["test", path, "--offline"]
        proc = subprocess.run([slime, *command, "--candidate", candidate, "--json"],
                              text=True, capture_output=True, timeout=30)
        assert proc.returncode == code, proc
        data = json.loads(proc.stdout)
    assert data["exit_code"] == code, data
    if path.suffix == ".slime":
        assert data["executed"], data
        data = data["proof"]
    assert data["candidate_sha256"] == digest(candidate) and not data["missing_evidence"]
    ownership = data["ownership"]
    assert ownership["complete"] and ownership["opened"] == ownership["closed"] > 3, ownership
    assert not ownership["leaked"] and not ownership["violations"]
    # Keep replay semantics and measured handle counts, never local command paths.
    return {k: data[k] for k in ("exit_code", "verdict", "error_code", "actual", "expected",
                                  "first_wrong_effect", "ownership", "candidate_sha256")}


def compare(slime, candidate, archive, case, healthy):
    code = 0 if healthy else 1
    expected = None
    for path in [archive, case, case.with_suffix(".slime")]:
        for mcp in [False, True]:
            current = proof_call(slime, candidate, path, code, mcp)
            if expected is None:
                expected = current
            assert current == expected, (path.suffix, mcp, current, expected)
    if healthy:
        assert expected["error_code"] == "OK" and expected["verdict"] == "pass"
        assert expected["first_wrong_effect"] is None
        rows = expected["actual"]["purchases"]
        assert sorted((r["cols"]["id"], r["cols"]["cents"]) for r in rows) == [(4101, 379), (4102, 379)]
    else:
        assert expected["error_code"] == "E_DURABLE_MISMATCH" and expected["verdict"] == "fail"
        assert expected["first_wrong_effect"] == dict(actual=None, before=None, expected=379,
            boundary="after_response", column="cents", table="purchases", pk="4102", request_id="4102")
    return expected


def check_saved_case():
    """The checked-in receipt identifies one real capture, not future build hashes."""
    case = HERE / "purchases.slimecase"
    saved = json.loads((HERE / "receipt.json").read_text())
    assert saved["case_sha256"] == digest(case)
    assert saved["companion_sha256"] == digest(case.with_suffix(".slime"))
    assert saved["contract_sha256"] == digest(POLICY)
    raw = case.read_bytes()
    assert raw[:8] == b"SLMCASE1"
    boundary = 44 + int.from_bytes(raw[8:12], "little")
    assert raw[44:boundary] == POLICY.read_bytes()
    assert hashlib.sha256(raw[boundary:]).hexdigest() == saved["candidates"]["broken"]["capture_sha256"]
    return case


def run(slime, work):
    saved_case = check_saved_case()
    correct = (HERE / "service.slime").read_text()
    lookup = "SELECT id,cents FROM purchases WHERE id=?"
    bind = "find.bind_i64(1i32, id)"
    assert correct.count(lookup) == correct.count(bind) == 1
    broken = correct.replace(lookup, lookup.replace("id=?", "cents=?")).replace(
        bind, "find.bind_i64(1i32, cents)")
    cosmetic = broken.replace("return receipt(found, amount)", "return receipt(id, amount)")
    assert cosmetic != broken
    artifacts, binaries = {}, {}
    for name, src in [("broken",broken), ("cosmetic",cosmetic), ("fixed",correct)]:
        folder = work / name
        binaries[name] = build(slime, folder, src)
        capture, record = observe(binaries[name], folder, name != "fixed", name == "cosmetic")
        artifacts[name] = dict(record, binary_sha256=digest(binaries[name]), source_sha256=digest(folder/"service.slime"))
        if name == "broken":
            archive = capture
    case = work / "purchases.slimecase"
    subprocess.run([slime, "keep", archive, "--expect", POLICY, "--out", case], check=True, timeout=20)
    companion = case.with_suffix(".slime")
    subprocess.run([slime, "keep", case, "--out", companion], check=True, timeout=20)
    for name, candidate in binaries.items():
        verdict = compare(slime, candidate, archive, case, name == "fixed")
        saved = proof_call(slime, candidate, saved_case.with_suffix(".slime"), int(name != "fixed"))
        assert saved == verdict, (name, saved, verdict)
        artifacts[name]["proof"] = verdict
        print(name, verdict["error_code"], verdict["first_wrong_effect"])

    # A declaration that 4102 retries 4101 is a different policy. Even
    # with both correct rows, it must reject the second distinct receipt.
    retry = work / "wrong-retry.contract"
    retry.write_text(POLICY.read_text() + '\n[retry_of]\n"4102" = "4101"\n')
    wrong = proof_call(slime, binaries["fixed"], archive, 1, policy=retry)
    assert wrong["error_code"] == "E_RESPONSE_MISMATCH", wrong
    assert wrong["first_wrong_effect"]["kind"] == "retry_receipt_mismatch", wrong
    assert wrong["first_wrong_effect"]["request_id"] == "4102", wrong
    return dict(schema="slime-purchases/1", compiler_sha256=digest(slime), contract_sha256=digest(POLICY),
                case_sha256=digest(case), companion_sha256=digest(companion), candidates=artifacts,
                wrong_retry=wrong, checked_paths=["direct", "retained", "companion"],
                interfaces=["cli", "mcp"])


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, default=ROOT / "target/release/slime")
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    out = args.out.resolve()
    out.mkdir(parents=True)
    result = run(args.slime.resolve(), out)
    (out / "receipt.json").write_text(json.dumps(result, indent=2) + "\n")
