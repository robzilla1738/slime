"""A cancelled commit precedes later bad replies but cannot hide an earlier bad receipt."""

import argparse
import json
import subprocess
from pathlib import Path

from audit_edits import read, unique
from cancel_variant import POLICY, variant
from run import build, digest

EDITS = {
    "lost_probe": (
        "    match Http.encode_response(reply.status,",
        "    if reply.status == 400u32 { return }\n    match Http.encode_response(reply.status,",
    ),
    "bad_probe": ("if id == 0i64 || cents == 0i64 { return bad(400u32) }",
                  "if id == 0i64 || cents == 0i64 { return bad(422u32) }"),
    "bad_retry": ("match tx.commit() { Ok(_) => result,",
                  "match tx.commit() { Ok(_) => if id == 4102i64 { bad(202u32) } else { result },"),
    "early_split": (
        "    let tx = match db.begin_tx(lock_dl)",
        """    if id == 4101i64 {
        let extra = match db.begin_tx(dl) { Ok(t) => t, Err(_) => { return bad(503u32) } }
        match extra.commit() { Ok(_) => {}, Err(_) => { return bad(503u32) } }
    }
    let tx = match db.begin_tx(lock_dl)""",
    ),
    "early_receipt": ("decimal(mut body, cents)",
                      "decimal(mut body, if id == 4101i64 { cents + 1i64 } else { cents })"),
}


def invoke(slime, path, binary, mcp):
    direct = path.suffix == ".slimerun"
    if mcp:
        args = dict(path=str(path), candidate=str(binary))
        if direct:
            args["expect"] = str(POLICY)
        request = dict(jsonrpc="2.0", id=1, method="tools/call", params=dict(name="slime_prove", arguments=args))
        proc = subprocess.run([slime, "mcp"], input=json.dumps(request) + "\n", text=True,
                              capture_output=True, check=True, timeout=30)
        response = json.loads(proc.stdout, object_pairs_hook=unique)
        assert response["jsonrpc"] == "2.0" and response["id"] == 1
        reply = response["result"]
        (content,) = reply["content"]
        assert content["type"] == "text"
        data = json.loads(content["text"], object_pairs_hook=unique)
        assert reply["isError"] is (data["exit_code"] != 0)
    else:
        args = ["prove", path, "--expect", POLICY] if direct else ["test", path, "--offline"]
        proc = subprocess.run([slime, *args, "--candidate", binary, "--json"], capture_output=True, timeout=30)
        data = json.loads(proc.stdout, object_pairs_hook=unique)
        assert proc.returncode == data["exit_code"]
    return data


def check(role, edit, data):
    code = data["exit_code"], data["verdict"], data["error_code"]
    rid = data["request_id"]
    effect = data["first_wrong_effect"]
    assert type(data["exit_code"]) is int
    assert data["schema_version"] == 3 and data["command"] == "prove"
    scope = data["confidence_scope"]
    assert scope["live_io"] is False and scope["replay_mode"] == "isolated_loopback_sqlite"
    assert scope["schema_id"] == "native_http_sql_v1" and scope["schema_version"] == 1
    assert scope["covered_requests"] == ["4101", "4102", "4102_2", "4102_3"]
    ownership = data["ownership"]
    if edit == "lost_probe":
        assert data["interrupted_request"] == "probe_invalid"
        assert data["missing_evidence"] == ["validation_probe_unavailable"]
        assert scope["contract_checked"] is False and ownership["complete"] is False
        assert all(ownership[k] is None for k in ("opened", "closed", "leaked", "violations"))
    else:
        assert data["missing_evidence"] == [] and data.get("interrupted_request") is None
        assert scope["contract_checked"] is True and ownership["complete"] is True
        assert scope["covered_effects"] == [
            "Http", "Db", "SlimeHeap", "HttpOwnedCopy", "ClientDisconnect", "TxOutcome", "Handle"
        ]
        assert ownership["opened"] == ownership["closed"] > 3
        assert ownership["violations"] == ownership["leaked"] == []
    if edit == "early_receipt":
        assert code == (1, "fail", "E_RESPONSE_MISMATCH") and rid == "4101"
        assert effect == {"kind": "response_body", "request_id": rid}
        assert data["expected"] == '{"purchase":4101,"cents":379}'
        assert data["actual"] == '{"purchase":4101,"cents":380}'
    elif edit == "early_split":
        assert code == (1, "fail", "E_TX_ATOMICITY") and rid == "4101"
        assert effect == {"kind": "split_commit"}
        assert (data["expected"], data["actual"]) == ("at most one commit per request", "multiple commits")
    elif role == "commit":
        assert code == (1, "fail", "E_CANCELLED_COMMIT") and rid == "4102"
        assert effect == {"kind": "TxOutcome"}
        assert (data["expected"], data["actual"]) == ("rolled_back", "committed")
    elif edit == "lost_probe":
        assert code == (4, "inconclusive", "E_INCONCLUSIVE_UNSUPPORTED_EFFECT")
        assert rid == "probe_invalid" and effect is None
        assert data["expected"] is data["actual"] is None
    elif edit == "bad_probe":
        assert code == (1, "fail", "E_VALIDATION_BYPASS") and rid == "probe_invalid"
        assert effect == {"kind": "validation_bypass"}
        assert (data["expected"], data["actual"]) == (400, 422)
    elif edit == "bad_retry":
        assert code == (1, "fail", "E_RESPONSE_MISMATCH") and rid == "4102_2"
        assert effect == {"kind": "response_status", "request_id": rid}
        assert (data["expected"], data["actual"]) == (201, 202)
    else:
        assert edit == "clean" and code == (0, "pass", "OK") and effect is None
        assert rid == "4101"
        assert data["expected"] == {
            "expected_i64": {"purchases.4101.cents": 379, "purchases.4102.cents": 379},
            "expected_row_counts": {"purchases": 2},
        }
        assert data["actual"] == {"purchases": [
            {"cols": {"cents": 379, "id": i}, "pk": str(i), "version": 1} for i in (4101, 4102)
        ]}


