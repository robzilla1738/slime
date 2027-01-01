#!/usr/bin/env python3
"""Independent end-to-end proof suite for Y06 (`packages/dataframe`).

Cross-checks all 20 order-history queries against SQLite (`sqlite3`), verifies
compile-time `columns<OrderRow>` column-name checking, lazy plan pushdown &
materialization reports, bounded-memory streaming > chunk limit, real Arrow IPC
and Parquet interoperability with `pyarrow`, RFC 4180 CSV & NDJSON round-trips,
SVG chart XML, shared-compiler notebook + script entrypoints, `orders_service`
package reuse, Python `ctypes` native host calls, and honest timings.
"""

from __future__ import annotations

import ctypes
import json
import math
import os
import random
import sqlite3
import subprocess
import sys
import tempfile
import time
import xml.etree.ElementTree as ET
from pathlib import Path

import pyarrow as pa
import pyarrow.ipc as pa_ipc
import pyarrow.parquet as pq


def run_cmd(cmd: list[str], cwd: Path, grant_root: Path | None = None, check: bool = True) -> subprocess.CompletedProcess[str]:
    env = os.environ.copy()
    if grant_root is not None:
        env["SLIME_GRANT_FS_ROOT"] = str(grant_root)
    proc = subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, text=True)
    if check and proc.returncode != 0:
        raise AssertionError(f"cmd failed ({proc.returncode}): {cmd}\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}")
    return proc


def read_tsv(path: Path) -> tuple[list[str], list[list[str]]]:
    lines = [l for l in path.read_text(encoding="utf-8").splitlines() if l]
    hdr = lines[0].split("\t")
    rows = [l.split("\t") for l in lines[1:]]
    return hdr, rows


def fmt_sql_val(v: object) -> str:
    if v is None:
        return "NULL"
    if isinstance(v, float):
        return f"{v:.4f}"
    return str(v)


def compare_tsv_to_sql(tsv_path: Path, sql_rows: list[tuple], label: str, float_cols: set[int] | None = None) -> None:
    hdr, got = read_tsv(tsv_path)
    assert len(got) == len(sql_rows), f"[{label}] row count mismatch: got={len(got)} sql={len(sql_rows)}\nGOT={got}\nSQL={sql_rows}"
    for ri, (gr, sr) in enumerate(zip(got, sql_rows)):
        assert len(gr) == len(sr), f"[{label}] col count mismatch row {ri}: {gr} vs {sr}"
        for ci, (gv, sv) in enumerate(zip(gr, sr)):
            if sv is None:
                assert gv == "NULL", f"[{label}] row {ri} col {hdr[ci]}: expected NULL got {gv!r}"
            elif float_cols and ci in float_cols:
                assert gv != "NULL" and math.isclose(float(gv), float(sv), abs_tol=1e-3, rel_tol=1e-3), (
                    f"[{label}] row {ri} col {hdr[ci]}: got={gv} sql={sv}"
                )
            else:
                assert gv == fmt_sql_val(sv), f"[{label}] row {ri} col {hdr[ci]}: got={gv!r} sql={sv!r}"


def build_fixtures(tmp: Path) -> tuple[Path, Path, sqlite3.Connection]:
    # Rich orders & customers fixture with NULLs, duplicate join keys, timestamps, ties
    orders = [
        (1, 10, "east", "paid", 1200, 2, 0, 1700000100000),
        (2, 10, "east", "paid", 1200, 1, 500, 1700000200000),
        (3, 11, "west", "pending", 800, 3, 0, 1700000300000),
        (4, 12, None, "paid", 2500, 1, 1000, 1700000400000),
        (5, None, "north", "paid", None, 2, 0, 1700000500000),
        (6, 13, "west", "paid", 1500, 2, 250, 1700000600000),
        (7, 10, "east", "refund", 400, 1, 0, 1700000700000),
        (8, 11, "north", "paid", 3000, 1, 0, 1700000800000),
        (9, 14, "west", "paid", 1500, 4, 0, 1700000900000),
        (10, 10, "east", "paid", 600, 2, 100, 1700001000000),
        (11, None, None, "pending", 900, 1, 0, 1700001100000),
        (12, 12, "south", "paid", 2000, 5, 500, 1700001200000),
    ]
    # Duplicate key customer_id=10 in customers tests stable join ordering!
    customers = [
        (10, "gold", "US"),
        (10, "vip", "US"),
        (11, "silver", "CA"),
        (12, "gold", "UK"),
        (13, "bronze", "US"),
    ]
    opath = tmp / "orders.csv"
    cpath = tmp / "customers.csv"
    with opath.open("w", encoding="utf-8") as fh:
        fh.write("order_id,customer_id,region,status,amount_cents,qty,discount_bps,ts_ms\n")
        for r in orders:
            fh.write(",".join("" if v is None else str(v) for v in r) + "\n")
    with cpath.open("w", encoding="utf-8") as fh:
        fh.write("customer_id,tier,country\n")
        for r in customers:
            fh.write(",".join("" if v is None else str(v) for v in r) + "\n")

    db = sqlite3.connect(":memory:")
    db.execute(
        "CREATE TABLE orders (order_id INTEGER, customer_id INTEGER, region TEXT, status TEXT, amount_cents INTEGER, qty INTEGER, discount_bps INTEGER, ts_ms INTEGER)"
    )
    db.execute("CREATE TABLE customers (customer_id INTEGER, tier TEXT, country TEXT)")
    db.executemany("INSERT INTO orders VALUES (?,?,?,?,?,?,?,?)", orders)
    db.executemany("INSERT INTO customers VALUES (?,?,?)", customers)
    return opath, cpath, db


