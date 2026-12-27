"""Compare reconstructed recording tables with SQLite after each serial HTTP operation."""
import argparse
from contextlib import closing
from http.client import HTTPConnection
import json
from pathlib import Path
import sqlite3
import struct
import subprocess

from record_perf import LedgerModel, SOURCES, SKU, server, wire
from record_perf_audit import frames, packed, require
from record_perf_verify import decode, read, same, save

ROOT = Path(__file__).resolve().parents[3]
PROJECTS = SOURCES | {"dispatch": "apps/dispatch/server"}
TABLES = {"shop": ("balance", "receipts"), "dispatch": ("points", "reservations", "outbox"),
          "w5": ("orders", "requests", "ledger")}


def typed(value):
    if value is None:
        return dict(t="null")
    if type(value) is bytes:
        return dict(t="blob", v=value.hex())
    if type(value) is float:
        return dict(t="f64", v=struct.unpack("<Q", struct.pack("<d", value))[0])
    return dict(t={int: "i64", str: "text"}[type(value)], v=value)


def snapshot(db, service):
    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as reader:
        reader.execute("BEGIN")
        same(reader.execute("PRAGMA integrity_check").fetchall(), [("ok",)], "database integrity")
        schema = reader.execute("PRAGMA schema_version").fetchone()[0]
        user = reader.execute("PRAGMA user_version").fetchone()[0]
        tables = {}
        for name in TABLES[service]:
            cursor = reader.execute(f'SELECT rowid, * FROM "{name}" ORDER BY rowid')
            columns = [column[0] for column in cursor.description[1:]]
            # Outbox can repeat the first column. Preserve every physical
            # row in SQLite order, including rows with the same display key.
            rows = [dict(rowid=rid, pk=str(values[0]), version=1,
                         cols={key: typed(v) for key, v in zip(columns, values)})
                    for rid, *values in cursor]
            tables[name] = dict(table=name, schema_version=schema, user_version=user,
                                columns=columns, pk_column=columns[0], rows=rows)
        return tables


def requests(service):
    # Insert out of key order to distinguish SQLite rowid order from a
    # lexical key sort. Dispatch also updates a receipt and appends to outbox.
    if service == "dispatch":
        point = dict(id=9, point=7, version=0, x=10, y=10, radius=1)
        yield "/reserve", point, 201, dict(id=9, point=7, version=1)
        yield "/cancel", dict(id=9), 200, dict(cancelled=True)
        yield "/reserve", point | dict(id=2, version=2), 201, dict(id=2, point=7, version=3)
    elif service == "shop":
        ledger = LedgerModel()
        for key in (9, 2, 7):
            order = dict(id=key, sku=SKU, qty=key % 3 + 1)
            status, reply = ledger.post(order)
            yield "/checkout", order, status, json.loads(reply)
    else:
        for index, key in enumerate(("9", "2", "7"), 1):
            yield ("/import", dict(req_id=key, csv=f"{key},1"), 200,
                   dict(req_id=key, decisions=[1], total_cents=str(index)))


def capture(directory, service, binary):
    db = directory / "state.db"
    archive = directory / "capture.slimerun"
    log = []
    with server(binary, db, archive) as port:
        images = [snapshot(db, service)]
        for route, body, status, expected in requests(service):
            with closing(HTTPConnection("127.0.0.1", port, timeout=8)) as connection:
                connection.request("POST", route, wire(body), {"Content-Type": "application/json"})
                with connection.getresponse() as response:
                    reply = response.read()
                    same([response.status, json.loads(reply)], [status, expected], f"{service} {route}")
            log.append((route, wire(body).decode(), status, reply.decode()))
            images.append(snapshot(db, service))
    save(directory / "sqlite.json", images)
    save(directory / "http.json", log)


