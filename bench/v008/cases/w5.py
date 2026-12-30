"""Verify W5 against a real recording whose receipts hide incorrect order prices."""
import argparse
from native_matrix import verify
from contextlib import closing
import http.client
import json
import os
from pathlib import Path
import select
import sqlite3
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
APP = ROOT / "apps/order_service/slime_native/src/main.slime"


def build(slime, work, broken):
    project = work / ("broken" if broken else "good")
    project.mkdir()
    src = APP.read_text()
    if broken:
        needle = "stmt_ins_ord.bind_i64(2i32, cents)"
        assert src.count(needle) == 1
        src = src.replace(needle, "stmt_ins_ord.bind_i64(2i32, cents + 1i64)")
    source = project / "main.slime"
    source.write_text(src)
    (project / "slime.toml").write_text('[package]\nname = "main"\nedition = "0.4"\n')
    subprocess.run([slime, "build", source, "--backend", "native", "--release",
                    "--record-runtime", "-o", project], stdout=subprocess.DEVNULL, check=True)
    return project / "main"


def capture(binary, work, broken):
    db = work / "orders.db"
    archive = work / "orders.slimerun"
    env = dict(os.environ, SLIME_GRANT_NET="loopback", SLIME_GRANT_DB=str(db),
               SLIME_RECORD_OUT=str(archive))
    requests = [("A", "A", "7,7", "7"), ("B", "B", "11,11", "18"), ("A_retry", "A", "7,7", "7")]
    with subprocess.Popen([binary, "--db", db, "--port", "0"], stdout=subprocess.PIPE, env=env) as p:
        try:
            if not select.select([p.stdout], [], [], 10)[0]:
                raise TimeoutError("W5 failed to start")
            port = json.loads(p.stdout.readline())["port"]
            for rid, key, csv, total in requests:
                with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as c:
                    c.request("POST", "/import", json.dumps(dict(req_id=key, csv=csv)),
                              {"X-Request-Id": rid, "Content-Type": "application/json"})
                    with c.getresponse() as response:
                        assert response.status == 200, (rid, response.status, response.read())
                        assert json.load(response) == dict(req_id=key, total_cents=total, decisions=[1])
        finally:
            p.terminate()
            try:
                p.wait(timeout=5)
            except subprocess.TimeoutExpired:
                p.kill()
                raise
    with closing(sqlite3.connect(db)) as reader:
        assert reader.execute("SELECT total FROM ledger").fetchall() == [(18,)]
        assert reader.execute("SELECT COUNT(*) FROM requests").fetchone() == (2,)
        assert reader.execute("SELECT SUM(cents) FROM orders").fetchone() == (20 if broken else 18,)
    return archive


def run(slime, work):
    broken = build(slime, work, True)
    archive = capture(broken, work, True)
    good = build(slime, work, False)
    verify(slime, archive, HERE / "w5.contract", good, [(broken, "A", 8)])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, default=ROOT / "target/release/slime")
    with tempfile.TemporaryDirectory(prefix="w5-case-") as tmp:
        run(parser.parse_args().slime.resolve(), Path(tmp))
