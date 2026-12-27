"""Scan recorded bytes and replay an incident with deliberately missing inputs."""
import argparse
from contextlib import closing
import http.client
import json
from pathlib import Path
import struct
import subprocess

from run import HERE, POLICY, REQUEST, post, receipt, server

MARKER = "SYNTHETIC_FIELD_7359"
RESPONSE = json.dumps({"payment": [0, {"one": 1, "two": MARKER}], "visible": 18})


def inspect(archive):
    raw = archive.read_bytes()
    assert MARKER.encode() not in raw, "private marker persisted"
    assert raw[:8] == b"SLMRUN02"
    pos = 20 + struct.unpack_from("<I", raw, 8)[0]
    header = json.loads(raw[20:pos])
    frames = []
    while pos < len(raw):
        size, seq, kind, _ = struct.unpack_from("<IQHQ", raw, pos)
        pos += 22
        frame = json.loads(raw[pos:pos+size])
        assert (frame["seq"], frame["kind"]) == (seq, kind)
        if frame["kind_name"] in ("RequestStart", "ResponseSent"):
            frames.append(frame["payload"])
        pos += size
    assert pos == len(raw)
    return header, frames


def inconclusive(slime, candidate, archive, policy):
    case = archive.with_suffix(".slimecase")
    subprocess.run([slime, "keep", archive, "--expect", policy, "--out", case], check=True, timeout=10)
    assert MARKER.encode() not in case.read_bytes()
    for command in (["prove", archive, "--expect", policy], ["test", case, "--offline"]):
        result = subprocess.run([slime, *command, "--candidate", candidate, "--json"],
                                capture_output=True, timeout=10)
        assert result.returncode == 4, result
        proof = json.loads(result.stdout)
        assert proof["verdict"] == "inconclusive" and proof["missing_evidence"], proof
        if archive.stem == "nested":
            assert proof["error_code"] == "E_INCONCLUSIVE_REDACTION_GAP"
            assert proof["missing_evidence"] == ["redaction_gap:body:4102"]
        else:
            assert proof["error_code"] == "E_INCONCLUSIVE_TRUNCATED"
            assert proof["missing_evidence"] == ["incomplete_recording"]
        print(archive.stem, command[0], proof["error_code"], proof["missing_evidence"])


def run(slime, work):
    source = (HERE / "service.slime").read_text()
    marker = 'Response { status, body: String.from("{}") }'
    assert source.count(marker) == 1
    program = work / "service.slime"
    program.write_text(source.replace(marker, marker.replace('"{}"', json.dumps(RESPONSE))))
    subprocess.run([slime, "build", program, "--backend", "native", "--dev", "--record-runtime",
                    "--out", work], check=True, timeout=120)
    binary = work / "service"
    policy = work / "policy.toml"
    policy.write_text('[record]\nmode = "all"\n[redaction]\ndeny_fields = ["internal_note"]\n')
    archive = work / "nested.slimerun"
    payload = json.dumps({
        "café界🛰": 42, "visible": ['}"[,', 4], "token": {"a": ['}",[]', MARKER], "b": MARKER},
        "data": [{"password": MARKER}, {"internal_note": [0, MARKER]}], "tail": True,
    }).replace("password", r"pa\u0073sword")
    with server(binary, work / "nested.db", archive, policy) as port:
        assert post(port, 4101, REQUEST) == (201, receipt(4101))
        with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as client:
            client.request("POST", "/purchases", payload, {"X-Request-Id": "4102", "Cookie": MARKER})
            with client.getresponse() as response:
                assert response.status == 400 and response.read() == RESPONSE.encode()
    header, frames = inspect(archive)
    assert header["complete"] and not header["dropped_events"]
    assert set(header["redacted_fields"]) >= {"cookie", "token", "password", "internal_note", "payment"}
    assert frames[0]["body"].encode() == REQUEST and frames[1]["body"].encode() == receipt(4101)
    assert json.loads(frames[2]["body"]) == {
        "café界🛰": 42, "visible": ['}"[,', 4], "token": "<REDACTED>", "tail": True,
        "data": [{"password": "<REDACTED>"}, {"internal_note": "<REDACTED>"}],
    }
    assert json.loads(frames[3]["body"]) == {"payment": "<REDACTED>", "visible": 18}
    inconclusive(slime, binary, archive, POLICY)

    policy.write_text('[redaction]\ndeny_fields = ["x-request-id"]\n')
    archive = work / "identity.slimerun"
    with server(binary, work / "id.db", archive, policy) as port:
        assert post(port, MARKER, REQUEST)[0] == 400
    header, _ = inspect(archive)
    assert not header["complete"] and "x-request-id" in header["redacted_fields"]
    assert header["incomplete_reason"] == "redacted_request_id"
    inconclusive(slime, binary, archive, POLICY)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    run(args.slime.resolve(), args.out.resolve())