def test_compile_fail_wrong_column(slime_bin: str, df_pkg: Path, tmp: Path) -> None:
    bad_dir = tmp / "bad_cols_pkg"
    (bad_dir / "src").mkdir(parents=True)
    (bad_dir / "slime.toml").write_text(
        '[package]\nname = "bad_cols"\nversion = "0.1.0"\nedition = "2026"\n'
        '[lib]\npath = "src/lib.slime"\n'
        f'[dependencies]\ndataframe = {{ path = "{df_pkg.resolve()}", capabilities = [] }}\n',
        encoding="utf-8",
    )
    (bad_dir / "src/lib.slime").write_text(
        "use dataframe.{OrderRow}\n"
        "pub fn bad(v: columns<OrderRow, amount_cents>) -> i64 {\n"
        "    v.nonexistent_col[0usize]\n"
        "}\n",
        encoding="utf-8",
    )
    proc = run_cmd([slime_bin, "check", str(bad_dir), "--offline"], bad_dir, check=False)
    assert proc.returncode != 0, "wrong column name MUST fail at slime check time"
    combined = proc.stdout + proc.stderr
    assert "nonexistent_col" in combined and "projected view" in combined, combined
    print("PASS compile-fail wrong column name rejected at check time")


def test_20_queries_vs_sqlite_and_plan_reports(cli_bin: str, opath: Path, cpath: Path, db: sqlite3.Connection, tmp: Path) -> None:
    qdir = tmp / "q20"
    qdir.mkdir()
    r = run_cmd([cli_bin, "query20", opath.name, cpath.name, qdir.name], tmp, grant_root=tmp)
    assert r.stdout.strip() == "OK query20", r.stdout

    def sample_sd(status_sql: str) -> float | None:
        vals = [row[0] for row in db.execute(f"SELECT amount_cents FROM orders WHERE status = ? AND amount_cents IS NOT NULL", (status_sql,)).fetchall()]
        if len(vals) < 2:
            return None
        mean = sum(vals) / len(vals)
        return math.sqrt(sum((x - mean) ** 2 for x in vals) / (len(vals) - 1))

    sql_q: dict[str, tuple[list[tuple], set[int]]] = {
        "q01": (db.execute("SELECT order_id, amount_cents FROM orders ORDER BY order_id LIMIT 5").fetchall(), set()),
        "q02": (db.execute("SELECT order_id, amount_cents FROM orders WHERE status = 'paid' ORDER BY order_id").fetchall(), set()),
        "q03": (db.execute("SELECT order_id FROM orders WHERE amount_cents IS NULL ORDER BY order_id").fetchall(), set()),
        "q04": (db.execute("SELECT order_id, region FROM orders WHERE region != 'east' ORDER BY order_id").fetchall(), set()),
        "q05": (db.execute("SELECT order_id, ts_ms FROM orders WHERE ts_ms >= 1700000200000 AND ts_ms <= 1700000600000 ORDER BY order_id").fetchall(), set()),
        "q06": (db.execute("SELECT COUNT(*), COUNT(amount_cents), SUM(amount_cents) FROM orders").fetchall(), set()),
        "q07": (db.execute("SELECT region, COUNT(*), SUM(amount_cents), AVG(amount_cents) FROM orders GROUP BY region ORDER BY region IS NULL, region").fetchall(), {3}),
        "q08": ([(s, mn, mx, sample_sd(s)) for s, mn, mx in db.execute("SELECT status, MIN(amount_cents), MAX(amount_cents) FROM orders GROUP BY status ORDER BY status").fetchall()], {3}),
        "q09": (db.execute("SELECT region, status, SUM(qty) FROM orders GROUP BY region, status").fetchall(), set()),
        "q10": (db.execute("SELECT o.order_id, o.customer_id, c.tier, o.amount_cents FROM orders o INNER JOIN customers c ON o.customer_id = c.customer_id").fetchall(), set()),
        "q11": (db.execute("SELECT o.order_id, o.customer_id, c.tier FROM orders o LEFT JOIN customers c ON o.customer_id = c.customer_id").fetchall(), set()),
        "q12": (db.execute("SELECT c.tier, SUM(o.amount_cents) FROM orders o LEFT JOIN customers c ON o.customer_id = c.customer_id GROUP BY c.tier ORDER BY c.tier IS NULL, c.tier").fetchall(), set()),
        "q13": (db.execute("SELECT order_id, region, ROW_NUMBER() OVER (PARTITION BY region ORDER BY ts_ms) FROM orders ORDER BY order_id").fetchall(), set()),
        "q14": (db.execute("SELECT order_id, amount_cents, RANK() OVER (ORDER BY amount_cents IS NULL, amount_cents DESC) FROM orders ORDER BY order_id").fetchall(), set()),
        "q15": (db.execute("SELECT order_id, amount_cents, DENSE_RANK() OVER (ORDER BY amount_cents IS NULL, amount_cents DESC) FROM orders ORDER BY order_id").fetchall(), set()),
        "q16": (db.execute("SELECT order_id, region, LAG(amount_cents, 1) OVER (PARTITION BY region ORDER BY ts_ms) FROM orders ORDER BY order_id").fetchall(), set()),
        "q17": (db.execute("SELECT order_id, region, LEAD(amount_cents, 1) OVER (PARTITION BY region ORDER BY ts_ms) FROM orders ORDER BY order_id").fetchall(), set()),
        "q18": (db.execute("SELECT order_id, region, SUM(amount_cents) OVER (PARTITION BY region ORDER BY ts_ms ROWS UNBOUNDED PRECEDING) FROM orders ORDER BY order_id").fetchall(), set()),
        "q19": (db.execute("SELECT order_id, AVG(amount_cents) OVER (ORDER BY ts_ms ROWS BETWEEN 2 PRECEDING AND CURRENT ROW) FROM orders ORDER BY order_id").fetchall(), {1}),
        "q20": (db.execute("SELECT c.country, SUM(o.amount_cents) AS rev FROM orders o INNER JOIN customers c ON o.customer_id = c.customer_id WHERE o.status = 'paid' GROUP BY c.country ORDER BY rev DESC LIMIT 3").fetchall(), set()),
    }

    for tag, (sql_rows, fcols) in sql_q.items():
        if tag == "q09":
            # Compare as unordered multiset (first-seen group order vs SQLite)
            _, got = read_tsv(qdir / f"{tag}.tsv")
            got_set = sorted(tuple(r) for r in got)
            sql_set = sorted(tuple(fmt_sql_val(x) for x in r) for r in sql_rows)
            assert got_set == sql_set, (tag, got_set, sql_set)
        else:
            compare_tsv_to_sql(qdir / f"{tag}.tsv", sql_rows, tag, fcols)
        plan = json.loads((qdir / f"{tag}.plan.json").read_text(encoding="utf-8"))
        assert plan["materializations"] >= 1 or tag == "q06", (tag, plan)
        assert plan["output_rows"] == len(sql_rows), (tag, plan)

    # Verify pushdown & pruning explicitly in plan reports
    p02 = json.loads((qdir / "q02.plan.json").read_text(encoding="utf-8"))
    assert p02["pushed_predicates"] == 1 and p02["pruned_columns"] == 5, p02
    assert p02["steps"][0] == "scan_project_pushdown" and p02["steps"][1] == "filter_pushdown(1)", p02
    p20 = json.loads((qdir / "q20.plan.json").read_text(encoding="utf-8"))
    assert p20["pushed_predicates"] == 1 and "stable_inner_join" in p20["steps"], p20
    assert p20["steps"].index("filter_pushdown(1)") < p20["steps"].index("stable_inner_join"), p20

    # Verify all 3 SVG charts parse cleanly as valid XML with real primitives
    for cname, expected_tag in [("chart_bar.svg", "rect"), ("chart_line.svg", "polyline"), ("chart_hist.svg", "rect")]:
        root = ET.fromstring((qdir / cname).read_text(encoding="utf-8"))
        assert any(el.tag.endswith(expected_tag) for el in root.iter()), cname
    print("PASS 20/20 order-history queries match SQLite + plan pushdown/materialization reports + 3 SVG charts")


