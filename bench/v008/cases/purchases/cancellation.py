"""Late TCP cancellation against a contended purchases database."""

import argparse
import json
import socket
import sqlite3
import subprocess
from contextlib import closing
from http.client import HTTPConnection
from pathlib import Path

from audit_cancellation import audit, evidence_files
from cancel_variant import POLICY, variant
from contention import line, primary
from run import build, digest, post, server, snapshot


def exercise(binary, peer, fault, *, folder=None, first=4101, cents=379):
    folder = folder or binary.parent
    cancelled = first + 1
    body = json.dumps({"cents": cents}, separators=(",", ":")).encode()
    replies = []

    def check(key, response, status, purchase=None):
        actual, payload = response
        replies.append([str(key), actual, payload.decode()])
        expected = {} if purchase is None else {"purchase": purchase, "cents": cents}
        want = json.dumps(expected, separators=(",", ":")).encode()
        assert (actual, payload) == (status, want), (
            f"key={key} expected=({status}, {want!r}) actual=({actual}, {payload!r})"
        )

    db = folder / "register.sqlite"
    archive = folder / "register.slimerun"
    prior = [(first, cents)]
    final = [*prior, (cancelled, cents)]

    def observe(stage, expected):
        copy = folder / f"{stage}.sqlite"
        with (
            closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as reader,
            closing(sqlite3.connect(copy)) as backup,
        ):
            reader.backup(backup)
        assert snapshot(copy) == expected, stage

    with (
        primary(binary, db, archive, stop_request=str(cancelled)) as (port, child),
        server(peer, db, folder / "peer.slimerun") as other,
    ):
        check(first, post(port, first, body), 201, first)
        observe("prior", prior)
        with closing(HTTPConnection("127.0.0.1", port, timeout=5)) as client:
            client.request(
                "POST", "/purchases", body, {"X-Request-Id": str(cancelled), "Content-Type": "application/json"}
            )
            assert line(child) == "before_commit"
            try:
                check(first + 2, post(other, first + 2, body), 503)
                observe("contended", prior)
                client.sock.shutdown(socket.SHUT_WR)
            finally:
                child.stdin.write("await_eof\n")
                child.stdin.flush()
            with client.getresponse() as response:
                check(cancelled, (response.status, response.read()), 499)
        observe("cancelled", final if fault else prior)
        for attempt in (2, 3):
            key = f"{cancelled}_{attempt}"
            check(key, post(port, key, body), 201, cancelled)
            observe(f"retry_{attempt}", final)
    assert snapshot(db) == final
    (folder / "client.json").write_text(json.dumps(replies, indent=2) + "\n")


def prove(slime, out, archive, binaries, *, policy=POLICY, mcp=False):
    case = out / "cancellation.slimecase"
    companion = case.with_suffix(".slime")
    subprocess.run([slime, "keep", archive, "--expect", policy, "--out", case], timeout=20, check=True)
    subprocess.run([slime, "keep", case, "--out", companion], timeout=20, check=True)
    for name, binary in binaries.items():
        folder = out if name == "missing" else out / name
        for route, args in {
            "direct": ["prove", archive, "--expect", policy],
            "case": ["test", case, "--offline"],
            "companion": ["test", companion, "--offline"],
        }.items():
            result = subprocess.run(
                [slime, *args, "--candidate", binary, "--json"], capture_output=True, timeout=30, check=False
            )
            (folder / f"{route}.json").write_bytes(result.stdout)
            code = {"commit": 1, "rollback": 0, "blind": 4, "missing": 4}[name]
            assert result.returncode == code, (result.stdout, result.stderr)
            if mcp:
                arguments = dict(path=str(args[1]), candidate=str(binary))
                if route == "direct":
                    arguments["expect"] = str(policy)
                request = dict(jsonrpc="2.0", id=1, method="tools/call",
                               params=dict(name="slime_prove", arguments=arguments))
                reply = subprocess.run([slime, "mcp"], input=(json.dumps(request) + "\n").encode(),
                                       capture_output=True, check=True, timeout=30)
                (folder / f"{route}.mcp.json").write_bytes(reply.stdout)


def run(slime, out):
    out.mkdir(parents=True)
    compiler = digest(slime)
    binaries = {name: build(slime, out / name, variant(name)) for name in ("commit", "rollback", "blind")}
    for name, binary in binaries.items():
        exercise(binary, binaries["rollback"], name == "commit")
    prove(slime, out, out / "commit/register.slimerun", binaries)
    # Reverse the missing-EOF control. A repair cannot certify an incomplete capture.
    missing = out / "missing"
    missing.mkdir()
    prove(slime, missing, out / "blind/register.slimerun", {"missing": binaries["rollback"]})
    manifest = {"compiler": compiler, "contract": digest(POLICY), "files": evidence_files(out)}
    (out / "cancellation.json").write_text(json.dumps(manifest, indent=2) + "\n")
    audit(slime, out)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    run(args.slime.resolve(), args.out.resolve())
