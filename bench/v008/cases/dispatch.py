"""Check a real native incident that a final-state comparison would miss."""
import argparse
from native_matrix import verify
from contextlib import closing
import http.client
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
APP = ROOT / "apps/dispatch/server"
sys.path.insert(0, str(APP.parent / "replay"))
from reproduce import candidate_source

sys.path.insert(0, str(APP))
from verify import A, server, verify_rows


def build(slime, project, work, record=True):
    args = [slime, "build", project, "--backend", "native", "--release", "-o", work]
    if record:
        args.append("--record-runtime")
    subprocess.run(args, stdout=subprocess.DEVNULL, check=True)
    return work / "dispatch"


def faulty_build(slime, work):
    # Change *only* intermediate storage. The receipt and final rows stay correct.
    project = work / "mutant"
    project.mkdir()
    src = (APP / "dispatch.slime").read_text()
    src = candidate_source(src, "broken")
    (project / "dispatch.slime").write_text(src)
    manifest = (APP / "slime.toml").read_text().replace("../../../packages", str(ROOT / "packages"))
    (project / "slime.toml").write_text(manifest)
    return build(slime, project, work / "broken")


def capture(binary, work):
    db = work / "dispatch.db"
    archive = work / "incident.slimerun"
    requests = [
        ("reserve", "/reserve", A, 201),
        ("rival", "/reserve", A | {"id": 2}, 409),
        ("retry", "/reserve", A, 201),
        ("cancel", "/cancel", {"id": 1}, 200),
        ("repeat", "/cancel", {"id": 1}, 200),
    ]
    replies = {}
    with patch.dict(os.environ, SLIME_RECORD_OUT=str(archive)), server(db, binary) as (_, port):
        for rid, route, request, status in requests:
            with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as c:
                c.request("POST", route, json.dumps(request), {"X-Request-Id": rid})
                with c.getresponse() as response:
                    assert response.status == status, (rid, response.status)
                    replies[rid] = response.read()
            if rid == "reserve":
                with closing(sqlite3.connect(db)) as reader:
                    assert reader.execute("SELECT version FROM points WHERE id=7").fetchone() == (2,)
    assert replies["reserve"] == replies["retry"]
    assert json.loads(replies["reserve"]) == {"id": 1, "point": 7, "version": 1}
    verify_rows(db, (1, 2), [(1, 1)], [(1, "reserved"), (1, "cancelled")])
    return archive


def run(slime, work):
    assert (HERE / "dispatch.contract").read_bytes() == (APP.parent / "replay/dispatch.contract").read_bytes()
    broken = faulty_build(slime, work)
    archive = capture(broken, work)
    good = build(slime, APP, work / "good")
    plain = build(slime, APP, work / "plain", record=False)
    verify(slime, archive, HERE / "dispatch.contract", good, [(broken, "reserve", 2)], plain)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, default=ROOT / "target/release/slime")
    parser.add_argument("--export", type=Path, help="Retain a fresh faulty capture for cross-host replay")
    args = parser.parse_args()
    slime = args.slime.resolve()
    with tempfile.TemporaryDirectory(prefix="dispatch-case-") as tmp:
        work = Path(tmp)
        if args.export:
            archive = capture(faulty_build(slime, work), work)
            subprocess.run([slime, "keep", archive, "--expect", HERE / "dispatch.contract",
                            "--out", args.export], check=True)
        else:
            run(slime, work)
