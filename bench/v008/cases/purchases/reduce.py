"""Keep an observed write and an explicit control while pruning isolated GETs."""
import argparse
from contextlib import closing
import http.client
import json
from pathlib import Path
import subprocess

from run import HERE, POLICY, REQUEST, build, post, proof_call, receipt, server, snapshot


def get(port, key, path):
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as client:
        client.request("GET", path, headers={"X-Request-Id": str(key)})
        with client.getresponse() as response:
            return response.status, response.read()


def run(slime, work):
    source = (HERE / "service.slime").read_text()
    marker = "                let _ = req.free()"
    assert source.count(marker) == 1
    fixed = source.replace(marker, marker + '''
                if method.as_str() == "GET" {
                    if path.as_str() == "/ready" { return bad(200u32) }
                    if path.as_str() == "/write" { return checkout(db, id, 801i64, dl) }
                }''')
    broken = fixed.replace("purchases WHERE id=?", "purchases WHERE cents=?").replace(
        "find.bind_i64(1i32, id)", "find.bind_i64(1i32, cents)")
    candidate = build(slime, work / "broken", broken)
    repaired = build(slime, work / "fixed", fixed)
    archive = work / "source.slimerun"
    db = work / "register.db"
    with server(candidate, db, archive) as port:
        assert post(port, 4101, REQUEST) == (201, receipt(4101))
        assert get(port, 11, "/ready") == (200, b"{}")
        assert get(port, 12, "/ready") == (200, b"{}")
        assert get(port, 15, "/unknown") == (400, b"{}")
        assert get(port, 13, "/write") == (201, b'{"purchase":13,"cents":801}')
        assert post(port, 4102, REQUEST) == (201, receipt(4101))
        assert get(port, 14, "/ready") == (200, b"{}")
    assert snapshot(db) == [(13, 801), (4101, 379)]

    policy = work / "reduction.contract"
    text = POLICY.read_text().replace("require_all_requests = true", "require_all_requests = false")
    text = text.replace("[response_status]", '[response_status]\n"12" = 200\n"15" = 400')
    text = text.replace("purchases = 2", "purchases = 3")
    policy.write_text(text + '\n[optional_get_status]\n"/ready" = 200\n"/write" = 201\n')
    before = proof_call(slime, candidate, archive, 1, policy=policy)
    assert before["error_code"] == "E_DURABLE_MISMATCH"
    subprocess.run([slime, "keep", archive, "--expect", policy, "--out", work / "original.slimecase"],
                   check=True, timeout=30)
    case = work / "reduced.slimecase"
    subprocess.run([slime, "keep", archive, "--expect", policy, "--out", case,
                    "--reduce-with", candidate], check=True, timeout=30)
    details = json.loads(subprocess.check_output([slime, "open", case, "--json"], timeout=10))
    ids = [e["request_id"] for e in details["timeline"] if e["kind"] == "request_start"]
    assert ids == ["4101", "12", "15", "13", "4102"], ids
    after = proof_call(slime, candidate, case, 1)
    for key in ("error_code", "expected", "actual", "first_wrong_effect", "candidate_sha256"):
        assert before[key] == after[key], (key, before, after)
    assert before["ownership"]["opened"] - after["ownership"]["opened"] == 2
    assert proof_call(slime, repaired, case, 0)["verdict"] == "pass"

    wrong = work / "wrong.contract"
    wrong.write_text(policy.read_text().replace('"/ready" = 200', '"/ready" = 204'))
    mismatch = proof_call(slime, repaired, archive, 1, policy=wrong)
    assert mismatch["error_code"] == "E_RESPONSE_MISMATCH"
    assert mismatch["first_wrong_effect"] == {"kind": "response_status", "request_id": "11"}


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(parents=True)
    run(args.slime.resolve(), args.out.resolve())