def candidates():
    for edit in ("clean", *EDITS):
        for role in ("commit", "rollback"):
            source = variant(role)
            if edit != "clean":
                old, new = EDITS[edit]
                assert source.count(old) == 1
                source = source.replace(old, new)
            yield role, edit, source


def inputs(slime, capture, case):
    policy = POLICY.read_bytes()
    raw = case.read_bytes()
    assert raw[:12] == b"SLMCASE1" + len(policy).to_bytes(4, "little")
    assert raw[44:] == policy + capture.read_bytes()
    return dict(compiler_sha256=digest(slime), capture_sha256=digest(capture),
                policy_sha256=digest(POLICY), retained_sha256=digest(case), candidates={})


def binding(folder, source):
    file = folder / "service.slime"
    assert file.read_bytes() == source.encode(), file
    return dict(source_sha256=digest(file), candidate_sha256=digest(folder / "service"), reports={})


def canonical(data):
    return json.dumps(data, sort_keys=True, allow_nan=False)


def verify(slime, capture, out):
    manifest = inputs(slime, capture, out / "cancellation.slimecase")
    records = manifest["candidates"]
    failures = []
    for role, edit, source in candidates():
        folder = out / f"{role}-{edit}"
        record = binding(folder, source)
        records[folder.name] = record
        reports = {}
        for key in ("direct", "case", "direct-mcp", "case-mcp"):
            path = folder / f"{key}.json"
            data = read(path)
            reports[key] = data
            record["reports"][key] = digest(path)
            assert data["candidate_sha256"] == record["candidate_sha256"], path
            try:
                check(role, edit, data)
            except AssertionError:
                failures.append((folder.name, key, data["error_code"], data["request_id"], data["first_wrong_effect"]))
        for key in ("direct", "case"):
            assert canonical(reports[key]) == canonical(reports[key + "-mcp"]), (folder, key)
            # Only the suggested command names the original capture or retained path.
            reports[key].pop("next_command")
        assert canonical(reports["direct"]) == canonical(reports["case"]), folder
    assert not failures, failures
    assert len({r["candidate_sha256"] for r in records.values()}) == len(records)
    assert canonical(manifest) == canonical(read(out / "precedence.json")), "evidence differs from build receipt"
    print(f"Verified {len(records)} cancellation candidates across CLI and MCP, direct and retained.")


def run(slime, capture, out):
    out.mkdir(parents=True)
    case = out / "cancellation.slimecase"
    subprocess.run([slime, "keep", capture, "--expect", POLICY, "--out", case], check=True, timeout=20)
    manifest = inputs(slime, capture, case)
    for role, edit, source in candidates():
        folder = out / f"{role}-{edit}"
        binary = build(slime, folder, source)
        record = binding(folder, source)
        manifest["candidates"][folder.name] = record
        for route, path in (("direct", capture), ("case", case)):
            for mcp in (False, True):
                key = route + ("-mcp" if mcp else "")
                data = invoke(slime, path, binary, mcp)
                report = folder / f"{key}.json"
                report.write_text(json.dumps(data, indent=2) + "\n")
                record["reports"][key] = digest(report)
        print(folder.name, data["error_code"], data["request_id"], flush=True)
    (out / "precedence.json").write_text(json.dumps(manifest, indent=2) + "\n")
    verify(slime, capture, out)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--capture", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--verify", action="store_true", help="audit saved evidence without running Slime")
    args = parser.parse_args()
    action = verify if args.verify else run
    action(args.slime.resolve(), args.capture.resolve(), args.out.resolve())