def compare(events, images, log):
    starts = [i for i, e in enumerate(events) if e["kind_name"] == "RequestStart"]
    ends = [i for i, e in enumerate(events) if e["kind_name"] == "ResponseSent"]
    require(len(starts) == len(ends) == len(log) == len(images)-1, "incomplete exchanges")
    referenced = set()
    for index, (start, end) in enumerate(zip(starts, ends)):
        require(start < end and (index == 0 or ends[index-1] < start), "unexpected overlap")
        request, reply = events[start]["payload"], events[end]["payload"]
        same([request["method"], request["path"], request["body"], reply["status"], reply["body"]],
             ["POST", *log[index]], "recorded exchange")
        require(events[start]["request_id"] == events[end]["request_id"] and
                packed(events[start]) == packed(events[end]), "mismatched HTTP ownership")
        tx = [e for e in events[start+1:end] if e["kind_name"] in
              ("TxPrestate", "TxCommitIntent", "TxOutcome")]
        before, after = images[index:index+2]
        same([e["kind_name"] for e in tx],
             ["TxPrestate"] * len(before) + ["TxCommitIntent", "TxOutcome"], "transaction order")
        require(len({packed(e) for e in tx}) == 1 and tx[-1]["payload"]["outcome"] == "committed",
                "missing or mismatched commit")
        prestates = [e["payload"]["tables"] for e in tx[:-2]]
        require(all(len(p) == 1 for p in prestates), "invalid table prestate")
        for phase, tables, expected in [
                ("before", [p[0] for p in prestates], before),
                ("after", tx[-2]["payload"]["tables"], after)]:
            same(sorted(t["table"] for t in tables), sorted(expected), "table coverage")
            for table in tables:
                name = table["table"]
                mode = table.get("snapshot")
                require(mode in (("base", "ref") if phase == "before" else ("changes",)),
                        f"expected delta recording for {name} {phase} request {index+1}")
                if mode == "ref":
                    referenced.add(name)
                same({k: table[k] for k in expected[name]}, expected[name],
                     f"{name} {phase} request {index+1}")
    require(referenced == images[0].keys(), "missing table baseline reuse")


def check_rewind(slime, directory, service, events):
    last = next(e for e in reversed(events) if e["kind_name"] == "TxOutcome")
    require(last["payload"]["outcome"] == "committed", "unexpected final transaction")
    raw = subprocess.check_output([slime, "rewind", directory / "capture.slimerun",
                                   "--at", str(last["seq"]), "--json"], timeout=15)
    report = decode(raw)
    same([report["at_kind"], report["at_seq"], report["verdict"]],
         ["tx_outcome", last["seq"], "ok"], "rewind position")
    actual = {table: [row["cols"] for row in rows] for table, rows in report["db_state"].items()}
    expected = {}
    # Query the live database independently of the typed Python decoder.
    # Rewind displays blobs as hexadecimal strings and omits physical rowids.
    with closing(sqlite3.connect((directory / "state.db").as_uri() + "?mode=ro", uri=True)) as reader:
        reader.row_factory = sqlite3.Row
        for table in TABLES[service]:
            rows = reader.execute(f'SELECT * FROM "{table}" ORDER BY rowid')
            expected[table] = [{k: "0x" + v.hex() if isinstance(v, bytes) else v
                                for k, v in dict(row).items()} for row in rows]
    same(actual, expected, f"{service} rewind state")


def verify(slime, directory, service):
    log = read(directory / "http.json")
    images = read(directory / "sqlite.json")
    expected = [(route, wire(body).decode(), status, reply)
                for route, body, status, reply in requests(service)]
    same([(route, body, status, json.loads(reply)) for route, body, status, reply in log],
         expected, "client responses")
    require(len(images) == len(expected)+1 and all(set(i) == set(TABLES[service]) for i in images),
            "incomplete SQLite history")
    same(snapshot(directory / "state.db", service), images[-1], f"{service} state after shutdown")
    events = list(frames((directory / "capture.slimerun").read_bytes()))
    compare(events, images, log)
    check_rewind(slime, directory, service, events)
    print(f"{service} verified {len(log)} commits and rewind across {len(images[0])} tables", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--slime", type=Path, default=ROOT / "target/release/slime")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--verify", action="store_true", help="recheck existing captures offline")
    for service in PROJECTS:
        parser.add_argument(f"--{service}", type=Path, help="reuse a recording-enabled executable")
    args = parser.parse_args()
    root = args.out.resolve()
    slime = args.slime.resolve()
    if args.verify:
        for service in PROJECTS:
            verify(slime, root / service, service)
        return
    root.mkdir()
    for service, source in PROJECTS.items():
        directory = root / service
        directory.mkdir()
        binary = getattr(args, service)
        if binary is None:
            subprocess.run([slime, "build", ROOT / source, "--backend", "native",
                            "--release", "--record-runtime", "-o", directory / "build"],
                           cwd=ROOT, check=True, stdout=subprocess.DEVNULL)
            binary = directory / "build" / ("dispatch" if service == "dispatch" else "main")
        capture(directory, service, binary.resolve())
        verify(slime, directory, service)


if __name__ == "__main__":
    main()