def test_adapters_arrow_parquet_ndjson(cli_bin: str, opath: Path, tmp: Path) -> None:
    # 1. NDJSON round-trip
    run_cmd([cli_bin, "ndjson-roundtrip", opath.name, "o.ndjson", "o_nd.tsv"], tmp, grant_root=tmp)
    # 2. Arrow IPC round-trip + independent PyArrow verification (both directions!)
    run_cmd([cli_bin, "arrow-roundtrip", opath.name, "o.arrow", "o_ar.tsv"], tmp, grant_root=tmp)
    with (tmp / "o.arrow").open("rb") as fh:
        tbl_from_slime = pa_ipc.open_stream(fh).read_all()
    assert tbl_from_slime.num_rows == 12 and tbl_from_slime.num_columns == 8, tbl_from_slime
    assert tbl_from_slime.column("amount_cents").null_count == 1
    assert tbl_from_slime.column("region").to_pylist()[3] is None
    assert tbl_from_slime.column("amount_cents").to_pylist()[0] == 1200

    # Write Arrow IPC from PyArrow -> Slime reads it
    py_arrow_path = tmp / "from_py.arrow"
    with py_arrow_path.open("wb") as fh:
        writer = pa_ipc.new_stream(fh, tbl_from_slime.schema)
        writer.write_table(tbl_from_slime)
        writer.close()
    run_cmd([cli_bin, "arrow-read", py_arrow_path.name, "from_py_ar.tsv"], tmp, grant_root=tmp)
    assert (tmp / "from_py_ar.tsv").read_text() == (tmp / "o_ar.tsv").read_text() == (tmp / "o_nd.tsv").read_text()

    # 3. Parquet v1 round-trip + independent PyArrow Parquet verification (both directions!)
    run_cmd([cli_bin, "parquet-roundtrip", opath.name, "o.parquet", "o_pq.tsv"], tmp, grant_root=tmp)
    pq_from_slime = pq.read_table(tmp / "o.parquet")
    assert pq_from_slime.num_rows == 12 and pq_from_slime.num_columns == 8, pq_from_slime
    assert pq_from_slime.column("amount_cents").to_pylist() == tbl_from_slime.column("amount_cents").to_pylist()
    assert pq_from_slime.column("region").to_pylist() == tbl_from_slime.column("region").to_pylist()

    py_pq_path = tmp / "from_py.parquet"
    pq.write_table(pq_from_slime, py_pq_path, compression="NONE", use_dictionary=False)
    run_cmd([cli_bin, "parquet-read", py_pq_path.name, "from_py_pq.tsv"], tmp, grant_root=tmp)
    assert (tmp / "from_py_pq.tsv").read_text() == (tmp / "o_pq.tsv").read_text()
    print("PASS Arrow IPC Stream + Parquet v1 (bidirectional PyArrow 26.0.1 parity) + NDJSON + CSV")


