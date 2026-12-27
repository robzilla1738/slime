"""Two native processes contend for a SQLite writer. No clock-based ordering."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import json
import os
from pathlib import Path
import select
import subprocess

from run import HERE, REQUEST, build, digest, post, receipt, server, snapshot, trace


def variant(fault):
    source = (HERE / "service.slime").read_text()
    # Preserve the ordinary HTTP deadline. Give lock acquisition a separate budget.
    patch = {
        "dl: u64) -> Response uses { Db } {\n    if id": "dl: u64) -> Response uses { Db, Process, Clock } {\n    if id",
        "uses { Db, Net, Http }": "uses { Db, Net, Http, Process, Clock }",
        "    let tx = match db.begin_tx(dl)": """    let lock_dl = if id == 4101i64 { dl } else { Clock.deadline_after_ns(100000000u64) }
    let _ = db.set_busy_deadline(lock_dl)
    let tx = match db.begin_tx(lock_dl)""",
        "        match tx.commit()": """        if id == 4101i64 {
            println("staged")
            let _ = Process.stdin_readline()
            let _ = tx.ACTION()
            return bad(503u32)
        }
        match tx.commit()""".replace("ACTION", "commit" if fault else "rollback"),
    }
    for old, new in patch.items():
        assert source.count(old) == 1, old
        source = source.replace(old, new)
    return source


def line(child):
    assert select.select([child.stdout], [], [], 5)[0], "missing barrier"
    return child.stdout.readline().strip()


@contextmanager
def primary(binary, db, archive, *, stop_request=None):
    env = dict(PATH=os.environ["PATH"], SLIME_GRANT_NET="loopback",
               SLIME_GRANT_DB=str(db), SLIME_RECORD_OUT=str(archive))
    command = [binary, "--db", db, "--port", "0"]
    if stop_request is not None:
        command.extend(["--stop", "before_commit"])
        env["SLIME_STOP_REQUEST"] = stop_request
    with subprocess.Popen(command, cwd=db.parent, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        try:
            yield int(line(proc)), proc
        finally:
            proc.terminate()
            try:
                assert proc.wait(timeout=5) == 0
            except subprocess.TimeoutExpired:
                proc.kill()
                raise


def exercise(binary, peer, folder, fault):
    db = folder / "purchases.db"
    left = folder / "first.slimerun"
    right = folder / "second.slimerun"
    with primary(binary, db, left) as (a, child), server(peer, db, right) as b:
        with ThreadPoolExecutor(max_workers=1) as pool:
            request = pool.submit(post, a, 4101, REQUEST)
            try:
                assert line(child) == "staged"
                assert snapshot(db) == []
                assert post(b, 4102, REQUEST) == (503, b"{}")
                assert snapshot(db) == [] and not request.done()
            finally:
                child.stdin.write("release\n")
                child.stdin.flush()
            assert request.result(timeout=5) == (503, b"{}")
        after = snapshot(db)
        assert after == ([(4101, 379)] if fault else [])
        assert post(b, 4102, REQUEST) == (201, receipt(4102))
        assert post(b, 4102, b'{"cents":380}') == (409, b"{}")
        assert post(b, 4102, REQUEST) == (201, receipt(4102))
    final = snapshot(db)
    assert final == after + [(4102, 379)]
    records = [trace(left), trace(right)]
    for events, statuses, outcomes in zip(records, [[503], [503, 201, 409, 201]],
            [["committed" if fault else "rolled_back"], ["committed", "rolled_back", "committed"]], strict=True):
        assert [e[2] for e in events if e[0] == "ResponseSent"] == statuses, events
        assert [e[2] for e in events if e[0] == "TxOutcome"] == outcomes, events
    return dict(first=digest(binary), peer=digest(peer), after=after, final=final, records=records,
                archives=[digest(left), digest(right)])


def run(slime, out):
    out.mkdir(parents=True)
    ok = build(slime, out / "rollback", variant(False))
    bad = build(slime, out / "commit", variant(True))
    assert digest(ok) != digest(bad)
    results = dict(compiler=digest(slime), fault=exercise(bad, ok, bad.parent, True),
                   repair=exercise(ok, ok, ok.parent, False))
    with (out / "contention.json").open("x") as file:
        json.dump(results, file, indent=2)
    print("Two-process contention verified. Identical replies, distinct durable outcomes.")


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Run with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    run(args.slime.resolve(), args.out.resolve())
