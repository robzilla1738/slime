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
from run import REQUEST, build, digest, post, receipt, server, snapshot


def exercise(binary, peer, fault):
    folder = binary.parent
    db = folder / "register.sqlite"
    archive = folder / "register.slimerun"
    prior = [(4101, 379)]
    final = [*prior, (4102, 379)]

    def observe(stage, expected):
        copy = folder / f"{stage}.sqlite"
        with (
            closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as reader,
            closing(sqlite3.connect(copy)) as backup,
        ):
            reader.backup(backup)
        assert snapshot(copy) == expected, stage

    with (
        primary(binary, db, archive, stop_request="4102") as (port, child),
        server(peer, db, folder / "peer.slimerun") as other,
    ):
        assert post(port, 4101, REQUEST) == (201, receipt(4101))
        observe("prior", prior)
        with closing(HTTPConnection("127.0.0.1", port, timeout=5)) as client:
            client.request(
                "POST", "/purchases", REQUEST, {"X-Request-Id": "4102", "Content-Type": "application/json"}
            )
            assert line(child) == "before_commit"
            try:
                assert post(other, 4103, REQUEST) == (503, b"{}")
                observe("contended", prior)
                client.sock.shutdown(socket.SHUT_WR)
            finally:
                child.stdin.write("await_eof\n")
                child.stdin.flush()
            with client.getresponse() as response:
                assert (response.status, response.read()) == (499, b"{}")
        observe("cancelled", final if fault else prior)
        for attempt in (2, 3):
            assert post(port, f"4102_{attempt}", REQUEST) == (201, receipt(4102))
            observe(f"retry_{attempt}", final)
    assert snapshot(db) == final


def prove(slime, out, archive, binaries):
    case = out / "cancellation.slimecase"
    companion = case.with_suffix(".slime")
    subprocess.run([slime, "keep", archive, "--expect", POLICY, "--out", case], timeout=20, check=True)
    subprocess.run([slime, "keep", case, "--out", companion], timeout=20, check=True)
    for name, binary in binaries.items():
        folder = out if name == "missing" else out / name
        for route, args in {
            "direct": ["prove", archive, "--expect", POLICY],
            "case": ["test", case, "--offline"],
            "companion": ["test", companion, "--offline"],
        }.items():
            result = subprocess.run(
                [slime, *args, "--candidate", binary, "--json"], capture_output=True, timeout=30, check=False
            )
            (folder / f"{route}.json").write_bytes(result.stdout)
            assert result.returncode == {"commit": 1, "rollback": 0, "blind": 4, "missing": 4}[name], (
                result.stdout
            )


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