def test_streaming_larger_than_budget(cli_bin: str, tmp: Path) -> tuple[float, float, float]:
    rng = random.Random(2026)
    n_rows = 20000
    regions = ["east", "west", "north", "south", None]
    csv_p = tmp / "big.csv"
    nd_p = tmp / "big.ndjson"
    db = sqlite3.connect(":memory:")
    db.execute("CREATE TABLE big (region TEXT, amount_cents INTEGER)")
    batch_sql = []
    with csv_p.open("w", encoding="utf-8") as cf, nd_p.open("w", encoding="utf-8") as nf:
        cf.write("region,amount_cents\n")
        for i in range(n_rows):
            reg = regions[rng.randrange(len(regions))]
            amt = None if (i % 13 == 0) else rng.randint(100, 50000)
            cf.write(f"{'' if reg is None else reg},{'' if amt is None else amt}\n")
            nf.write(json.dumps({"region": reg, "amount_cents": amt}) + "\n")
            batch_sql.append((reg, amt))
    db.executemany("INSERT INTO big VALUES (?,?)", batch_sql)
    want = {
        ("NULL" if r is None else r): (cnt, nn, s)
        for r, cnt, nn, s in db.execute(
            "SELECT region, COUNT(*), COUNT(amount_cents), SUM(amount_cents) FROM big GROUP BY region"
        ).fetchall()
    }

    t0 = time.perf_counter()
    rc = run_cmd([cli_bin, "stream-csv", "big.csv", "region", "amount_cents", "250", "65536"], tmp, grant_root=tmp)
    slime_csv_ms = (time.perf_counter() - t0) * 1000.0
    lines = rc.stdout.strip().splitlines()
    assert f"rows={n_rows} chunks=80 " in lines[0], lines[0]
    got = {}
    for l in lines[1:]:
        k, cnt, nn, s = l.split("\t")
        got[k] = (int(cnt), int(nn), int(s))
    assert got == want, (got, want)

    # NDJSON streaming parity
    rn = run_cmd([cli_bin, "stream-ndjson", "big.ndjson", "region", "amount_cents", "250", "65536"], tmp, grant_root=tmp)
    nlines = rn.stdout.strip().splitlines()
    assert f"rows={n_rows} chunks=80 " in nlines[0], nlines[0]
    ngot = {l.split("\t")[0]: tuple(int(x) for x in l.split("\t")[1:]) for l in nlines[1:]}
    assert ngot == want

    # Negative control: chunk exceeding max_chunk_bytes fails closed
    bad = run_cmd([cli_bin, "stream-csv", "big.csv", "region", "amount_cents", "250", "128"], tmp, grant_root=tmp, check=False)
    assert bad.returncode != 0 and "memory limit" in (bad.stdout + bad.stderr).lower(), (bad.returncode, bad.stderr)

    # Honest peer timing (SQLite + PyArrow CSV group_by on same 20k-row file)
    t1 = time.perf_counter()
    _ = db.execute("SELECT region, COUNT(*), COUNT(amount_cents), SUM(amount_cents) FROM big GROUP BY region").fetchall()
    sqlite_ms = (time.perf_counter() - t1) * 1000.0
    import pyarrow.csv as pa_csv
    t2 = time.perf_counter()
    at = pa_csv.read_csv(csv_p)
    _ = at.group_by("region").aggregate([("amount_cents", "count"), ("amount_cents", "sum")])
    pyarrow_ms = (time.perf_counter() - t2) * 1000.0
    print(
        f"PASS streaming {n_rows} rows (80 bounded chunks < 64 KiB, CSV+NDJSON == SQLite, MemoryLimit rejected); "
        f"bench: slime_csv_cli={slime_csv_ms:.2f}ms sqlite_mem={sqlite_ms:.2f}ms pyarrow={pyarrow_ms:.2f}ms"
    )
    return slime_csv_ms, sqlite_ms, pyarrow_ms


