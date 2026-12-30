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


def send_probe(port, path, headers=None, body=REQUEST):
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as client:
        client.request("POST", path, body, headers or {})
        with client.getresponse() as response:
            assert response.status == 400
            return response.read()


def query_tests(slime, work, binary, policy):
    archive = work / "query.slimerun"
    public = "/purchases?mode=view&limit=3"
    with server(binary, work / "query.db", archive, policy) as port:
        assert post(port, 4101, REQUEST) == (201, receipt(4101))
        send_probe(port, public)
        for key in ("token", "%54ok%45n", "internal%5Fnote", "to%256Ben", "invalid%zz"):
            send_probe(port, f"/purchases?public=0&{key}={MARKER}&tail=1")
        reply = send_probe(port, "/opaque", {"Referer": f"https://example.test/?api%5Fkey={MARKER}"})
        assert reply == f"reply:{MARKER}".encode()
    header, frames = inspect(archive)
    assert not header["complete"] and header["incomplete_reason"] == "redacted_query"
    assert {"query", "referer"} <= set(header["redacted_fields"])
    assert frames[2]["path"] == public and frames[2]["body"].encode() == REQUEST
    for i in range(4, 14, 2):
        assert frames[i]["path"] == "<REDACTED>"
        assert frames[i]["body"] == frames[i + 1]["body"] == "<REDACTED>"
    assert frames[14]["headers"]["Referer"] == "<REDACTED>"
    assert frames[15]["body"] == "<REDACTED>"
    inconclusive(slime, binary, archive, POLICY)

    policy.write_text('[redaction]\ndeny_fields = ["query"]\n')
    archive = work / "private_url.slimerun"
    with server(binary, work / "private_url.db", archive, policy) as port:
        send_probe(port, f"/purchases?ordinary={MARKER}")
    header, frames = inspect(archive)
    assert not header["complete"] and header["incomplete_reason"] == "redacted_query"
    assert frames[0]["path"] == "<REDACTED>"
    inconclusive(slime, binary, archive, POLICY)


def run(slime, work):
    source = (HERE / "service.slime").read_text()
    marker = 'Response { status, body: String.from("{{}}") }'
    assert source.count(marker) == 1
    program = work / "service.slime"
    response = json.dumps(RESPONSE).replace("{", "{{").replace("}", "}}")
    source = source.replace(marker, marker.replace('"{{}}"', response))
    # This probe exceeds the register's 32-byte maximum. Consume it even
    # when the headers arrive on a separate read.
    limit = "24u32, 4096u32, 32u32"
    assert source.count(limit) == 1
    source = source.replace(limit, "24u32, 4096u32, 1024u32")
    check = '                if chunked ||'
    assert source.count(check) == 1
    source = source.replace(check, '                if path.as_str() == "/opaque" { return Response { '
                            f'status: 400u32, body: String.from("reply:{MARKER}") }} }}\n' + check)
    program.write_text(source)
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

    query_tests(slime, work, binary, policy)
    policy.write_text('[redaction]\ndeny_fields = ["path"]\n')
    archive = work / "private_path.slimerun"
    with server(binary, work / "private_path.db", archive, policy) as port:
        send_probe(port, f"/purchases/{MARKER}?public=1",
                   {"X-Forwarded-Uri": f"/{MARKER}", "X-Request-Id": MARKER},
                   body=MARKER.encode())
        assert send_probe(port, "/opaque", body=MARKER.encode()) == f"reply:{MARKER}".encode()
    header, frames = inspect(archive)
    assert not header["complete"] and header["incomplete_reason"] == "redacted_path"
    assert {"path", "headers", "raw_body"} <= set(header["redacted_fields"])
    assert len(frames) == 4 and all(f["body"] == "<REDACTED>" for f in frames)
    for frame in frames[::2]:
        assert frame["path"] == "<REDACTED>" and frame["headers"] == {}
        assert frame["method"] == "POST"
    inconclusive(slime, binary, archive, POLICY)

    policy.write_text('[redaction]\ndeny_fields = ["raw_body"]\n')
    archive = work / "opaque.slimerun"
    with server(binary, work / "opaque.db", archive, policy) as port:
        for data in (MARKER.encode(), b"\x00\xff" + MARKER.encode()):
            assert send_probe(port, "/opaque", body=data) == f"reply:{MARKER}".encode()
    header, frames = inspect(archive)
    assert not header["complete"] and header["incomplete_reason"] == "redacted_body"
    assert "raw_body" in header["redacted_fields"]
    assert len(frames) == 4 and all(f["body"] == "<REDACTED>" for f in frames)
    inconclusive(slime, binary, archive, POLICY)

    for name in ("missing", "unfinished"):
        invalid = work / f"{name}.toml"
        if name == "unfinished":
            invalid.write_text('[redaction]\ndeny_fields = [\n')
        disabled = work / f"{name}.slimerun"
        with server(binary, work / f"{name}.db", disabled, invalid) as port:
            assert post(port, 4101, REQUEST) == (201, receipt(4101))
        assert not disabled.exists(), "recording must not fall back to default policy"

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