def test_notebook_service_and_pyhost(
    slime_bin: str,
    df_pkg: Path,
    svc_bin: Path,
    dylib_path: Path,
    opath: Path,
    db: sqlite3.Connection,
    tmp: Path,
) -> None:
    # 1. Shared-compiler notebook & script
    nb_out = tmp / "nb_executed.json"
    run_cmd([sys.executable, "-B", str(df_pkg / "notebook/slime_nb.py"), slime_bin, "notebook", str(df_pkg / "notebook/orders_exploration.slime-nb.json"), str(nb_out), str(df_pkg)], tmp)
    nb_res = json.loads(nb_out.read_text(encoding="utf-8"))
    code_cells = [c for c in nb_res["cells"] if c["type"] == "code"]
    assert len(code_cells) == 2 and all(c["exit_code"] == 0 for c in code_cells), nb_res
    assert code_cells[0]["stdout"].strip() == "rev=5900 paid=2000", code_cells[0]
    ET.fromstring(code_cells[1]["stdout"])
    scr = run_cmd([sys.executable, "-B", str(df_pkg / "notebook/slime_nb.py"), slime_bin, "script", str(df_pkg / "notebook/orders_script.slime"), str(df_pkg)], tmp)
    assert scr.stdout.strip() == "rev=5900 paid=2000", scr.stdout

    # 2. Exported package reused in standalone Slime service
    chart_p = tmp / "svc_chart.svg"
    svc = run_cmd([str(svc_bin), opath.name, chart_p.name], tmp, grant_root=tmp)
    svc_tsv = tmp / "svc.tsv"
    svc_tsv.write_text(svc.stdout, encoding="utf-8")
    sql_svc = db.execute(
        "SELECT region, SUM(amount_cents), COUNT(*) FROM orders WHERE status = 'paid' GROUP BY region ORDER BY region IS NULL, region"
    ).fetchall()
    compare_tsv_to_sql(svc_tsv, sql_svc, "orders_service")
    ET.fromstring(chart_p.read_text(encoding="utf-8"))

    # 3. Python host via ctypes calling native compiled Slime dylib!
    class SlimeSliceI64(ctypes.Structure):
        _fields_ = [("ptr", ctypes.POINTER(ctypes.c_int64)), ("len", ctypes.c_size_t)]

    class SlimeSliceU32(ctypes.Structure):
        _fields_ = [("ptr", ctypes.POINTER(ctypes.c_uint32)), ("len", ctypes.c_size_t)]

    lib = ctypes.CDLL(str(dylib_path))
    lib.slime_df_order_revenue_sum.argtypes = [SlimeSliceI64, SlimeSliceI64]
    lib.slime_df_order_revenue_sum.restype = ctypes.c_int64
    lib.slime_df_paid_status_sum.argtypes = [SlimeSliceU32, SlimeSliceI64, ctypes.c_uint32]
    lib.slime_df_paid_status_sum.restype = ctypes.c_int64
    lib.slime_df_net_discount_sum.argtypes = [SlimeSliceI64, SlimeSliceI64]
    lib.slime_df_net_discount_sum.restype = ctypes.c_int64

    amts = (ctypes.c_int64 * 3)(1500, 900, 500)
    qtys = (ctypes.c_int64 * 3)(2, 1, 4)
    stats = (ctypes.c_uint32 * 3)(1, 0, 1)
    discs = (ctypes.c_int64 * 3)(500, 1000, 0)
    rev = lib.slime_df_order_revenue_sum(SlimeSliceI64(amts, 3), SlimeSliceI64(qtys, 3))
    paid = lib.slime_df_paid_status_sum(SlimeSliceU32(stats, 3), SlimeSliceI64(amts, 3), 1)
    net = lib.slime_df_net_discount_sum(SlimeSliceI64(amts, 3), SlimeSliceI64(discs, 3))
    assert rev == 5900 and paid == 2000 and net == (1425 + 810 + 500), (rev, paid, net)
    print(f"PASS notebook + script + orders_service + Python ctypes host (rev={rev}, paid={paid}, net={net})")


def test_round2_regressions(slime_bin: str, df_pkg: Path, cli_bin: str, tmp: Path) -> None:
    import struct

    # 1. UTF-8 round-trip (café / 東京) + control-char JSON escaping + NaN/Inf SVG + Sum/RunningSum(Utf8)
    r2 = run_cmd([cli_bin, "round2-probes", "plan_ctrl.json", "utf8_nan.svg"], tmp, grant_root=tmp)
    assert r2.stdout.strip() == "OK round2-probes", r2.stdout
    plan_txt = (tmp / "plan_ctrl.json").read_text(encoding="utf-8")
    plan_obj = json.loads(plan_txt)
    assert plan_obj["source"] == "café\x08\x01", repr(plan_obj)
    assert (tmp / "plan_ctrl.json").read_bytes().count(b"caf\xc3\xa9") == 1
    svg_bytes = (tmp / "utf8_nan.svg").read_bytes()
    assert b"caf\xc3\xa9" in svg_bytes and b"\xe6\x9d\xb1\xe4\xba\xac" in svg_bytes, svg_bytes
    ET.fromstring(svg_bytes.decode("utf-8"))

    # 2. CSV: UTF-8, embedded newline, high-precision floats, unclosed quote, i64 overflow
    good_csv = 'id,name,score\n1,"café",1.23456789\n2,"hello\nworld",0.00001\n3,"東京",42.0\n'.encode("utf-8")
    (tmp / "r2_good.csv").write_bytes(good_csv)
    run_cmd([cli_bin, "csv-roundtrip-generic", "r2_good.csv", "r2_out.csv", "r2_out.tsv"], tmp, grant_root=tmp)
    out_csv = (tmp / "r2_out.csv").read_text(encoding="utf-8")
    assert "1.23456789" in out_csv and "0.00001" in out_csv, out_csv
    tsv_bytes = (tmp / "r2_out.tsv").read_bytes()
    assert b"caf\xc3\xa9" in tsv_bytes and b"\xe6\x9d\xb1\xe4\xba\xac" in tsv_bytes and b"hello\nworld" in tsv_bytes, tsv_bytes

    for label, payload in [
        ("unclosed_quote", b'id,name,score\n1,"unclosed,1.0\n'),
        ("trailing_quote_junk", b'id,name,score\n1,"ok"junk,1.0\n'),
        ("i64_overflow", b"id,name,score\n99999999999999999999999999,a,1.0\n"),
    ]:
        p = tmp / f"bad_{label}.csv"
        p.write_bytes(payload)
        res = run_cmd([cli_bin, "csv-roundtrip-generic", p.name, "x.csv", "x.tsv"], tmp, grant_root=tmp, check=False)
        assert res.returncode == 1, (label, res.returncode, res.stderr)
        assert "trap" not in res.stderr.lower() and "overflow" != res.stderr.strip().lower(), (label, res.stderr)

    # 3. NDJSON: UTF-8, high-precision floats, trailing garbage, trailing comma, truncated, dup keys
    good_nd = (
        '{"id":1,"name":"café","score":1.23456789}\n'
        '{"id":2,"name":"東京","score":0.00001}\n'
    ).encode("utf-8")
    (tmp / "r2_good.ndjson").write_bytes(good_nd)
    run_cmd([cli_bin, "ndjson-roundtrip-generic", "r2_good.ndjson", "r2_out.ndjson", "r2_nd.tsv"], tmp, grant_root=tmp)
    out_nd = (tmp / "r2_out.ndjson").read_text(encoding="utf-8")
    assert "1.23456789" in out_nd and "0.00001" in out_nd, out_nd
    assert b"caf\xc3\xa9" in (tmp / "r2_nd.tsv").read_bytes()

    for label, payload in [
        ("trailing_garbage", b'{"id":1,"name":"a","score":1.0}GARBAGE\n'),
        ("trailing_comma", b'{"id":1,"name":"a","score":1.0,}\n'),
        ("truncated_val", b'{"id":\n'),
        ("dup_key", b'{"id":1,"id":2,"name":"a","score":1.0}\n'),
    ]:
        p = tmp / f"bad_{label}.ndjson"
        p.write_bytes(payload)
        res = run_cmd([cli_bin, "ndjson-roundtrip-generic", p.name, "x.nd", "x.tsv"], tmp, grant_root=tmp, check=False)
        assert res.returncode == 1, (label, res.returncode, res.stderr)
        assert "outofbounds" not in res.stderr.lower() and "trap" not in res.stderr.lower(), (label, res.stderr)

    dup_stream = tmp / "dup_stream.ndjson"
    dup_stream.write_bytes(b'{"id":1,"id":2,"name":"a"}\n')
    res_dup = run_cmd([cli_bin, "stream-ndjson", dup_stream.name, "name", "id", "10", "4096"], tmp, grant_root=tmp, check=False)
    assert res_dup.returncode == 1 and "duplicate" in res_dup.stderr.lower(), (res_dup.returncode, res_dup.stderr)

    # 4. Arrow IPC & Parquet UTF-8 round-trip + negative bodyLength + trailing junk + multi-RG + dict rejection
    utf8_tbl = pa.table({
        "order_id": pa.array([1, 2, 3, 4, 5], type=pa.int64()),
        "region": pa.array(["café", "東京", None, "naïve", "east"], type=pa.string()),
    })
    utf8_ar = tmp / "utf8.arrow"
    with utf8_ar.open("wb") as fh:
        w = pa_ipc.new_stream(fh, utf8_tbl.schema)
        w.write_table(utf8_tbl)
        w.close()
    run_cmd([cli_bin, "arrow-read", utf8_ar.name, "utf8_ar.tsv"], tmp, grant_root=tmp)
    ar_bytes = (tmp / "utf8_ar.tsv").read_bytes()
    assert b"caf\xc3\xa9" in ar_bytes and b"\xe6\x9d\xb1\xe4\xba\xac" in ar_bytes, ar_bytes

    # Negative bodyLength in Arrow IPC message header (schema message bodyLength sits at offset 8 + root + 16)
    bad_ar = bytearray(utf8_ar.read_bytes())
    meta_len = struct.unpack_from("<I", bad_ar, 4)[0]
    root_off = struct.unpack_from("<I", bad_ar, 8)[0]
    bl_off = 8 + root_off + 16
    struct.pack_into("<q", bad_ar, bl_off, -1)
    (tmp / "neg_bl.arrow").write_bytes(bytes(bad_ar))
    res_neg = run_cmd([cli_bin, "arrow-read", "neg_bl.arrow", "x.tsv"], tmp, grant_root=tmp, check=False)
    assert res_neg.returncode == 1 and "trap" not in res_neg.stderr.lower(), (res_neg.returncode, res_neg.stderr)

    # Trailing bytes after Arrow IPC EOS
    (tmp / "trail.arrow").write_bytes(utf8_ar.read_bytes() + b"JUNK")
    res_tr = run_cmd([cli_bin, "arrow-read", "trail.arrow", "x.tsv"], tmp, grant_root=tmp, check=False)
    assert res_tr.returncode == 1, (res_tr.returncode, res_tr.stderr)

    # Multi-row-group Parquet (5 rows, row_group_size=2 -> 3 row groups) + UTF-8
    mrg_pq = tmp / "multi_rg.parquet"
    pq.write_table(utf8_tbl, mrg_pq, compression="NONE", use_dictionary=False, row_group_size=2)
    run_cmd([cli_bin, "parquet-read", mrg_pq.name, "multi_rg.tsv"], tmp, grant_root=tmp)
    _, mrg_rows = read_tsv(tmp / "multi_rg.tsv")
    assert len(mrg_rows) == 5, mrg_rows
    mrg_bytes = (tmp / "multi_rg.tsv").read_bytes()
    assert b"caf\xc3\xa9" in mrg_bytes and b"\xe6\x9d\xb1\xe4\xba\xac" in mrg_bytes, mrg_bytes

    # Dictionary-encoded Parquet rejected cleanly by uncompressed-only reader
    dict_pq = tmp / "dict.parquet"
    pq.write_table(utf8_tbl, dict_pq, compression="NONE", use_dictionary=True)
    res_dict = run_cmd([cli_bin, "parquet-read", dict_pq.name, "x.tsv"], tmp, grant_root=tmp, check=False)
    assert res_dict.returncode == 1 and "encoding" in res_dict.stderr.lower(), (res_dict.returncode, res_dict.stderr)

    # Wave 1F: read_parquet accepts Snappy, GZIP, dictionary encoding, and multi-RG combinations
    ref_tsv = (tmp / "multi_rg.tsv").read_bytes()
    for label, comp, use_dict, rg_sz in [
        ("dict_none", "NONE", True, 5),
        ("snappy_plain", "SNAPPY", False, 2),
        ("snappy_dict", "SNAPPY", True, 2),
        ("gzip_plain", "GZIP", False, 2),
        ("gzip_dict", "GZIP", True, 2),
    ]:
        p = tmp / f"w1f_{label}.parquet"
        pq.write_table(utf8_tbl, p, compression=comp, use_dictionary=use_dict, row_group_size=rg_sz)
        run_cmd([cli_bin, "parquet-read-any", p.name, f"w1f_{label}.tsv"], tmp, grant_root=tmp)
        got_b = (tmp / f"w1f_{label}.tsv").read_bytes()
        assert got_b == ref_tsv, (label, got_b, ref_tsv)

    # Uncompressed-only reader still rejects Snappy Parquet
    res_snap_uncomp = run_cmd([cli_bin, "parquet-read", "w1f_snappy_plain.parquet", "x.tsv"], tmp, grant_root=tmp, check=False)
    assert res_snap_uncomp.returncode == 1 and "compressed" in res_snap_uncomp.stderr.lower(), (res_snap_uncomp.returncode, res_snap_uncomp.stderr)

    # Streaming row-group Parquet (2000 rows, 4 RGs of 500, Snappy + dict) == SQLite
    rng = random.Random(2027)
    regions = ["east", "west", "north", "south", "café", None]
    s_reg = []
    s_amt = []
    s_pad = []
    sdb = sqlite3.connect(":memory:")
    sdb.execute("CREATE TABLE spq (region TEXT, amount_cents INTEGER, note TEXT)")
    s_rows = []
    for i in range(2000):
        reg = regions[rng.randrange(len(regions))]
        amt = None if (i % 11 == 0) else rng.randint(10, 9999)
        s_reg.append(reg)
        s_amt.append(amt)
        s_pad.append(f"unprojected-payload-{i}")
        s_rows.append((reg, amt, s_pad[-1]))
    sdb.executemany("INSERT INTO spq VALUES (?,?,?)", s_rows)
    want_pq = {
        ("NULL" if r is None else r): (cnt, nn, s)
        for r, cnt, nn, s in sdb.execute(
            "SELECT region, COUNT(*), COUNT(amount_cents), SUM(amount_cents) FROM spq GROUP BY region"
        ).fetchall()
    }
    spq_tbl = pa.table({
        "region": pa.array(s_reg, type=pa.string()),
        "amount_cents": pa.array(s_amt, type=pa.int64()),
        "note": pa.array(s_pad, type=pa.string()),
    })
    spq_path = tmp / "stream_rg.parquet"
    pq.write_table(spq_tbl, spq_path, compression="SNAPPY", use_dictionary=True, row_group_size=500)
    rsp = run_cmd([cli_bin, "stream-parquet", spq_path.name, "region", "amount_cents", "65536"], tmp, grant_root=tmp)
    spl = rsp.stdout.strip().splitlines()
    assert "rows=2000 chunks=4 " in spl[0], spl[0]
    got_pq = {l.split("\t")[0]: tuple(int(x) for x in l.split("\t")[1:]) for l in spl[1:]}
    assert got_pq == want_pq, (got_pq, want_pq)

    # Negative controls: MemoryLimit on tiny max_rg_bytes + corrupt Snappy & GZIP payloads
    bad_mem = run_cmd([cli_bin, "stream-parquet", spq_path.name, "region", "amount_cents", "16"], tmp, grant_root=tmp, check=False)
    assert bad_mem.returncode != 0 and "memory limit" in (bad_mem.stdout + bad_mem.stderr).lower(), (bad_mem.returncode, bad_mem.stderr)

    for label, src_name in [("corrupt_snappy", "w1f_snappy_plain.parquet"), ("corrupt_gzip", "w1f_gzip_plain.parquet")]:
        raw = bytearray((tmp / src_name).read_bytes())
        # Corrupt page payload bytes right after header (safe offset past PAR1 magic)
        for off in range(12, min(len(raw) - 8, 48)):
            raw[off] ^= 0xAA
        bp = tmp / f"{label}.parquet"
        bp.write_bytes(bytes(raw))
        br = run_cmd([cli_bin, "parquet-read-any", bp.name, "x.tsv"], tmp, grant_root=tmp, check=False)
        assert br.returncode == 1 and "trap" not in br.stderr.lower(), (label, br.returncode, br.stderr)

    # 5. Notebook persist_preamble + script mode with extra slime run flags (no '--')
    nb_pre = tmp / "pre.slime-nb.json"
    nb_pre.write_text(json.dumps({
        "format": "slime-notebook-v1",
        "cells": [
            {
                "id": "p0",
                "type": "code",
                "persist_preamble": True,
                "source": "fn helper_val() -> i64 { 42i64 }\npub fn main() uses { Console } { println(\"p0\") }\n",
            },
            {
                "id": "p1",
                "type": "code",
                "source": "use dataframe.{OrderRow}\nfn check_it() -> i64 { helper_val() }\n",
            },
        ],
    }), encoding="utf-8")
    nb_pre_out = tmp / "pre_out.json"
    run_cmd([sys.executable, "-B", str(df_pkg / "notebook/slime_nb.py"), slime_bin, "notebook", str(nb_pre), str(nb_pre_out), str(df_pkg)], tmp)
    pre_res = json.loads(nb_pre_out.read_text(encoding="utf-8"))
    assert all(c["exit_code"] == 0 for c in pre_res["cells"] if c["type"] == "code"), pre_res

    scr_vm = run_cmd(
        [sys.executable, "-B", str(df_pkg / "notebook/slime_nb.py"), slime_bin, "script", str(df_pkg / "notebook/orders_script.slime"), str(df_pkg), "--backend", "vm"],
        tmp,
    )
    assert scr_vm.stdout.strip() == "rev=5900 paid=2000", scr_vm.stdout
    print("PASS Round 2 regressions (UTF-8, CSV RFC4180/overflow/precision, NDJSON, Arrow, multi-RG/dict Parquet, TypeMismatch/NaN, JSON ctrl, notebook preamble/script)")


def main() -> int:
    if len(sys.argv) != 5:
        print("usage: prove_y06.py <slime-bin> <dataframe-cli> <orders-service> <libdf_pyhost.dylib>", file=sys.stderr)
        return 2
    slime_bin, cli_bin, svc_bin, dylib = sys.argv[1], sys.argv[2], Path(sys.argv[3]), Path(sys.argv[4])
    df_pkg = Path(__file__).resolve().parent.parent
    with tempfile.TemporaryDirectory(prefix="y06_proof_") as td:
        tmp = Path(td)
        opath, cpath, db = build_fixtures(tmp)
        test_compile_fail_wrong_column(slime_bin, df_pkg, tmp)
        test_20_queries_vs_sqlite_and_plan_reports(cli_bin, opath, cpath, db, tmp)
        test_adapters_arrow_parquet_ndjson(cli_bin, opath, tmp)
        test_streaming_larger_than_budget(cli_bin, tmp)
        test_notebook_service_and_pyhost(slime_bin, df_pkg, svc_bin, dylib, opath, db, tmp)
        test_round2_regressions(slime_bin, df_pkg, cli_bin, tmp)
    print("ALL Y06 PROOFS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
